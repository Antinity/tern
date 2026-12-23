//! Reads script.txt and files it in the store as if it had been lived on this phone.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::Result;
use chrono::{Days, Local, NaiveTime};

use super::media;
use crate::model::*;
use crate::store::{Flag, NewMessage, Store};

pub const ME: &str = "15550100@s.whatsapp.net";
pub const MY_NAME: &str = "Mila Janssen";
const DONE: &str = "demo_seeded";
/// What the key of a channel begins with.
const CHANNEL: &str = "channel ";

#[derive(Default)]
pub struct Person {
    pub jid: String,
    pub name: String,
    pub avatar: String,
    about: String,
}

#[derive(Default)]
pub struct Script {
    pub people: BTreeMap<String, Person>,
    pub chats: Vec<ChatScript>,
    /// (person, line) said now and then while the app is open.
    pub idle: Vec<(String, String)>,
    /// (said by me, line) for history that is only fetched on request.
    pub older: Vec<(bool, String)>,
    /// Lines that could not be read; a test keeps this empty.
    pub problems: Vec<String>,
}

#[derive(Default)]
pub struct ChatScript {
    key: String,
    pub jid: String,
    pub name: String,
    options: HashMap<String, String>,
    items: Vec<Item>,
}

#[derive(Default)]
struct Item {
    m: NewMessage,
    file: Option<String>,
    flags: Vec<String>,
    reactions: Vec<(String, String)>,
    votes: Vec<(String, String)>,
    before: Option<String>,
}

impl Item {
    fn is(&self, flag: &str) -> bool {
        self.flags.iter().any(|f| f == flag)
    }

    /// The message as it is filed at first, with its file in place.
    fn ready(&self, dir: &Path) -> Result<NewMessage> {
        let mut m = self.m.clone();
        if let Some(file) = &self.file {
            m.raw = Some(if self.is("broken") { media::MISSING } else { file }.as_bytes().to_vec());
            if !self.is("broken") && !self.is("away") {
                let path = media::place_for(dir, file, &m.id)?;
                if let Some(media) = &mut m.detail.media {
                    media.path = Some(path.to_string_lossy().into_owned());
                }
            }
        }
        if let Some(before) = &self.before {
            m.text = before.clone();
        }
        Ok(m)
    }
}

fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

fn at_local(days: i64, clock: &str) -> Option<i64> {
    let time = NaiveTime::parse_from_str(clock, "%H:%M").ok()?;
    let today = Local::now().date_naive();
    let day = if days >= 0 { today.checked_add_days(Days::new(days as u64)) } else { today.checked_sub_days(Days::new(-days as u64)) }?;
    Some(day.and_time(time).and_local_timezone(Local).earliest()?.timestamp())
}

impl ChatScript {
    pub fn option(&self, name: &str) -> Option<&str> {
        self.options.get(name).map(String::as_str)
    }
    fn number(&self, name: &str) -> i64 {
        self.option(name).and_then(|v| v.parse().ok()).unwrap_or(0)
    }
    pub fn replies(&self) -> Vec<String> {
        self.option("replies").map(|r| r.split(" / ").map(|s| s.trim().to_owned()).collect()).unwrap_or_default()
    }

    pub fn is_channel(&self) -> bool {
        self.key.starts_with(CHANNEL)
    }
    /// A channel that I do not follow, which any link leads to.
    pub fn is_found(&self) -> bool {
        self.option("found").is_some()
    }
    pub fn facts(&self) -> ChannelFacts {
        ChannelFacts {
            jid: self.jid.clone(),
            name: self.name.clone(),
            about: self.option("about").unwrap_or_default().to_owned(),
            followers: self.number("followers") as u64,
            verified: self.option("verified").is_some(),
            invite: self.option("link").unwrap_or_default().to_owned(),
            created: at_local(-self.number("created"), "12:00").unwrap_or(0),
            admin: false,
        }
    }
    /// The posts of a channel that are kept back with this flag, or with nothing the ones that are not.
    pub fn posts(&self, flag: &str, dir: &Path) -> Result<Vec<NewMessage>> {
        let wanted = |i: &&Item| if flag.is_empty() { !i.is("old") && !i.is("next") } else { i.is(flag) };
        self.items.iter().filter(wanted).map(|i| i.ready(dir)).collect()
    }

