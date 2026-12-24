//! Domain types shared by the backends, the store and the interface.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

pub const STATUS_CHAT: &str = "status@broadcast";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChatKind {
    Direct,
    Group,
    Channel,
    Broadcast,
}

impl ChatKind {
    pub fn of(jid: &str) -> Self {
        match jid.rsplit('@').next().unwrap_or_default() {
            "g.us" => Self::Group,
            "newsletter" => Self::Channel,
            "broadcast" => Self::Broadcast,
            _ => Self::Direct,
        }
    }
}

/// One conversation, joined with its last message for the chat list.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub jid: String,
    pub name: String,
    pub kind: ChatKind,
    pub last_ts: i64,
    pub preview: Option<Preview>,
    pub unread: u32,
    /// Marked unread by hand: shows a dot rather than a count.
    pub marked_unread: bool,
    pub mentions: u32,
    pub pinned: i64,
    pub archived: bool,
    /// Unix seconds; `i64::MAX` is "always".
    pub muted_until: i64,
    pub locked: bool,
    pub favorite: bool,
    pub avatar: Option<String>,
    pub draft: String,
    /// The message the draft answers.
    pub draft_quote: Option<String>,
    pub note: String,
    pub folders: Vec<i64>,
    pub ephemeral: u32,
    pub appearance: Option<String>,
    pub alert: AlertRule,
}

impl Chat {
    pub fn is_muted(&self, now: i64) -> bool {
        self.muted_until > now
    }
    pub fn is_group(&self) -> bool {
        self.kind == ChatKind::Group
    }
    pub fn is_channel(&self) -> bool {
        self.kind == ChatKind::Channel
    }
}

/// A channel that I follow. What it shares with a chat, such as its name, its last post, how many are new
/// and whether it is muted, is kept like one, but it is no chat: it is in no list or count of those.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    pub chat: Arc<Chat>,
    pub facts: ChannelFacts,
}

/// What a channel says about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChannelFacts {
    pub jid: String,
    pub name: String,
    pub about: String,
    pub followers: u64,
    pub verified: bool,
    /// The end of the link that leads to it.
    pub invite: String,
    pub created: i64,
    /// I may post in it, which Tern cannot do.
    pub admin: bool,
}

impl ChannelFacts {
    /// The link to pass on, once it is known.
    pub fn link(&self) -> Option<String> {
        (!self.invite.is_empty()).then(|| format!("https://whatsapp.com/channel/{}", self.invite))
    }
}

