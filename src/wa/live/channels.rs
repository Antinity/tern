//! Channels: which ones I follow, their posts, and what is counted on those.
//!
//! A channel has little in common with a chat. Its posts are not encrypted and come by the page, reactions and
//! votes are numbers without names, and there is a request of its own for nearly everything.

use sha2::{Digest, Sha256};
use whatsapp_rust::download::DEFAULT_MEDIA_HOSTS;
use whatsapp_rust::http::{HttpClient, HttpRequest, UreqHttpClient};
use whatsapp_rust::types::events::NewsletterLiveUpdate;
use whatsapp_rust::types::message::EditAttribute;
use whatsapp_rust::{
    MexError, NewsletterError, NewsletterMessage, NewsletterMessageAssociationType as Companion, NewsletterMetadata, NewsletterRole, NewsletterState,
    NewsletterVerification,
};

use super::*;
use crate::store::NewMessage;
use crate::wa::convert::{self, Body, Parsed};

/// So many posts of each channel stay in the archive, besides those with a star.
pub const KEPT: usize = 300;
/// How many are asked for at once: to see whether there are new ones, for the channel on screen, and further
/// back. The last has to fill a page of the conversation, or that would go on asking by itself.
const NEW: u32 = 30;
const OPEN: u32 = 50;
const OLDER: u32 = 100;
/// What the server said about a channel, and its newest posts, are not asked for again within this time.
const STALE: i64 = 600;
/// Between two channels, so that looking for new posts in all of them does not look like scraping.
const PAUSE: Duration = Duration::from_millis(300);

/// What this module remembers while Tern runs.
#[derive(Default)]
pub(super) struct Channels {
    /// The list is being read, and whether it has to be read once more after that.
    listing: bool,
    again: bool,
    /// When the posts and the facts of a channel were last asked for.
    checked: HashMap<String, i64>,
    /// Goes up with every channel that is opened, so that only the last one is watched.
    turn: u64,
}

impl Channels {
    /// Another account has to ask for everything itself.
    pub fn forget(&mut self) {
        self.checked.clear();
    }
}

/// The id of a post that came without one. Only its number means something to the server.
const NAMELESS: &str = "post-";
pub(super) fn is_nameless(id: &str) -> bool {
    id.starts_with(NAMELESS)
}

/// The code of a channel, from its link or as typed. A link to one of its posts leads to the channel.
pub fn channel_code(input: &str) -> Option<String> {
    let input = input.trim();
    let code = input.split_once("whatsapp.com/channel/").map_or(input, |(_, rest)| rest);
    let code = code.split(['?', '#', '/']).next().unwrap_or_default();
    ((16..=40).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| code.to_owned())
}

// ---- reading ------------------------------------------------------------------------------------

/// What an entry in the history of a channel turns out to be.
enum Entry {
    /// A post, and whether it was changed since it was written.
    Post(Box<NewMessage>, bool),
    /// One that the channel took back: its id and number.
    Gone(String, u64),
}

fn facts(meta: &NewsletterMetadata) -> ChannelFacts {
    ChannelFacts {
        jid: bare(&meta.jid.to_string()),
        name: meta.name.clone(),
        about: meta.description.clone().unwrap_or_default(),
        followers: meta.subscriber_count,
        verified: meta.verification == NewsletterVerification::Verified,
        invite: meta.invite_code.clone().unwrap_or_default(),
        created: meta.creation_time.unwrap_or(0) as i64,
        admin: matches!(meta.role, Some(NewsletterRole::Owner | NewsletterRole::Admin)),
    }
}

/// Which channels have been left elsewhere, and which of the list are to be filed. A channel that was followed or
/// left here after the list was asked for is in neither.
fn compare(before: &[String], now: &[String], list: Vec<NewsletterMetadata>) -> (Vec<String>, Vec<NewsletterMetadata>) {
    let listed: Vec<String> = list.iter().map(|m| bare(&m.jid.to_string())).collect();
    let gone = now.iter().filter(|c| before.contains(c) && !listed.contains(c)).cloned().collect();
    let left = |channel: &String| before.contains(channel) && !now.contains(channel);
    (gone, list.into_iter().zip(&listed).filter(|(_, channel)| !left(channel)).map(|(m, _)| m).collect())
}

/// Votes in the order of the options. Each is counted under the digest of the option it is for.
fn tally(options: &[String], votes: &[([u8; 32], u64)]) -> Vec<u64> {
    if votes.is_empty() {
        return vec![];
    }
    let of = |option: &String| {
        let digest = Sha256::digest(option.as_bytes());
        votes.iter().find(|v| v.0[..] == digest[..]).map_or(0, |v| v.1)
    };
    options.iter().map(of).collect()
}