    /// Who is in the group, when this is one.
    pub fn group(&self, script: &Script) -> Option<GroupInfo> {
        let members: Vec<Member> = self
            .option("members")?
            .split_whitespace()
            .filter_map(|w| {
                let key = w.trim_end_matches('*');
                let me = key == "me";
                let (jid, name) = script.who(key)?;
                Some(Member { jid, name, admin: w.ends_with('*'), owner: false, me })
            })
            .collect();
        let mut info = GroupInfo {
            jid: self.jid.clone(),
            subject: self.name.clone(),
            description: self.option("about").unwrap_or_default().to_owned(),
            created: self.items.first().map_or(0, |i| i.m.ts),
            i_am_admin: members.iter().any(|m| m.me && m.admin),
            members,
            ..Default::default()
        };
        if let Some(first) = info.members.iter_mut().find(|m| m.admin) {
            first.owner = true;
        }
        Some(info)
    }
}

impl Script {
    pub fn channels(&self) -> impl Iterator<Item = &ChatScript> {
        self.chats.iter().filter(|c| c.is_channel())
    }

    /// (JID, name) for a key used in the script.
    fn who(&self, key: &str) -> Option<(String, String)> {
        if key == "me" {
            return Some((ME.into(), MY_NAME.into()));
        }
        // A channel, whose own address takes the place of this.
        if key == "post" {
            return Some(Default::default());
        }
        self.people.get(key).map(|p| (p.jid.clone(), p.name.clone()))
    }