/// The channel behind a link that somebody looked up.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundChannel {
    pub facts: ChannelFacts,
    /// Its picture, as a file that is read into memory: nothing is kept of a channel that is not followed.
    pub picture: Option<Arc<Vec<u8>>>,
    pub followed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertRule {
    #[default]
    Default,
    /// Notify even while the chat is muted or focus hours are on.
    Always,
    MentionsOnly,
    Never,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub from_me: bool,
    pub sender: String,
    pub kind: Kind,
    pub text: String,
    pub status: Delivery,
    pub deleted: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Delivery {
    Failed = 0,
    #[default]
    Pending = 1,
    Sent = 2,
    Delivered = 3,
    Read = 4,
    Played = 5,
}

impl Delivery {
    pub fn from_i64(v: i64) -> Self {
        match v {
            0 => Self::Failed,
            2 => Self::Sent,
            3 => Self::Delivered,
            4 => Self::Read,
            5 => Self::Played,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Text,
    Image,
    Video,
    Gif,
    Audio,
    Voice,
    Document,
    Sticker,
    Location,
    Contact,
    Poll,
    Event,
    Invite,
    Call,
    /// Group changes and other centred notices.
    Notice,
    ViewOnce,
    Unsupported,
}

macro_rules! kinds {
    ($($k:ident = $s:literal),+ $(,)?) => {
        impl Kind {
            pub fn as_str(self) -> &'static str { match self { $(Kind::$k => $s),+ } }
            pub fn parse(s: &str) -> Self { match s { $($s => Kind::$k,)+ _ => Kind::Unsupported } }
        }
    };
}
kinds!(Text="text", Image="image", Video="video", Gif="gif", Audio="audio", Voice="voice",
    Document="document", Sticker="sticker", Location="location", Contact="contact", Poll="poll",
    Event="event", Invite="invite", Call="call", Notice="notice", ViewOnce="view_once",
    Unsupported="unsupported");

impl Kind {
    /// What the chat list and quotes call a message without text.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Text => "Message",
            Kind::Image => "Photo",
            Kind::Video => "Video",
            Kind::Gif => "GIF",
            Kind::Audio => "Audio",
            Kind::Voice => "Voice message",
            Kind::Document => "Document",
            Kind::Sticker => "Sticker",
            Kind::Location => "Location",
            Kind::Contact => "Contact",
            Kind::Poll => "Poll",
            Kind::Event => "Event",
            Kind::Invite => "Group invite",
            Kind::Call => "Call",
            Kind::Notice => "",
            Kind::ViewOnce => "View-once message",
            Kind::Unsupported => "Unsupported message",
        }
    }
    pub fn icon(self) -> Option<&'static str> {
        Some(match self {
            Kind::Image => "camera-fill",
            Kind::Video => "video-camera-fill",
            Kind::Gif => "gif",
            Kind::Audio => "headphones",
            Kind::Voice => "microphone-fill",
            Kind::Document => "file-fill",
            Kind::Sticker => "sticker-fill",
            Kind::Location => "map-pin-fill",
            Kind::Contact => "user-fill",
            Kind::Poll => "chart-bar-horizontal",
            Kind::Event => "calendar-blank",
            Kind::Invite => "users-fill",
            Kind::Call => "phone-fill",
            Kind::ViewOnce => "view-once",
            _ => return None,
        })
    }
    pub fn has_media(self) -> bool {
        matches!(
            self,
            Kind::Image | Kind::Video | Kind::Gif | Kind::Audio | Kind::Voice | Kind::Document | Kind::Sticker
        )
    }
    /// What can be opened once can be neither passed on nor starred nor saved.
    pub fn can_be_kept(self) -> bool {
        self != Kind::ViewOnce
    }
    /// Kinds that make sense in a gallery.
    pub fn is_visual(self) -> bool {
        matches!(self, Kind::Image | Kind::Video | Kind::Gif)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: String,
    pub chat: String,
    pub sender: String,
    pub sender_name: String,
    pub from_me: bool,
    pub ts: i64,
    pub kind: Kind,
    pub text: String,
    pub status: Delivery,
    pub starred: bool,
    pub pinned: bool,
    pub deleted: bool,
    pub edited: bool,
    pub detail: Detail,
    pub reactions: Vec<Reaction>,
    pub votes: Vec<Vote>,
    pub has_thumb: bool,
}

impl Message {
    /// A post in a channel. It can be read, liked and passed on, but there is nobody to answer.
    pub fn is_post(&self) -> bool {
        ChatKind::of(&self.chat) == ChatKind::Channel
    }
}

/// Everything about a message that is only read with the message itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quote>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<Link>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<ContactCard>,
    /// (user part of the JID, name when known)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<(String, String)>,
    #[serde(skip_serializing_if = "is_false")]
    pub forwarded: bool,
    #[serde(skip_serializing_if = "is_zero")]
    pub ephemeral: u32,
    /// Why a send failed, shown beside the retry button.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<Card>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post: Option<Post>,
    /// Who got a status of mine. They have to hear of it when it is deleted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shown_to: Vec<String>,
}

/// What is known about a post besides what it says. A channel tells how many people did something, never who.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Post {
    /// The number WhatsApp counts the posts of a channel by, for reactions, votes and to ask for older ones.
    /// 0 while it is not known.
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub views: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forwards: Option<u64>,
    /// How often each emoji was chosen, mine included.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<(String, u64)>,
    /// The votes for each option of a poll, mine included, in the order of the options.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub votes: Vec<u64>,
    /// The result of a poll that is over.
    #[serde(skip_serializing_if = "is_false")]
    pub closed: bool,
}

impl Post {
    /// Moves my reaction from one emoji to another, where nothing stands for none. WhatsApp says the new numbers
    /// only a moment later.
    pub fn react(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        if let Some(at) = self.reactions.iter().position(|r| r.0 == from) {
            self.reactions[at].1 = self.reactions[at].1.saturating_sub(1);
            self.reactions.retain(|r| r.1 > 0);
        }
        if to.is_empty() {
            return;
        }
        match self.reactions.iter_mut().find(|r| r.0 == to) {
            Some(r) => r.1 += 1,
            None => self.reactions.push((to.to_owned(), 1)),
        }
    }

    /// The same for what I voted.
    pub fn vote(&mut self, options: &[String], from: &[String], to: &[String]) {
        self.votes.resize(options.len(), 0);
        for (n, option) in self.votes.iter_mut().zip(options) {
            *n = (*n + to.contains(option) as u64).saturating_sub(from.contains(option) as u64);
        }
    }
}

/// What a business puts around the text of its message.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub title: String,
    /// The small print below.
    pub footer: String,
    pub buttons: Vec<CardButton>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CardButton {
    pub label: String,
    pub does: Press,
}

/// What pressing a button of a business does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Press {
    Open(String),
    Copy(String),
    /// A phone number.
    Call(String),
    /// Sends the answer with this number.
    Answer(usize),
    /// Offers several answers.
    Choose(Vec<Choice>),
    /// Something that only the phone can do, such as paying.
    Phone,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    /// The heading it stands under.
    pub group: String,
    pub title: String,
    pub about: String,
    pub answer: usize,
}