/// Something that belongs to another post and says nothing by itself, such as the same picture in better quality.
fn is_companion(message: &wa::Message) -> bool {
    use wa::message_association::AssociationType as Is;
    let context = message.message_context_info.as_option().and_then(|c| c.message_association.as_option());
    let kind = context.and_then(|a| a.association_type);
    matches!(
        kind,
        Some(
            Is::HD_IMAGE_DUAL_UPLOAD
                | Is::HD_VIDEO_DUAL_UPLOAD
                | Is::HEVC_VIDEO_DUAL_UPLOAD
                | Is::MEDIA_POLL
                | Is::MOTION_PHOTO
                | Is::POLL_ADD_OPTION
                | Is::STICKER_ANNOTATION
        )
    )
}

/// What a post says. The result of a poll is one of its own, which only channels send.
fn body(message: &wa::Message) -> Option<Body> {
    let inner = message.get_base_message();
    let result = inner.poll_result_snapshot_message.as_option().or(inner.poll_result_snapshot_message_v3.as_option());
    if let Some(result) = result {
        let options = result.poll_votes.iter().map(|v| v.option_name.clone().unwrap_or_default()).collect();
        let votes = result.poll_votes.iter().map(|v| v.option_vote_count.unwrap_or(0).max(0) as u64).collect();
        let detail = Detail {
            poll: Some(Poll { options, selectable: 1 }),
            post: Some(Post { votes, closed: true, ..Default::default() }),
            ..Default::default()
        };
        return Some(Body { kind: Kind::Poll, text: result.name.clone().unwrap_or_default(), detail, thumb: None });
    }
    match convert::parse(message) {
        Parsed::Message(body) => Some(body),
        _ => None,
    }
}

fn row(channel: &str, id: String, ts: i64, mine: bool, message: &wa::Message, mut counts: Post) -> Option<NewMessage> {
    let Body { kind, text, mut detail, thumb } = body(message)?;
    if let Some(result) = detail.post.take() {
        (counts.votes, counts.closed) = (result.votes, true);
    }
    detail.post = Some(counts);
    Some(NewMessage {
        id,
        chat: channel.to_owned(),
        sender: channel.to_owned(),
        from_me: mine,
        ts,
        kind,
        text,
        status: if mine { Delivery::Sent } else { Delivery::Delivered },
        starred: false,
        detail,
        thumb,
        raw: Some(convert::encode(message)),
    })
}

/// Reads one entry of the history; nothing when there is nothing to show.
fn entry(channel: &str, p: &NewsletterMessage) -> Option<Entry> {
    let id = p.message_id.as_ref().map_or_else(|| format!("{NAMELESS}{}", p.server_id), |id| id.as_str().to_owned());
    if matches!(p.edit, EditAttribute::AdminRevoke | EditAttribute::SenderRevoke) {
        return Some(Entry::Gone(id, p.server_id));
    }
    // Kinds that are not known yet are shown: they may well be the parts of an album.
    if p.message_association_type.as_ref().is_some_and(|c| !matches!(c, Companion::Other(_))) {
        return None;
    }
    let message = p.message.as_ref()?;
    let counts = Post {
        number: p.server_id,
        views: p.views_count,
        forwards: p.forwards_count,
        reactions: p.reactions.iter().filter(|r| r.count > 0).map(|r| (r.code.clone(), r.count)).collect(),
        ..Default::default()
    };
    // The other time moves on with every change.
    let ts = p.original_timestamp.filter(|t| *t > 0).unwrap_or(p.timestamp) as i64;
    let mut row = row(channel, id, ts, p.is_sender, message, counts)?;
    if let (Some(poll), Some(post)) = (&row.detail.poll, &mut row.detail.post)
        && !post.closed
    {
        post.votes = tally(&poll.options, &p.votes.iter().map(|v| (v.option_hash, v.count)).collect::<Vec<_>>());
    }
    let edited = p.edit == EditAttribute::AdminEdit || p.last_edit_timestamp_ms.is_some_and(|t| t > 0);
    Some(Entry::Post(Box::new(row), edited))
}

/// Which picture this is. The rest of its address is a signature that is another one every day.
fn picture_id(path: &str) -> &str {
    path.split('?').next().unwrap_or(path)
}

/// The picture of a channel is no profile picture: its address is among the facts, and anybody may read it.
async fn picture(path: &str) -> Option<Vec<u8>> {
    let url = if path.starts_with("https://") { path.to_owned() } else { format!("https://{}{path}", DEFAULT_MEDIA_HOSTS[0]) };
    let web = UreqHttpClient::new().with_max_body_bytes(4_000_000);
    // Nothing else ends a download from a server that went silent, and all other channels wait for this one.
    match tokio::time::timeout(Duration::from_secs(30), web.execute(HttpRequest::get(&url))).await {
        Ok(Ok(answer)) if answer.status_code == 200 => return Some(answer.body.to_vec()),
        Ok(Ok(answer)) => log::debug!("the picture of a channel was refused: {}", answer.status_code),
        Ok(Err(error)) => log::debug!("the picture of a channel could not be fetched: {error}"),
        Err(_) => log::debug!("the picture of a channel did not arrive in time"),
    }
    None
}