    pub fn read(now: i64) -> Self {
        let mut s = Script::default();
        let mut section = String::new();
        let mut clock = 0i64;
        let mut fresh_time = false;
        // What replies can refer to: alias in the script → (chat, quote).
        let mut quotes: HashMap<String, Quote> = HashMap::new();
        for line in include_str!("script.txt").lines() {
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let ok = (|| -> Option<()> {
                if let Some(rest) = line.strip_prefix("person ") {
                    let mut f = rest.split('|').map(str::trim);
                    let key = f.next()?.to_owned();
                    let name = f.next()?.to_owned();
                    let jid = format!("{}@s.whatsapp.net", f.next()?);
                    let (avatar, about) = (f.next()?.to_owned(), f.next()?.to_owned());
                    s.people.insert(key, Person { jid, name, avatar, about });
                } else if let Some(rest) = line.strip_prefix("== ") {
                    let (key, name) = rest.split_once(" | ").unwrap_or((rest, ""));
                    section = key.to_owned();
                    clock = 0;
                    quotes.clear();
                    if matches!(key, "older" | "idle") {
                        return Some(());
                    }
                    let jid = match key {
                        "status" => STATUS_CHAT.to_owned(),
                        "self" => ME.to_owned(),
                        _ if key.starts_with(CHANNEL) => format!("12036317{:010}@newsletter", hash(key) % 10_000_000_000),
                        _ if name.is_empty() => s.people.get(key)?.jid.clone(),
                        _ => format!("12036304{:010}@g.us", hash(key) % 10_000_000_000),
                    };
                    s.chats.push(ChatScript { key: key.into(), jid, name: name.into(), ..Default::default() });
                } else if section == "older" {
                    let (who, text) = line.split_once(": ")?;
                    s.older.push((who == "b", text.to_owned()));
                } else if section == "idle" {
                    let (who, text) = line.split_once(": ")?;
                    s.idle.push((s.people.get(who)?.jid.clone(), text.to_owned()));
                } else if let Some(rest) = line.strip_prefix('%') {
                    let (k, v) = rest.split_once(' ').unwrap_or((rest, "1"));
                    s.chats.last_mut()?.options.insert(k.into(), v.into());
                } else if let Some(rest) = line.strip_prefix('@') {
                    let t = match rest.split_once(' ') {
                        Some((days, time)) => at_local(-days.parse::<i64>().ok()?, time)?,
                        None => now + rest.parse::<i64>().ok()? * 60,
                    };
                    clock = clock.max(t);
                    fresh_time = true;
                } else if let Some(rest) = line.strip_prefix("+ ").filter(|_| section.starts_with(CHANNEL)) {
                    let (emoji, counted) = rest.split_once(' ')?;
                    let (n, mine) = counted_by(counted)?;
                    let item = s.chats.last_mut()?.items.last_mut()?;
                    item.m.detail.post.as_mut()?.reactions.push((emoji.to_owned(), n));
                    item.reactions.extend(mine.then(|| (ME.to_owned(), emoji.to_owned())));
                } else if let Some(rest) = line.strip_prefix("? ").filter(|_| section.starts_with(CHANNEL)) {
                    let (option, counted) = rest.split_once(" = ")?;
                    let (n, mine) = counted_by(counted)?;
                    let item = s.chats.last_mut()?.items.last_mut()?;
                    let at = item.m.detail.poll.as_ref()?.options.iter().position(|o| o == option)?;
                    let votes = &mut item.m.detail.post.as_mut()?.votes;
                    votes.resize(votes.len().max(at + 1), 0);
                    votes[at] = n;
                    item.votes.extend(mine.then(|| (ME.to_owned(), option.to_owned())));
                } else if let Some(rest) = line.strip_prefix("+ ") {
                    let mut words = rest.split_whitespace();
                    let emoji = words.next()?.to_owned();
                    let who: Option<Vec<_>> = words.map(|w| s.who(w).map(|p| (p.0, emoji.clone()))).collect();
                    s.chats.last_mut()?.items.last_mut()?.reactions.extend(who?);
                } else if let Some(rest) = line.strip_prefix("? ") {
                    let (option, who) = rest.split_once(" = ")?;
                    let who: Option<Vec<_>> = who.split_whitespace().map(|w| s.who(w).map(|p| (p.0, option.to_owned()))).collect();
                    let item = s.chats.last_mut()?.items.last_mut()?;
                    item.m.detail.poll.as_ref()?.options.iter().find(|o| *o == option)?;
                    item.votes.extend(who?);
                } else if let Some(rest) = line.strip_prefix("< ") {
                    s.chats.last_mut()?.items.last_mut()?.before = Some(rest.to_owned());
                } else {
                    let (head, body) = line.split_once(": ").or_else(|| line.strip_suffix(':').map(|h| (h, "")))?;
                    let (chat_jid, index) = s.chats.last().map(|c| (c.jid.clone(), c.items.len()))?;
                    let id = format!("3EB0{:016X}", hash(&format!("{section}:{index}")));
                    // People answer after anything from a few seconds to two minutes.
                    clock += if fresh_time { 1 } else { 9 + (hash(&id) % 95) as i64 };
                    fresh_time = false;
                    let mut item = s.message(head, body)?;
                    if section.starts_with(CHANNEL) {
                        item.m.sender = chat_jid.clone();
                        let post = item.m.detail.post.get_or_insert_default();
                        post.number = 100 + index as u64;
                        post.views = item.flags.iter().find_map(|f| f.strip_prefix("views=")?.parse().ok());
                    }
                    item.m.id = id.clone();
                    item.m.chat = chat_jid;
                    item.m.ts = clock.min(now - 4);
                    for flag in &item.flags {
                        if let Some(alias) = flag.strip_prefix("re=") {
                            item.m.detail.quote = Some(quotes.get(alias)?.clone());
                        }
                        if let Some(alias) = flag.strip_prefix("id=") {
                            let sender_name = s.people.values().find(|p| p.jid == item.m.sender).map(|p| p.name.clone());
                            quotes.insert(
                                alias.to_owned(),
                                Quote {
                                    id: id.clone(),
                                    sender: item.m.sender.clone(),
                                    sender_name: sender_name.unwrap_or_default(),
                                    from_me: item.m.from_me,
                                    kind: item.m.kind,
                                    text: item.m.text.clone(),
                                },
                            );
                        }
                    }
                    let chat = s.chats.last_mut()?;
                    if !matches!(item.m.kind, Kind::Notice | Kind::Call) {
                        item.m.detail.ephemeral = chat.number("ephemeral") as u32;
                    }
                    chat.items.push(item);
                }
                Some(())
            })();
            if ok.is_none() {
                s.problems.push(line.to_owned());
            }
        }
        s
    }