impl Card {
    /// What the answer with this number is called.
    pub fn answer(&self, number: usize) -> Option<&str> {
        self.buttons.iter().find_map(|b| match &b.does {
            Press::Answer(n) if *n == number => Some(b.label.as_str()),
            Press::Choose(choices) => choices.iter().find(|c| c.answer == number).map(|c| c.title.as_str()),
            _ => None,
        })
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(v: &u32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Media {
    pub mime: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub seconds: u32,
    pub file_name: String,
    pub pages: u32,
    pub waveform: Vec<u8>,
    /// Absolute path once the file is on this computer.
    pub path: Option<String>,
    pub animated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Quote {
    pub id: String,
    pub sender: String,
    pub sender_name: String,
    pub from_me: bool,
    pub kind: Kind,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Poll {
    pub options: Vec<String>,
    /// 0 allows any number.
    pub selectable: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vote {
    pub voter: String,
    pub voter_name: String,
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub url: String,
    pub title: String,
    pub description: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    pub name: String,
    pub address: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContactCard {
    pub name: String,
    pub phone: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    pub sender: String,
    pub sender_name: String,
    pub emoji: String,
    pub from_me: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Contact {
    pub jid: String,
    pub name: String,
    pub about: String,
    pub avatar: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub id: i64,
    pub name: String,
    pub icon: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snippet {
    pub id: i64,
    pub shortcut: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scheduled {
    pub id: i64,
    pub chat: String,
    /// As it is sent: a person is `@` and the user part of their JID.
    pub text: String,
    /// JIDs of the people in it.
    pub mentions: Vec<String>,
    /// The message it answers.
    pub quote: Option<String>,
    pub at: i64,
    /// It is sent as soon as this person is seen online, and `at` is only the latest moment.
    pub online: bool,
}

/// What stands in a composer, to put it back there or into the schedule dialog.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Written {
    pub chat: String,
    /// As it is shown: a person is `@` and their name.
    pub text: String,
    /// (name, JID) of the people in it.
    pub people: Vec<(String, String)>,
    /// The message it answers.
    pub quote: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reminder {
    pub id: i64,
    pub chat: String,
    pub message: String,
    pub text: String,
    pub at: i64,
    /// Not needed any more once somebody answers.
    pub unless: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallEntry {
    pub id: String,
    pub chat: String,
    pub ts: i64,
    pub video: bool,
    pub from_me: bool,
    pub missed: bool,
}

/// The call this computer is part of, or that is asking for it. There is one at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    /// The person or the group at the other end.
    pub chat: String,
    pub name: String,
    pub incoming: bool,
    /// Whether it was offered as a video call.
    pub video: bool,
    pub phase: CallPhase,
    pub muted: bool,
    /// My camera is on.
    pub camera: bool,
    pub peer_muted: bool,
    pub peer_camera: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallPhase {
    /// Somebody calls and has not been answered.
    Ringing,
    /// I call. `rings` once the other phone does.
    Calling { rings: bool },
    Connecting,
    /// Connected since this moment, in Unix milliseconds.
    Active { since: i64 },
    /// The connection was lost and may come back.
    Reconnecting { since: i64 },
    /// Over, and why in a few words. Said for a moment before it goes away.
    Ended(String),
}

impl Call {
    pub fn incoming(id: String, chat: String, name: String, video: bool) -> Self {
        Self {
            id,
            chat,
            name,
            incoming: true,
            video,
            phase: CallPhase::Ringing,
            muted: false,
            camera: false,
            peer_muted: false,
            peer_camera: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Me {
    pub jid: String,
    pub lid: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Presence {
    Online,
    LastSeen(i64),
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Typing,
    Recording,
    Idle,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupInfo {
    pub jid: String,
    pub subject: String,
    pub description: String,
    pub created: i64,
    pub members: Vec<Member>,
    pub announce: bool,
    pub locked: bool,
    pub i_am_admin: bool,
    pub ephemeral: u32,
    /// I am not in it any more, and nothing else is known about it since.
    pub left: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub jid: String,
    pub name: String,
    pub admin: bool,
    pub owner: bool,
    pub me: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    Starting,
    /// QR payload to show; refreshed by the server.
    Pairing { qr: Option<String>, code: Option<String> },
    Connecting,
    Online,
    /// Why, in whole sentences that are shown as they are. Nothing when it was only lost and Tern keeps trying.
    Offline(String),
    LoggedOut(String),
}

/// The user part of a JID, without server or device.
/// Stands for all members of a group among the people that a message names, where it is written as `@all`.
pub const EVERYONE: &str = "all@everyone";

pub fn user_of(jid: &str) -> &str {
    let user = jid.split('@').next().unwrap_or(jid);
    user.split(':').next().unwrap_or(user)
}

/// Removes the device suffix: `123:4@s.whatsapp.net` is the same person as `123@…`.
pub fn bare(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => format!("{}@{server}", user.split(':').next().unwrap_or(user)),
        None => jid.to_owned(),
    }
}

/// `+31 6 1234 5678`-style grouping, good enough to read a number aloud.
pub fn phone_label(jid: &str) -> String {
    let user = user_of(jid);
    if jid.ends_with("@lid") || user.is_empty() || !user.bytes().all(|b| b.is_ascii_digit()) {
        return if jid.ends_with("@lid") { "Unknown contact".into() } else { user.to_owned() };
    }
    let cc = match user.as_bytes() {
        [b'1' | b'7', ..] => 1,
        [b'2', b'0' | b'7', ..] => 2,
        [b'2', ..] => 3,
        [b'3', b'5' | b'7' | b'8', ..] => 3,
        [b'4', b'2', ..] => 3,
        [b'5', b'0' | b'9', ..] => 3,
        [b'6', b'7'..=b'9', ..] => 3,
        [b'8', b'0' | b'5' | b'8', ..] => 3,
        [b'9', b'6' | b'7' | b'9', ..] => 3,
        _ => 2,
    }
    .min(user.len());
    let (country, rest) = user.split_at(cc);
    let mut out = format!("+{country}");
    let mut left = rest;
    // North America reads its numbers as 3-3-4.
    if country == "1" && rest.len() == 10 {
        return format!("+1 {} {} {}", &rest[..3], &rest[3..6], &rest[6..]);
    }
    while !left.is_empty() {
        let take = if left.len() > 4 && left.len() % 3 != 1 { 3 } else { left.len().min(4) };
        let take = if left.len() == 7 { 3 } else { take };
        out.push(' ');
        out.push_str(&left[..take]);
        left = &left[take..];
    }
    out
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn human_size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.0} KB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

pub fn clock(seconds: u32) -> String {
    if seconds >= 3600 {
        format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jids() {
        assert_eq!(bare("123:4@s.whatsapp.net"), "123@s.whatsapp.net");
        assert_eq!(user_of("123:4@lid"), "123");
        assert_eq!(ChatKind::of("1-2@g.us"), ChatKind::Group);
        assert_eq!(ChatKind::of("120363000000000001@newsletter"), ChatKind::Channel);
    }

    #[test]
    fn my_reaction_and_my_vote_are_counted_at_once() {
        let mut p = Post { reactions: vec![("👍".into(), 12), ("❤️".into(), 1)], ..Default::default() };
        p.react("", "👍");
        p.react("👍", "🎉");
        assert_eq!(p.reactions, [("👍".to_owned(), 12), ("❤️".to_owned(), 1), ("🎉".to_owned(), 1)]);
        p.react("❤️", "❤️");
        p.react("❤️", "");
        // What WhatsApp has not counted yet cannot be taken away.
        p.react("😮", "");
        assert_eq!(p.reactions, [("👍".to_owned(), 12), ("🎉".to_owned(), 1)]);
        let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let options = v(&["Oost", "Noord"]);
        p.vote(&options, &[], &v(&["Noord"]));
        assert_eq!(p.votes, [0, 1]);
        p.vote(&options, &v(&["Noord"]), &v(&["Oost"]));
        p.vote(&options, &v(&["Noord"]), &v(&["Oost"]));
        assert_eq!(p.votes, [2, 0]);
    }

    #[test]
    fn what_a_message_has_not_takes_no_room() {
        let json = serde_json::to_string(&Detail { post: Some(Post { number: 7, ..Default::default() }), ..Default::default() }).unwrap();
        assert_eq!(json, r#"{"post":{"number":7}}"#);
        assert_eq!(serde_json::from_str::<Detail>("{}").unwrap(), Detail::default());
    }

    #[test]
    fn phones_group_without_losing_digits() {
        for user in ["15551234567", "31612345678", "919876543210", "4915112345678", "1", "12"] {
            let label = phone_label(&format!("{user}@s.whatsapp.net"));
            let digits: String = label.chars().filter(char::is_ascii_digit).collect();
            assert_eq!(digits, user);
        }
        assert_eq!(phone_label("12125550142@s.whatsapp.net"), "+1 212 555 0142");
        assert_eq!(phone_label("31600000114@s.whatsapp.net"), "+31 600 000 114");
    }

    #[test]
    fn kinds_round_trip() {
        for k in [Kind::Voice, Kind::ViewOnce, Kind::Notice] {
            assert_eq!(Kind::parse(k.as_str()), k);
        }
    }
}