impl Live {
    // ---- commands -------------------------------------------------------------------------

    /// Does what a command asks for when it is about a channel, and gives every other one back.
    pub(super) async fn act_on_channel(self: &Arc<Self>, command: Command) -> Result<Option<Command>> {
        let is = |jid: &str| ChatKind::of(jid) == ChatKind::Channel;
        match command {
            Command::FindChannel(query) => {
                let found = self.find_channel(&query).await.map_err(|error| error.to_string());
                self.emit(Out::ChannelFound { query, found });
            }
            Command::FollowChannel(channel) => self.follow_channel(&channel).await?,
            Command::UnfollowChannel(channel) => {
                let (client, jid) = (self.client()?, parse_jid(&channel)?);
                client
                    .newsletter()
                    .leave(&jid)
                    .await
                    .say("This channel could not be unfollowed. Try again in a moment. One that is your own can only be deleted, on your phone.")?;
                self.forget_channel(&channel);
            }
            Command::Open(channel) if is(&channel) => self.watch_channel(channel).await,
            Command::Older(channel) if is(&channel) => self.older_posts(channel).await,
            Command::Mute { chat, until } if is(&chat) => self.mute_channel(&chat, until > now()).await?,
            Command::React { chat, id, emoji } if is(&chat) => self.react_to_post(&chat, &id, &emoji).await?,
            Command::Vote { chat, id, options } if is(&chat) => self.vote_on_post(&chat, &id, &options).await?,
            // The phone has no stars in channels, so this one is only here.
            Command::Star { chat, id, on } if is(&chat) => {
                self.keep(self.store.set_starred(&chat, &id, on));
                self.emit(Out::Messages(chat));
            }
            other => return Ok(Some(other)),
        }
        Ok(None)
    }

    async fn find_channel(&self, query: &str) -> Result<Option<FoundChannel>> {
        let Some(code) = channel_code(query) else { return Ok(None) };
        let meta = match self.client()?.newsletter().get_metadata_by_invite(&code).await {
            Ok(meta) if meta.state == NewsletterState::Active => meta,
            // The server did answer: there is no such channel, or it is closed.
            Ok(_) | Err(NewsletterError::NotFound(_) | NewsletterError::InvalidRequest(_) | NewsletterError::Mex(MexError::GraphQl { .. })) => return Ok(None),
            Err(error) => return Err(error).say("The channel could not be looked up. Check your internet connection and try again."),
        };
        let facts = facts(&meta);
        let image = match meta.preview_url.as_ref().or(meta.picture_url.as_ref()) {
            Some(path) => picture(path).await,
            None => None,
        };
        let followed = self.follows(&facts.jid);
        Ok(Some(FoundChannel { facts, picture: image.map(Arc::new), followed }))
    }

    async fn follow_channel(self: &Arc<Self>, channel: &str) -> Result<()> {
        const REFUSED: &str = "This channel could not be followed. Try again in a moment.";
        let (client, jid) = (self.client()?, parse_jid(channel)?);
        let mut meta = client.newsletter().join(&jid).await.say(REFUSED)?;
        // The answer is about me, and may leave out what everybody can see.
        if meta.name.is_empty() {
            meta = client.newsletter().get_metadata(&jid).await.say(REFUSED)?;
        }
        self.keep(self.store.follow(&facts(&meta), Some(meta.muted.unwrap_or(true))));
        self.keep_picture(&meta).await;
        if let Err(error) = self.catch_up(&client, channel, OPEN).await {
            log::debug!("the posts of a new channel could not be read: {error}");
        }
        self.emit(Out::Chats);
        self.emit(Out::OpenChat(channel.to_owned()));
        Ok(())
    }

    async fn mute_channel(&self, channel: &str, on: bool) -> Result<()> {
        let (client, jid) = (self.client()?, parse_jid(channel)?);
        let set = |on: bool| {
            self.keep(self.store.set_muted(channel, if on { i64::MAX } else { 0 }));
            self.emit(Out::Chats);
        };
        set(on);
        // Named after whose doings are silenced: the posts are the doings of its admins.
        let sent = client.newsletter().set_admin_mute(&jid, on).await;
        sent.say("This channel could not be muted or unmuted. Try again in a moment.").inspect_err(|_| set(!on))
    }

    /// The channel as the server knows it, and the number of one of its posts.
    fn numbered(&self, channel: &str, id: &str) -> Result<(Jid, u64)> {
        let post = self.keep(self.store.message(channel, id)).flatten().and_then(|m| m.detail.post);
        let number = post.map(|p| p.number).filter(|n| *n > 0);
        let number = number.ok_or_else(|| anyhow!("This post is too new for that. Open the channel again and try once more."))?;
        Ok((parse_jid(channel)?, number))
    }