    fn message(&self, head: &str, body: &str) -> Option<Item> {
        let mut words = head.split_whitespace();
        let key = words.next()?;
        let (sender, _) = self.who(key)?;
        let mut item = Item { flags: words.map(str::to_owned).collect(), ..Default::default() };
        let m = &mut item.m;
        m.from_me = key == "me";
        m.sender = sender;
        m.status = Delivery::Read;
        for flag in &item.flags {
            match flag.as_str() {
                "pending" => m.status = Delivery::Pending,
                "failed" => {
                    m.status = Delivery::Failed;
                    m.detail.error = Some("The connection dropped before this was sent. Try again.".into());
                }
                "star" => m.starred = true,
                "fwd" => m.detail.forwarded = true,
                "pin" | "del" | "kept" | "tagme" | "away" | "broken" | "old" | "next" => {}
                other if ["id=", "re=", "views="].iter().any(|f| other.starts_with(f)) => {}
                _ => return None,
            }
        }
        let Some(special) = body.strip_prefix('!') else {
            m.text = self.mention(&body.replace("\\n", "\n"), &mut m.detail);
            return Some(item);
        };
        let (spec, caption) = match special.split_once(" |") {
            Some((a, b)) => (a, b.trim()),
            None => (special, ""),
        };
        let (kind, args) = spec.split_once(' ').unwrap_or((spec, ""));
        m.text = self.mention(&caption.replace("\\n", "\n"), &mut m.detail);
        let parts: Vec<&str> = args.split(" ; ").map(str::trim).collect();
        let part = |i: usize| parts.get(i).copied().unwrap_or_default().to_owned();
        match kind {
            "img" | "gif" | "video" | "sticker" => {
                let (k, file, still) = match kind {
                    "img" => (Kind::Image, format!("photo/{args}.jpg"), format!("photo/{args}.jpg")),
                    "sticker" => (Kind::Sticker, format!("sticker/{args}.webp"), format!("sticker/{args}.webp")),
                    "gif" => (Kind::Gif, format!("clip/{args}.mp4"), format!("photo/{args}.jpg")),
                    _ => (Kind::Video, format!("clip/{args}.mp4"), format!("clip/{args}.jpg")),
                };
                m.kind = k;
                let (width, height, small) = media::thumb(&media::bytes(&still)?)?;
                m.thumb = (k != Kind::Sticker).then_some(small);
                m.detail.media = Some(Media {
                    mime: media::mime(&file),
                    size: media::bytes(&file)?.len() as u64,
                    width,
                    height,
                    seconds: match k {
                        Kind::Gif => 2,
                        Kind::Video => 4,
                        _ => 0,
                    },
                    animated: args == "astronaut",
                    ..Default::default()
                });
                item.file = Some(file);
            }
            "voice" | "audio" => {
                let (clip, name) = args.split_once(' ').unwrap_or((args, ""));
                let song = kind == "audio";
                let clip = if song { "song" } else { clip };
                m.kind = if song { Kind::Audio } else { Kind::Voice };
                let file = format!("voice/{clip}.ogg");
                m.detail.media = Some(Media {
                    mime: if song { "audio/ogg".into() } else { "audio/ogg; codecs=opus".into() },
                    size: media::bytes(&file)?.len() as u64,
                    seconds: match clip {
                        "1" => 7,
                        "2" => 19,
                        "3" => 12,
                        _ => 24,
                    },
                    file_name: name.trim_start_matches("2 ").to_owned(),
                    waveform: media::bytes(&format!("voice/{clip}.wave"))?,
                    ..Default::default()
                });
                item.file = Some(file);
            }
            "doc" => {
                let (name, pages) = args.split_once(' ')?;
                let file = format!("doc/{name}");
                m.kind = Kind::Document;
                m.thumb = media::bytes(&file.replace(".pdf", ".jpg")).filter(|_| name.ends_with(".pdf"));
                m.detail.media = Some(Media {
                    mime: media::mime(name),
                    size: media::bytes(&file)?.len() as u64,
                    file_name: name.to_owned(),
                    pages: pages.parse().ok()?,
                    ..Default::default()
                });
                item.file = Some(file);
            }
            "link" => {
                m.thumb = Some(media::thumb(&media::bytes(&format!("photo/{}.jpg", part(3)))?)?.2);
                m.detail.link = Some(Link { url: part(0), title: part(1), description: part(2) });
            }
            "loc" => {
                let place = part(0);
                let (lat, lon) = place.split_once(',')?;
                m.kind = Kind::Location;
                m.text = part(1);
                m.detail.location =
                    Some(Location { lat: lat.parse().ok()?, lon: lon.parse().ok()?, name: part(1), address: part(2) });
            }
            "contact" => {
                m.kind = Kind::Contact;
                m.text = part(0);
                m.detail.contacts = vec![ContactCard { name: part(0), phone: part(1) }];
            }
            "result" => {
                m.kind = Kind::Poll;
                m.text = part(0);
                m.detail.poll = Some(Poll { options: parts[1..].iter().map(|o| o.to_string()).collect(), selectable: 1 });
                m.detail.post = Some(Post { closed: true, ..Default::default() });
            }
            "poll" => {
                let first = part(0);
                let (selectable, question) = first.split_once(' ')?;
                m.kind = Kind::Poll;
                m.text = question.to_owned();
                m.detail.poll = Some(Poll {
                    options: parts[1..].iter().map(|o| o.to_string()).collect(),
                    selectable: selectable.parse().ok()?,
                });
            }
            "event" => {
                let first = part(0);
                let mut f = first.splitn(3, ' ');
                m.kind = Kind::Event;
                m.detail.event_at = Some(at_local(f.next()?.parse().ok()?, f.next()?)?);
                m.text = f.next()?.to_owned();
                m.detail.link = Some(Link { url: String::new(), title: part(1), description: part(2) });
            }
            "card" => m.detail.card = Some(Card { title: part(0), footer: part(1), buttons: parts[2..].iter().map(|b| button(b)).collect::<Option<_>>()? }),
            "invite" => {
                m.kind = Kind::Invite;
                m.text = part(0);
                m.detail.link = Some(Link { url: part(1), title: part(0), description: part(2) });
            }
            "call" => {
                m.kind = Kind::Call;
                m.text = args.trim_start_matches("missed ").to_owned();
            }
            "notice" => {
                m.kind = Kind::Notice;
                m.text = args.to_owned();
            }
            "once" => m.kind = Kind::ViewOnce,
            "unsupported" => m.kind = Kind::Unsupported,
            // Its content did not come along yet; what is known so far stands in its place.
            "waiting" => {
                m.kind = Kind::Unsupported;
                m.text = args.to_owned();
            }
            _ => return None,
        }
        Some(item)
    }

    /// Turns `@lena` into the number WhatsApp puts on the wire and remembers whose it is.
    fn mention(&self, text: &str, detail: &mut Detail) -> String {
        let mut out = text.to_owned();
        for key in text.split('@').skip(1).map(|p| p.split(|c: char| !c.is_alphanumeric()).next().unwrap_or_default()) {
            if let Some((jid, name)) = self.who(key) {
                out = out.replace(&format!("@{key}"), &format!("@{}", user_of(&jid)));
                detail.mentions.push((user_of(&jid).to_owned(), name));
            }
        }
        out
    }
}

/// How many, and whether I am one of them: `1204` or `1204 me`.
fn counted_by(text: &str) -> Option<(u64, bool)> {
    let (n, mine) = text.strip_suffix(" me").map_or((text, false), |n| (n, true));
    Some((n.parse().ok()?, mine))
}

/// `copy 4821 Label`, `open https://… Label`, `call +31… Label`, `phone Label`, `answer 0 Label` or
/// `choose Label: 1 A thing / about it, 2 Another`, where answers have numbers.
fn button(text: &str) -> Option<CardButton> {
    let (does, rest) = text.split_once(' ')?;
    let (first, label) = rest.split_once(' ').unwrap_or((rest, ""));
    let (label, does) = match does {
        "copy" => (label, Press::Copy(first.to_owned())),
        "open" => (label, Press::Open(first.to_owned())),
        "call" => (label, Press::Call(first.to_owned())),
        "answer" => (label, Press::Answer(first.parse().ok()?)),
        "choose" => {
            let (label, choices) = rest.split_once(": ")?;
            let choice = |text: &str| {
                let (number, words) = text.split_once(' ')?;
                let (title, about) = words.split_once(" / ").unwrap_or((words, ""));
                Some(Choice { group: String::new(), title: title.to_owned(), about: about.to_owned(), answer: number.parse().ok()? })
            };
            (label, Press::Choose(choices.split(", ").map(choice).collect::<Option<_>>()?))
        }
        "phone" => (rest, Press::Phone),
        _ => return None,
    };
    Some(CardButton { label: label.to_owned(), does })
}