    async fn react_to_post(&self, channel: &str, id: &str, emoji: &str) -> Result<()> {
        let (client, (jid, number), me) = (self.client()?, self.numbered(channel, id)?, self.me());
        let mine = self.keep(self.store.message(channel, id)).flatten().and_then(|m| m.reactions.into_iter().find(|r| r.from_me));
        let set = |emoji: &str| {
            self.keep(self.store.react_to_post(channel, id, &me, emoji, now()));
            self.emit(Out::Messages(channel.to_owned()));
        };
        set(emoji);
        let sent = client.newsletter().send_reaction_raw(&jid, number, emoji).await;
        sent.say("Your reaction could not be sent. Try again in a moment.").inspect_err(|_| set(mine.as_ref().map_or("", |r| &r.emoji)))?;
        Ok(())
    }

    async fn vote_on_post(&self, channel: &str, id: &str, options: &[String]) -> Result<()> {
        let (client, (jid, number)) = (self.client()?, self.numbered(channel, id)?);
        let digests: Vec<[u8; 32]> = options.iter().map(|o| Sha256::digest(o.as_bytes()).into()).collect();
        client.newsletter().send_poll_vote_raw(&jid, number, &digests).await.say("Your vote could not be sent. Try again in a moment.")?;
        self.keep(self.store.vote_on_post(channel, id, &self.me(), options, now()));
        self.emit(Out::Messages(channel.to_owned()));
        Ok(())
    }

    /// Readies a post to be forwarded. Files of a channel are not encrypted, and in a chat nobody could open one
    /// like that: it is fetched first and goes out as a new file.
    pub(super) async fn take_along(self: &Arc<Self>, post: Message, message: wa::Message) -> Result<(Message, wa::Message)> {
        let mut message = message.into_base_message();
        if !post.kind.has_media() {
            return Ok((post, message));
        }
        self.download(post.chat.clone(), post.id.clone(), true).await;
        let post = self.keep(self.store.message(&post.chat, &post.id)).flatten().unwrap_or(post);
        if post.detail.media.as_ref().is_none_or(|m| m.path.is_none()) {
            return Err(anyhow!("The file of this post could not be fetched, so it was not forwarded. Check your connection and try again."));
        }
        send::forget_upload(&mut message);
        Ok((post, message))
    }

    // ---- which ones I follow --------------------------------------------------------------

    fn follows(&self, channel: &str) -> bool {
        self.keep(self.store.follows(channel)) == Some(true)
    }

    /// The channel on screen, when it is one.
    fn channel_on_screen(&self) -> Option<String> {
        self.state.lock().open.clone().filter(|open| ChatKind::of(open) == ChatKind::Channel)
    }

    /// Takes care of the channels after connecting.
    pub(super) async fn on_connected_channels(self: Arc<Self>) {
        if let Some(open) = self.channel_on_screen() {
            tokio::spawn({
                let app = self.clone();
                async move { app.watch_channel(open).await }
            });
        }
        self.list_channels().await;
    }

    /// Something about my channels was changed elsewhere.
    pub(super) fn channels_changed(self: &Arc<Self>) {
        let app = self.clone();
        tokio::spawn(async move {
            // Following says so more than once.
            tokio::time::sleep(Duration::from_secs(2)).await;
            app.list_channels().await;
        });
    }