/// Fills an empty archive. Every id is derived from the script, so a run that was cut short is
/// completed by the next one.
pub fn seed(store: &Store, script: &Script, dir: &Path) -> Result<()> {
    if store.get(DONE).is_some() {
        return Ok(());
    }
    let now = now();
    store.set("me", ME)?;
    store.set("me_name", MY_NAME)?;
    store.set("me_about", "Out of office until 2 January")?;
    store.set_about(ME, "Out of office until 2 January")?;
    let picture = |name: &str| -> Result<String> {
        Ok(media::place(dir, "avatar", &format!("avatar/{name}.jpg"), &format!("{name}.jpg"))?.to_string_lossy().into_owned())
    };
    store.set_avatar(ME, Some(&picture("goat")?), Some("goat"))?;
    for p in script.people.values().filter(|p| !p.name.is_empty()) {
        store.set_saved_name(&p.jid, &p.name)?;
        store.set_push_name(&p.jid, p.name.split(' ').next().unwrap_or(&p.name))?;
        store.set_about(&p.jid, &p.about)?;
        if !p.avatar.is_empty() {
            store.set_avatar(&p.jid, Some(&picture(&p.avatar)?), Some(&p.avatar))?;
        }
    }

    for channel in script.channels().filter(|c| !c.is_found()) {
        store.follow(&channel.facts(), None)?;
    }
    let mut messages = Vec::new();
    for chat in script.chats.iter().filter(|c| !c.is_found()) {
        for item in chat.items.iter().filter(|i| !i.is("old") && !i.is("next")) {
            messages.push((item, item.ready(dir)?));
        }
    }
    store.batch(|tx| {
        for chat in script.chats.iter().filter(|c| c.jid != STATUS_CHAT && !c.is_found()) {
            let last = chat.items.iter().rfind(|i| !i.is("next")).map_or(0, |i| i.m.ts);
            let pinned = match chat.number("pin") {
                0 => 0,
                rank => now + rank,
            };
            let quiet = if chat.is_channel() { chat.option("notify").is_none() } else { chat.option("mute").is_some() };
            let muted = if quiet { i64::MAX } else { 0 };
            tx.sync_chat(
                &chat.jid,
                &chat.name,
                last,
                chat.number("unread") as u32,
                pinned,
                chat.option("archive").is_some(),
                muted,
                chat.number("ephemeral") as u32,
            )?;
        }
        for (item, m) in &messages {
            // Filed below, where the mention is counted.
            if item.is("tagme") {
                continue;
            }
            tx.insert(m)?;
            if item.before.is_some() {
                tx.edit(&m.chat, &m.id, &item.m.text, m.ts + 40)?;
            }
            for (i, (who, emoji)) in item.reactions.iter().enumerate() {
                tx.react(&m.chat, &m.id, who, emoji, m.ts + 15 + i as i64 * 7)?;
            }
        }
        Ok(())
    })?;

    for (item, m) in &messages {
        if item.is("tagme") {
            store.insert(m, true, true)?;
        }
        if item.is("pin") {
            store.set_message_pinned(&m.chat, &m.id, true)?;
        }
        if item.is("del") {
            store.revoke(&m.chat, &m.id, item.is("kept"))?;
        }
        let mut ballots: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (who, option) in &item.votes {
            ballots.entry(who).or_default().push(option.clone());
        }
        for (i, (who, options)) in ballots.iter().enumerate() {
            store.vote(&m.chat, &m.id, who, options, m.ts + 60 + i as i64 * 35)?;
        }
        if m.kind == Kind::Call {
            let missed = m.text.starts_with("Missed");
            store.log_call(&CallEntry { id: m.id.clone(), chat: m.chat.clone(), ts: m.ts, video: false, from_me: m.from_me, missed })?;
        }
    }
    for chat in script.chats.iter().filter(|c| !c.is_found()) {
        settings(store, script, chat, &picture)?;
    }

    for (i, (key, hours, video, from_me, missed)) in
        [("mam", 27, true, false, false), ("daniel", 50, false, true, false), ("yuki", 124, true, false, true), ("noor", 201, true, true, false)]
            .into_iter()
            .enumerate()
    {
        if let Some((chat, _)) = script.who(key) {
            store.log_call(&CallEntry { id: format!("DEMOCALL{i}"), chat, ts: now - hours * 3600, video, from_me, missed })?;
        }
    }
    for (shortcut, text) in [
        ("addr", "Kanaalstraat 14, second floor. The bell says Vos."),
        ("thanks", "Thank you so much, that really helps!"),
        ("late", "Running about ten minutes late, sorry! Start without me."),
        ("ooo", "I'm away until 2 January and will answer after that. If it's urgent, please call."),
    ] {
        store.save_snippet(shortcut, text)?;
    }
    for name in media::sticker_names() {
        let path = media::place(dir, "", &name, &name)?;
        store.use_sticker(&path.to_string_lossy())?;
    }
    store.set(DONE, "1")?;
    // These two have no key of their own to make a second run harmless, so they come last.
    if let Some((mam, _)) = script.who("mam") {
        store.schedule(&mam, "Happy anniversary, you two! ❤️ See you on the 25th", &[], None, at_local(1, "09:00").unwrap_or(now + 86_400))?;
    }
    if let Some((_, m)) = messages.iter().find(|(i, _)| i.is("id=flight")) {
        store.remind(&m.chat, &m.id, "Check in for Lisbon", at_local(1, "10:00").unwrap_or(now + 90_000), false)?;
    }
    Ok(())
}