    /// Reads which channels I follow, and what is new in each. The list is all there is to say that one was
    /// followed or left on the phone.
    async fn list_channels(self: &Arc<Self>) {
        {
            let mut state = self.state.lock();
            state.channels.again = true;
            if std::mem::replace(&mut state.channels.listing, true) {
                return;
            }
        }
        while std::mem::take(&mut self.state.lock().channels.again) {
            for wait in [0, 5, 30, 120] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let Ok(client) = self.client() else { break };
                let before = self.followed();
                match client.newsletter().list_subscribed().await {
                    Ok(list) => {
                        self.take_list(&client, list, &before).await;
                        break;
                    }
                    Err(error) => log::debug!("the channels could not be listed: {error}"),
                }
            }
        }
        self.state.lock().channels.listing = false;
    }

    fn followed(&self) -> Vec<String> {
        self.keep(self.store.channels(&self.me())).unwrap_or_default().into_iter().map(|c| c.facts.jid).collect()
    }

    /// `before` are the channels that were followed when the list was asked for. What was followed or left here
    /// since is not in it, and stays the way it is.
    async fn take_list(self: &Arc<Self>, client: &Arc<Client>, list: Vec<NewsletterMetadata>, before: &[String]) {
        let (gone, list) = compare(before, &self.followed(), list);
        gone.iter().for_each(|channel| self.forget_channel(channel));
        for meta in &list {
            self.keep(self.store.follow(&facts(meta), Some(meta.muted.unwrap_or(true))));
        }
        self.emit(Out::Chats);
        for meta in &list {
            let channel = bare(&meta.jid.to_string());
            self.keep_picture(meta).await;
            if !self.is_online() {
                return;
            }
            if self.is_stale(&channel) {
                if let Err(error) = self.catch_up(client, &channel, NEW).await {
                    log::debug!("{error}");
                }
                tokio::time::sleep(PAUSE).await;
            }
        }
    }

    /// Whether a channel has not been asked for a while. It counts as asked from now on.
    fn is_stale(&self, channel: &str) -> bool {
        let before = self.state.lock().channels.checked.insert(channel.to_owned(), now());
        before.is_none_or(|at| at < now() - STALE)
    }

    fn forget_channel(self: &Arc<Self>, channel: &str) {
        if let Some((files, picture)) = self.keep(self.store.unfollow(channel)) {
            self.discard(Ok(files));
            if let Some(picture) = picture.map(std::path::PathBuf::from).filter(|p| p.starts_with(self.paths.avatars())) {
                let _ = std::fs::remove_file(picture);
            }
        }
        self.state.lock().channels.checked.remove(channel);
        self.changed(channel);
    }

    /// Fetches the picture of a channel unless it is here.
    async fn keep_picture(&self, meta: &NewsletterMetadata) {
        let channel = bare(&meta.jid.to_string());
        let crate::store::Face { path: old, id: known, .. } = self.face(&channel);
        let Some(path) = meta.picture_url.as_ref().or(meta.preview_url.as_ref()) else {
            if old.is_some() {
                self.keep(self.store.set_avatar(&channel, None, None));
            }
            return;
        };
        let id = picture_id(path);
        if known.as_deref() == Some(id) && old.as_ref().is_some_and(|p| std::path::Path::new(p).exists()) {
            return;
        }
        let Some(bytes) = picture(path).await else { return };
        // A new name for each picture, so no cache shows the old one.
        let name = format!("{}-{}.jpg", user_of(&channel), &crate::settings::hex(&Sha256::digest(id.as_bytes()))[..16]);
        let file = self.paths.avatars().join(name);
        if let Err(error) = std::fs::write(&file, &bytes) {
            log::warn!("the picture of a channel could not be saved: {error}");
            return;
        }
        let file = file.to_string_lossy().into_owned();
        self.keep(self.store.set_avatar(&channel, Some(&file), Some(id)));
        if let Some(old) = old.filter(|o| *o != file) {
            let _ = std::fs::remove_file(old);
        }
        self.emit(Out::Chats);
    }

    // ---- posts ----------------------------------------------------------------------------

    /// Files what came from a channel. Returns the posts that were not here before.
    fn file_entries(self: &Arc<Self>, channel: &str, entries: Vec<Entry>, live: bool) -> Vec<String> {
        let (mut posts, mut changed) = (vec![], false);
        for entry in entries {
            match entry {
                Entry::Post(mut row, edited) => {
                    self.fill(channel, &mut row.detail);
                    posts.push((*row, edited));
                }
                Entry::Gone(id, number) => {
                    let id = self.keep(self.store.post_id(channel, number)).flatten().unwrap_or(id);
                    if self.keep(self.store.message(channel, &id)).flatten().is_some_and(|m| !m.deleted) {
                        let keep = self.policy.read().keep_deleted;
                        self.discard(self.store.revoke(channel, &id, keep));
                        changed = true;
                    }
                }
            }
        }
        posts.sort_by_key(|(row, _)| (row.ts, row.detail.post.as_ref().map(|p| p.number)));
        let (fresh, different) = self.keep(self.store.file_posts(channel, &posts, live)).unwrap_or_default();
        if changed || different {
            self.changed(channel);
        }
        fresh
    }

    /// Reads the newest posts, and goes on from there until they meet the ones that are here.
    async fn catch_up(self: &Arc<Self>, client: &Client, channel: &str, count: u32) -> Result<()> {
        let jid = parse_jid(channel)?;
        let newest = self.keep(self.store.newest_post(channel)).flatten();
        let (mut entries, mut before, mut read) = (vec![], None, 0);
        loop {
            let page = client.newsletter().get_messages(&jid, count, before).await.say("The posts of this channel could not be loaded.")?;
            read += page.len();
            let first = page.iter().map(|p| p.server_id).min();
            entries.extend(page.iter().filter_map(|p| entry(channel, p)));
            // What is further back than the archive reaches would only be deleted again.
            match first {
                Some(first) if newest.is_some_and(|newest| first > newest + 1) && read < KEPT && before != Some(first) => before = Some(first),
                _ => break,
            }
        }
        self.file_entries(channel, entries, false);
        self.state.lock().channels.checked.insert(channel.to_owned(), now());
        Ok(())
    }

    async fn older_posts(self: &Arc<Self>, channel: String) {
        // One that is opened right after the start asks before there is a connection.
        for _ in 0..30 {
            if self.is_online() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let before = self.keep(self.store.oldest_post(&channel)).flatten();
        let found = match (self.client(), parse_jid(&channel)) {
            (Ok(client), Ok(jid)) => match client.newsletter().get_messages(&jid, OLDER, before).await {
                Ok(page) => !self.file_entries(&channel, page.iter().filter_map(|p| entry(&channel, p)).collect(), false).is_empty(),
                Err(error) => {
                    log::debug!("older posts could not be loaded: {error}");
                    false
                }
            },
            _ => false,
        };
        self.emit(Out::Older { chat: channel, found });
    }

    /// Keeps the channel on screen up to date for as long as it is there: new and changed posts, what I did
    /// with them elsewhere, and the numbers, which the server sends for a few minutes at a time.
    async fn watch_channel(self: &Arc<Self>, channel: String) {
        let turn = {
            let mut state = self.state.lock();
            state.open = Some(channel.clone());
            state.channels.turn += 1;
            state.channels.turn
        };
        let there = || {
            let is_open = {
                let state = self.state.lock();
                state.channels.turn == turn && state.open.as_deref() == Some(channel.as_str())
            };
            // Nothing says that a chat was closed, and one that was left is closed for good.
            is_open && self.follows(&channel)
        };
        let Ok(jid) = parse_jid(&channel) else { return };
        let mut first = true;
        while let (true, Ok(client)) = (there(), self.client()) {
            // Nobody looks at it behind other windows; what is new is sent all the same.
            if !first && !self.front.load(Ordering::Relaxed) {
                // Whoever holds on to it keeps the session open, which then cannot be deleted by logging out.
                drop(client);
                tokio::time::sleep(Duration::from_secs(20)).await;
                continue;
            }
            first = false;
            if let Err(error) = self.catch_up(&client, &channel, OPEN).await {
                log::debug!("{error}");
            }
            self.catch_up_with_mine(&client, &jid, &channel).await;
            let lasts = client.newsletter().subscribe_live_updates(&jid).await.unwrap_or_else(|error| {
                log::debug!("the numbers of a channel are not sent: {error}");
                300
            });
            drop(client);
            tokio::time::sleep(Duration::from_secs(lasts.saturating_sub(5).max(25))).await;
        }
    }

    /// Reads what I chose on the newest posts, which may have been on the phone.
    async fn catch_up_with_mine(&self, client: &Client, jid: &Jid, channel: &str) {
        const MOST: u32 = 100;
        let mine = match client.newsletter().get_my_addons(jid, MOST).await {
            Ok(mine) => mine,
            Err(error) => return log::debug!("my reactions in a channel could not be read: {error}"),
        };
        let page = self.keep(self.store.page_before(channel, None, OPEN as usize)).unwrap_or_default();
        let marks = page.into_iter().filter_map(|m| {
            let number = m.detail.post.as_ref()?.number;
            let on = mine.iter().find(|a| a.server_id == number);
            let emoji = on.and_then(|a| a.reaction.as_ref()).map(|r| r.code.clone());
            // Without a word about it there is none, unless the answer was cut short.
            let emoji = emoji.or_else(|| (mine.len() < MOST as usize).then(String::new))?;
            let vote = on.and_then(|a| a.poll_vote.as_ref()).zip(m.detail.poll.as_ref());
            let vote = vote.map(|(v, poll)| actions::picked(&poll.options, &v.option_hashes.iter().map(|h| h.to_vec()).collect::<Vec<_>>()));
            Some((m.id, emoji, vote))
        });
        let marks: Vec<_> = marks.collect();
        if self.keep(self.store.settle_mine(channel, &self.me(), &marks)) == Some(true) {
            self.emit(Out::Messages(channel.to_owned()));
        }
    }

    /// A post that is sent while Tern is connected.
    pub(super) fn on_post(self: &Arc<Self>, inbound: &InboundMessage, live: bool) {
        let info = &*inbound.info;
        let channel = self.canonical(&info.source.chat);
        // Followed on the phone a moment ago, or left.
        if !self.follows(&channel) {
            return self.channels_changed();
        }
        let (id, ts) = (info.id.to_string(), info.timestamp.as_secs());
        let entry = match convert::parse(&inbound.message) {
            Parsed::Edit { id, text } => {
                self.keep(self.store.edit(&channel, &id, &text, ts));
                return self.changed(&channel);
            }
            Parsed::Revoke { id } => Some(Entry::Gone(id, 0)),
            _ if is_companion(&inbound.message) => None,
            _ => {
                let counts = Post { number: info.newsletter_server_id.unwrap_or(0), ..Default::default() };
                let row = row(&channel, id, ts, info.source.is_from_me, &inbound.message, counts);
                row.map(|row| Entry::Post(Box::new(row), matches!(info.edit, EditAttribute::AdminEdit | EditAttribute::MessageEdit)))
            }
        };
        for id in self.file_entries(&channel, entry.into_iter().collect(), true) {
            if live && !info.is_offline && !info.source.is_from_me {
                self.emit(Out::Arrived { chat: channel.clone(), id, mentions_me: false });
            }
        }
    }

    /// New numbers for posts of the channel on screen.
    pub(super) fn on_counts(&self, update: &NewsletterLiveUpdate) {
        let channel = self.canonical(&update.newsletter_jid);
        let mut changed = false;
        for post in &update.messages {
            let result = self.store.update_post(&channel, post.server_id, |d| {
                let options = d.poll.as_ref().map(|p| p.options.clone()).unwrap_or_default();
                let known = d.post.get_or_insert_default();
                known.reactions = post.reactions.iter().filter(|r| r.count > 0).map(|r| (r.code.clone(), r.count)).collect();
                known.forwards = post.forwards_count.or(known.forwards);
                if !post.votes.is_empty() && !known.closed {
                    known.votes = tally(&options, &post.votes.iter().map(|v| (v.option_hash, v.count)).collect::<Vec<_>>());
                }
            });
            changed |= self.keep(result) == Some(true);
        }
        if changed {
            self.emit(Out::Messages(channel));
        }
    }

    /// Makes the archive forget what is further back than it should reach.
    pub(super) fn trim_channels(self: &Arc<Self>) {
        let open = self.channel_on_screen();
        if let Some((channels, files)) = self.keep(self.store.trim_channels(KEPT, open.as_deref())) {
            channels.into_iter().for_each(|channel| self.emit(Out::Messages(channel)));
            self.discard(Ok(files));
        }
    }
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::{NewsletterMessageType, NewsletterPollVote, NewsletterReactionCount};

    use super::*;

    const MUSEUM: &str = "120363000000000001@newsletter";

    /// A post with this number, as the history has it.
    fn sent(number: u64, message: Option<wa::Message>) -> NewsletterMessage {
        let reaction = NewsletterReactionCount::builder().code("👍".to_owned()).count(12).build();
        NewsletterMessage::builder()
            .message_id(MessageId::new(format!("3EB0{number}")).unwrap())
            .server_id(number)
            .timestamp(1_800_000_000 + number)
            .message_type(NewsletterMessageType::Text)
            .edit(EditAttribute::Empty)
            .is_sender(false)
            .is_wamo_sub(false)
            .maybe_message(message)
            .reactions(vec![reaction])
            .build()
    }
    fn read(p: &NewsletterMessage) -> (NewMessage, bool) {
        match entry(MUSEUM, p) {
            Some(Entry::Post(row, edited)) => (*row, edited),
            _ => panic!("no post"),
        }
    }
    fn poll(options: &[&str]) -> wa::Message {
        let mut p = wa::message::PollCreationMessage::default();
        p.name = Some("Which one?".into());
        p.selectable_options_count = Some(1);
        p.options = options
            .iter()
            .map(|name| {
                let mut o = wa::message::poll_creation_message::Option::default();
                o.option_name = Some(name.to_string());
                o
            })
            .collect();
        let mut m = wa::Message::default();
        m.poll_creation_message_v3 = MessageField::some(p);
        m
    }

    #[test]
    fn codes_are_read_from_links() {
        let code = "0029VaDEMOdemoDEMO12345Q";
        for input in [
            code.to_owned(),
            format!("https://whatsapp.com/channel/{code}"),
            format!(" https://www.whatsapp.com/channel/{code}/118?x=1 "),
            format!("whatsapp.com/channel/{code}/"),
        ] {
            assert_eq!(channel_code(&input).as_deref(), Some(code), "{input}");
        }
        for input in ["", "museum", "https://chat.whatsapp.com/AbCdEfGhIjKlMnOpQrStUv", "https://whatsapp.com/channel/", "a channel about old machines"] {
            assert_eq!(channel_code(input), None, "{input}");
        }
    }

    #[test]
    fn a_post_is_by_its_channel_and_brings_its_numbers() {
        let mut p = sent(118, Some(wa::Message::text("Closed on Monday")));
        (p.views_count, p.forwards_count) = (Some(4210), Some(7));
        let (row, edited) = read(&p);
        assert_eq!((row.id.as_str(), row.chat.as_str(), row.sender.as_str(), row.from_me), ("3EB0118", MUSEUM, MUSEUM, false));
        assert_eq!((row.ts, row.kind, row.text.as_str(), edited), (1_800_000_118, Kind::Text, "Closed on Monday", false));
        let known = Post { number: 118, views: Some(4210), forwards: Some(7), reactions: vec![("👍".into(), 12)], ..Default::default() };
        assert_eq!(row.detail.post, Some(known));
        // One that comes without an id is found again by its number.
        p.message_id = None;
        assert!(read(&p).0.id == "post-118" && is_nameless("post-118") && !is_nameless("3EB0118"));
        // A change moves the time of the message, not that of the post.
        (p.original_timestamp, p.last_edit_timestamp_ms, p.edit) = (Some(1_700_000_000), Some(1_800_000_118_000), EditAttribute::AdminEdit);
        let (row, edited) = read(&p);
        assert_eq!((row.ts, edited), (1_700_000_000, true));
    }

    #[test]
    fn pictures_in_channels_have_no_key() {
        let mut image = wa::message::ImageMessage::default();
        (image.caption, image.mimetype) = (Some("The new wall".into()), Some("image/jpeg".into()));
        (image.width, image.height, image.file_length) = (Some(1200), Some(800), Some(90_000));
        image.direct_path = Some("/v/t62/wall".into());
        let mut m = wa::Message::default();
        m.image_message = MessageField::some(image);
        let mut p = sent(5, Some(m));
        let row = read(&p).0;
        let media = row.detail.media.unwrap();
        assert_eq!((row.kind, row.text.as_str(), media.width, media.size), (Kind::Image, "The new wall", 1200, 90_000));
        // The same picture once more in high quality is no post.
        p.message_association_type = Some(Companion::HdImageDualUpload);
        assert!(entry(MUSEUM, &p).is_none());
        p.message_association_type = Some(Companion::Other("media_album".into()));
        assert!(entry(MUSEUM, &p).is_some());
    }

    #[test]
    fn votes_are_counted_by_the_option_they_are_for() {
        let vote = |option: &str, count| NewsletterPollVote::builder().option_hash(Sha256::digest(option.as_bytes()).into()).count(count).build();
        let mut p = sent(9, Some(poll(&["Oost", "Noord", "Zuid"])));
        p.votes = vec![vote("Noord", 31), vote("Oost", 12), vote("gone", 3)];
        let row = read(&p).0;
        assert_eq!((row.kind, row.text.as_str()), (Kind::Poll, "Which one?"));
        assert_eq!(row.detail.post.unwrap().votes, [12, 31, 0]);

        // The result of a poll is a post of its own that nobody can vote in.
        let mut result = wa::message::PollResultSnapshotMessage::default();
        result.name = Some("Which one?".into());
        let option = |name: &str, n| {
            let mut v = wa::message::poll_result_snapshot_message::PollVote::default();
            (v.option_name, v.option_vote_count) = (Some(name.to_owned()), Some(n));
            v
        };
        result.poll_votes = vec![option("Oost", 40), option("Noord", 60)];
        let mut m = wa::Message::default();
        m.poll_result_snapshot_message = MessageField::some(result);
        let row = read(&sent(10, Some(m))).0;
        let post = row.detail.post.unwrap();
        assert_eq!((row.kind, post.votes, post.closed, post.number), (Kind::Poll, vec![40, 60], true, 10));
        assert_eq!(row.detail.poll.unwrap().options, ["Oost", "Noord"]);
    }

    #[test]
    fn what_was_taken_back_or_is_empty_is_no_post() {
        let mut p = sent(7, None);
        assert!(entry(MUSEUM, &p).is_none());
        p.edit = EditAttribute::AdminRevoke;
        assert!(matches!(entry(MUSEUM, &p), Some(Entry::Gone(id, 7)) if id == "3EB07"));
    }

    #[test]
    fn a_list_does_not_undo_what_was_done_since_it_was_asked_for() {
        let channel = |n: u32| format!("12036300000000000{n}@newsletter");
        let meta = |n: u32| {
            let about = NewsletterMetadata::builder().jid(channel(n).parse::<Jid>().unwrap()).name(format!("Channel {n}")).subscriber_count(1);
            about.verification(NewsletterVerification::Unverified).state(NewsletterState::Active).build()
        };
        // 1 is still followed, 2 was left on the phone, 3 was left here just now, 4 was followed here just now, and
        // 5 was followed on the phone.
        let (gone, list) = compare(&[1, 2, 3].map(channel), &[1, 2, 4].map(channel), [1, 3, 5].map(meta).into());
        assert_eq!(gone, [channel(2)]);
        assert_eq!(list.iter().map(|m| facts(m).name).collect::<Vec<_>>(), ["Channel 1", "Channel 5"]);
        assert!(facts(&meta(1)).link().is_none() && !facts(&meta(1)).verified);
    }

    #[test]
    fn a_picture_is_known_by_its_place_and_not_by_the_signature() {
        assert_eq!(picture_id("/v/t61/museum_n.jpg?oh=1&oe=2"), "/v/t61/museum_n.jpg");
        assert_eq!(picture_id("/v/t61/museum_n.jpg"), "/v/t61/museum_n.jpg");
    }
}