/// Everything about a chat that lives beside its messages.
fn settings(store: &Store, script: &Script, chat: &ChatScript, picture: &dyn Fn(&str) -> Result<String>) -> Result<()> {
    let jid = &chat.jid;
    for (option, flag) in [("fav", Flag::Favorite), ("lock", Flag::Locked), ("marked", Flag::MarkedUnread)] {
        if chat.option(option).is_some() {
            store.set_flag(jid, flag, true)?;
        }
    }
    if let Some(name) = chat.option("avatar") {
        store.set_avatar(jid, Some(&picture(name)?), Some(name))?;
    }
    if let Some(note) = chat.option("note") {
        store.set_note(jid, note)?;
    }
    if let Some(draft) = chat.option("draft") {
        store.set_draft(jid, draft, None)?;
    }
    if chat.option("alert").is_some() {
        store.set_alert(jid, AlertRule::MentionsOnly)?;
    }
    if let Some(look) = chat.option("look") {
        let mut f = look.split(' ');
        let look = serde_json::json!({ "palette": f.next(), "bubble": f.next(), "wallpaper": f.next() });
        store.set_chat_appearance(jid, Some(&look.to_string()))?;
    }
    if chat.option("folder").is_some() {
        let name = if chat.number("folder") == 1 { "Close by" } else { "Plans" };
        let known = store.folders()?.into_iter().find(|f| f.name == name).map(|f| f.id);
        let id = match known {
            Some(id) => id,
            None => store.add_folder(name)?,
        };
        store.set_in_folder(id, jid, true)?;
    }
    // Who has seen my latest messages, for the message details.
    let others: Vec<String> = match chat.group(script) {
        Some(g) => g.members.into_iter().filter(|m| !m.me).map(|m| m.jid).collect(),
        None if chat.key == "status" => ["noor", "joris", "lena"].iter().filter_map(|k| script.who(k)).map(|p| p.0).collect(),
        None => vec![jid.clone()],
    };
    for item in chat.items.iter().rev().filter(|i| i.m.from_me && i.m.status == Delivery::Read).take(12) {
        for (i, who) in others.iter().enumerate() {
            let step = i as i64;
            store.set_receipt(jid, &item.m.id, who, Delivery::Delivered, item.m.ts + 1 + step)?;
            store.set_receipt(jid, &item.m.id, who, Delivery::Read, item.m.ts + 3 + step * 2)?;
        }
    }
    Ok(())
}
