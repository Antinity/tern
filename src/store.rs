//! The local archive: SQLite with WAL and full-text search.
//!
//! The backend and the interface each open their own [`Store`] on the same file, so a page read
//! for the screen never waits for a history import.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result};
use parking_lot::{Mutex, MutexGuard};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Value};

use crate::model::*;

pub struct Store {
    db: Mutex<Connection>,
    /// For searches and statistics, which take long and run in the background: the short reads of
    /// the screens, on `db`, must not wait for them.
    side: OnceLock<Mutex<Connection>>,
    path: PathBuf,
}

/// What is known of a profile picture.
#[derive(Debug, Default)]
pub struct Face {
    pub path: Option<String>,
    /// WhatsApp's name for it, which changes with the picture.
    pub id: Option<String>,
    /// When it was last asked for; 0 is never.
    pub asked: i64,
    /// There is a chat with them, or it is a group's.
    pub chat: bool,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS chats(
  jid TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', last_ts INTEGER NOT NULL DEFAULT 0,
  unread INTEGER NOT NULL DEFAULT 0, marked_unread INTEGER NOT NULL DEFAULT 0,
  mentions INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0, muted_until INTEGER NOT NULL DEFAULT 0,
  locked INTEGER NOT NULL DEFAULT 0, favorite INTEGER NOT NULL DEFAULT 0,
  draft TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '',
  ephemeral INTEGER NOT NULL DEFAULT 0, appearance TEXT, alert TEXT NOT NULL DEFAULT 'Default',
  hidden INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS messages(
  chat TEXT NOT NULL, id TEXT NOT NULL, sender TEXT NOT NULL, from_me INTEGER NOT NULL,
  ts INTEGER NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL DEFAULT '',
  status INTEGER NOT NULL DEFAULT 1, starred INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0,
  edited INTEGER NOT NULL DEFAULT 0, detail TEXT NOT NULL DEFAULT '{}',
  thumb BLOB, raw BLOB, PRIMARY KEY(chat, id));
CREATE INDEX IF NOT EXISTS messages_page ON messages(chat, ts, id);
CREATE INDEX IF NOT EXISTS messages_time ON messages(ts);
CREATE INDEX IF NOT EXISTS messages_starred ON messages(starred) WHERE starred = 1;
CREATE INDEX IF NOT EXISTS messages_kind ON messages(chat, kind, ts);
CREATE INDEX IF NOT EXISTS messages_pending ON messages(ts) WHERE status = 1;
CREATE INDEX IF NOT EXISTS messages_hidden ON messages(sender) WHERE sender LIKE '%@lid';
CREATE INDEX IF NOT EXISTS messages_expiring ON messages(ts + json_extract(detail, '$.ephemeral'))
  WHERE json_extract(detail, '$.ephemeral') IS NOT NULL;
CREATE INDEX IF NOT EXISTS messages_file ON messages(json_extract(detail, '$.media.path'))
  WHERE json_extract(detail, '$.media.path') IS NOT NULL;
CREATE TABLE IF NOT EXISTS reactions(
  chat TEXT NOT NULL, id TEXT NOT NULL, sender TEXT NOT NULL, emoji TEXT NOT NULL,
  ts INTEGER NOT NULL, PRIMARY KEY(chat, id, sender)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS reactions_hidden ON reactions(sender) WHERE sender LIKE '%@lid';
CREATE TABLE IF NOT EXISTS votes(
  chat TEXT NOT NULL, id TEXT NOT NULL, voter TEXT NOT NULL, options TEXT NOT NULL,
  ts INTEGER NOT NULL, PRIMARY KEY(chat, id, voter)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS votes_hidden ON votes(voter) WHERE voter LIKE '%@lid';
CREATE TABLE IF NOT EXISTS receipts(
  chat TEXT NOT NULL, id TEXT NOT NULL, who TEXT NOT NULL, status INTEGER NOT NULL,
  ts INTEGER NOT NULL, PRIMARY KEY(chat, id, who, status)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS receipts_hidden ON receipts(who) WHERE who LIKE '%@lid';
CREATE TABLE IF NOT EXISTS edits(
  chat TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, text TEXT NOT NULL,
  PRIMARY KEY(chat, id, ts)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS late(
  chat TEXT NOT NULL, id TEXT NOT NULL, sender TEXT NOT NULL, ts INTEGER NOT NULL, text TEXT,
  keep INTEGER NOT NULL, PRIMARY KEY(chat, id, sender)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS contacts(
  jid TEXT PRIMARY KEY, saved_name TEXT NOT NULL DEFAULT '', push_name TEXT NOT NULL DEFAULT '',
  about TEXT NOT NULL DEFAULT '', avatar TEXT, avatar_id TEXT, avatar_at INTEGER NOT NULL DEFAULT 0,
  blocked INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS aliases(lid TEXT PRIMARY KEY, pn TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS channels(
  jid TEXT PRIMARY KEY, about TEXT NOT NULL DEFAULT '', followers INTEGER NOT NULL DEFAULT 0,
  verified INTEGER NOT NULL DEFAULT 0, invite TEXT NOT NULL DEFAULT '', created INTEGER NOT NULL DEFAULT 0,
  admin INTEGER NOT NULL DEFAULT 0) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS folders(id INTEGER PRIMARY KEY, name TEXT NOT NULL, icon TEXT NOT NULL DEFAULT 'folder', position INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS folder_chats(folder INTEGER NOT NULL, chat TEXT NOT NULL, PRIMARY KEY(folder, chat)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS snippets(id INTEGER PRIMARY KEY, shortcut TEXT NOT NULL UNIQUE, text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS scheduled(id INTEGER PRIMARY KEY, chat TEXT NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS reminders(id INTEGER PRIMARY KEY, chat TEXT NOT NULL, message TEXT NOT NULL, text TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS calls(id TEXT PRIMARY KEY, chat TEXT NOT NULL, ts INTEGER NOT NULL, video INTEGER NOT NULL, from_me INTEGER NOT NULL, missed INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS stickers(path TEXT PRIMARY KEY, used INTEGER NOT NULL, favorite INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(text, content='messages', content_rowid='rowid', tokenize="unicode61 remove_diacritics 2");
CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
  INSERT INTO search(rowid, text) VALUES (new.rowid, new.text); END;
CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
  INSERT INTO search(search, rowid, text) VALUES ('delete', old.rowid, old.text); END;
CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE OF text ON messages BEGIN
  INSERT INTO search(search, rowid, text) VALUES ('delete', old.rowid, old.text);
  INSERT INTO search(rowid, text) VALUES (new.rowid, new.text); END;
"#;

/// Columns that came later: (table, column, definition). The statements above leave a table that is
/// already there as it is.
const ADDED: [(&str, &str, &str); 8] = [
    ("chats", "draft_quote", "TEXT"),
    ("scheduled", "mentions", "TEXT NOT NULL DEFAULT '[]'"),
    ("scheduled", "quote", "TEXT"),
    ("scheduled", "online", "INTEGER NOT NULL DEFAULT 0"),
    ("reminders", "unless", "INTEGER NOT NULL DEFAULT 0"),
    // When somebody answered, which is why nobody was reminded.
    ("reminders", "answered", "INTEGER NOT NULL DEFAULT 0"),
    // In a group: the last message that named or quoted me, until I write there.
    ("chats", "asked", "TEXT"),
    // Nothing up to this moment needs an answer of mine.
    ("chats", "settled", "INTEGER NOT NULL DEFAULT 0"),
];

/// Where a message has its file, written as in the index `messages_file`.
const FILE: &str = "json_extract(detail, '$.media.path')";
/// How long it can be seen that a reminder was not needed.
const SPARED: i64 = 7 * 86_400;

/// A name for `jid`: address book, then what the person calls themselves.
const NAME_OF: &str = "COALESCE(NULLIF(c.saved_name,''), NULLIF(c.push_name,''))";

const MESSAGE_COLUMNS: &str = "m.id, m.chat, m.sender, m.from_me, m.ts, m.kind, m.text, m.status, \
  m.starred, m.pinned, m.deleted, m.edited, m.detail, m.thumb IS NOT NULL, \
  COALESCE(NULLIF(c.saved_name,''), NULLIF(c.push_name,''))";

const MESSAGE_FROM: &str = "FROM messages m LEFT JOIN contacts c ON c.jid = m.sender";

/// What the store needs to file a message; wire details stay in `raw`.
#[derive(Clone, Debug, Default)]
pub struct NewMessage {
    pub id: String,
    pub chat: String,
    pub sender: String,
    pub from_me: bool,
    pub ts: i64,
    pub kind: Kind,
    pub text: String,
    pub status: Delivery,
    pub starred: bool,
    pub detail: Detail,
    pub thumb: Option<Vec<u8>>,
    pub raw: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchFilter {
    pub chat: Option<String>,
    pub kind: Option<Kind>,
    pub from_me: Option<bool>,
    pub links: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatStats {
    pub total: u32,
    pub mine: u32,
    pub first_ts: i64,
    /// Photos, videos and documents.
    pub media: u32,
    pub voice_seconds: u64,
    pub by_hour: [u32; 24],
    pub by_weekday: [u32; 7],
    pub by_month: Vec<(String, u32)>,
    pub top_senders: Vec<(String, u32)>,
    pub top_emoji: Vec<(String, u32)>,
    pub words: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    Archived,
    Locked,
    Favorite,
    MarkedUnread,
}

impl Flag {
    fn column(self) -> &'static str {
        match self {
            Flag::Archived => "archived",
            Flag::Locked => "locked",
            Flag::Favorite => "favorite",
            Flag::MarkedUnread => "marked_unread",
        }
    }
}

/// Whether there is something in this file that SQLite cannot read. A file that is missing or locked
/// is not damaged.
pub fn is_damaged(path: &Path) -> bool {
    use rusqlite::{ErrorCode, OpenFlags};
    let read = || Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?.query_row("SELECT COUNT(*) FROM sqlite_schema", [], |_| Ok(()));
    let code = read().err().and_then(|error| error.sqlite_error_code());
    path.exists() && matches!(code, Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
}

/// Moves a database out of the way with the files that belong to it; returns where it is now.
pub fn set_aside(path: &Path) -> Result<PathBuf> {
    let to = path.with_extension(format!("damaged-{}.db", now()));
    let part = |path: &Path, suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    std::fs::rename(path, &to)?;
    for suffix in ["-wal", "-shm"] {
        if part(path, suffix).exists() {
            std::fs::rename(part(path, suffix), part(&to, suffix))?;
        }
    }
    Ok(to)
}

impl Store {
    fn connect(path: &Path) -> Result<Connection> {
        let db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "temp_store", "MEMORY")?;
        db.pragma_update(None, "cache_size", -16_000)?;
        Ok(db)
    }

    fn side(&self) -> MutexGuard<'_, Connection> {
        // A database in memory exists only on its one connection.
        if self.side.get().is_none()
            && self.path.as_os_str() != ":memory:"
            && let Ok(db) = Self::connect(&self.path)
        {
            let _ = self.side.set(Mutex::new(db));
        }
        self.side.get().unwrap_or(&self.db).lock()
    }

    pub fn open(path: &Path) -> Result<Self> {
        let db = Self::connect(path)?;
        db.execute_batch(SCHEMA)?;
        for (table, column, definition) in ADDED {
            let known = "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)";
            if !db.query_row(known, [table, column], |r| r.get::<_, bool>(0))? {
                db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"))?;
            }
        }
        Ok(Self { db: Mutex::new(db), side: OnceLock::new(), path: path.to_owned() })
    }

    /// Runs `work` in one transaction; used for history imports.
    pub fn batch<T>(&self, work: impl FnOnce(&Tx) -> Result<T>) -> Result<T> {
        let mut db = self.db.lock();
        let tx = db.transaction()?;
        let out = work(&Tx(&tx))?;
        tx.commit()?;
        Ok(out)
    }

    fn write<T>(&self, work: impl FnOnce(&Tx) -> Result<T>) -> Result<T> {
        self.batch(work)
    }

    /// Moves everything from the side file into the archive and empties it.
    pub fn checkpoint(&self) -> Result<()> {
        Ok(self.db.lock().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?)
    }

    // ---- chats ----------------------------------------------------------------------------

    /// Every chat. Channels are none; [`Self::channels`] has them.
    pub fn chats(&self, me: &str) -> Result<Vec<Chat>> {
        self.chats_where(me, "k.hidden = 0 AND k.jid <> 'status@broadcast' AND k.jid NOT LIKE '%@newsletter'", &[])
    }

    pub fn chat(&self, me: &str, jid: &str) -> Result<Option<Chat>> {
        Ok(self.chats_where(me, "k.jid = ?1", &[&jid])?.pop())
    }

    fn chats_where(&self, me: &str, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Chat>> {
        let db = self.db.lock();
        let mut folders: HashMap<String, Vec<i64>> = HashMap::new();
        {
            let mut q = db.prepare_cached("SELECT chat, folder FROM folder_chats")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                folders.entry(r.get(0)?).or_default().push(r.get(1)?);
            }
        }
        let sql = format!(
            "SELECT k.jid, k.name, k.last_ts, k.unread, k.marked_unread, k.mentions, k.pinned, \
              k.archived, k.muted_until, k.locked, k.favorite, k.draft, k.note, k.ephemeral, \
              k.appearance, k.alert, c.avatar, {NAME_OF}, \
              m.from_me, m.sender, m.kind, m.text, m.status, m.deleted, \
              COALESCE(NULLIF(s.saved_name,''), NULLIF(s.push_name,'')), m.detail, k.draft_quote \
             FROM chats k LEFT JOIN contacts c ON c.jid = k.jid \
             LEFT JOIN messages m ON m.rowid = (SELECT rowid FROM messages WHERE chat = k.jid \
               ORDER BY ts DESC, rowid DESC LIMIT 1) \
             LEFT JOIN contacts s ON s.jid = m.sender \
             WHERE {filter} ORDER BY k.pinned DESC, k.last_ts DESC"
        );
        let mut q = db.prepare_cached(&sql)?;
        let rows = q.query_map(args, |r| {
            let jid: String = r.get(0)?;
            let kind = ChatKind::of(&jid);
            let stored: String = r.get(1)?;
            let person: Option<String> = r.get(17)?;
            let name = if jid == me {
                "Message yourself".to_owned()
            } else if kind == ChatKind::Direct {
                person.or((!stored.is_empty()).then_some(stored)).unwrap_or_else(|| phone_label(&jid))
            } else if stored.is_empty() {
                person.unwrap_or_else(|| if kind == ChatKind::Channel { "Channel" } else { "Group" }.into())
            } else {
                stored
            };
            let preview = match r.get::<_, Option<bool>>(18)? {
                Some(from_me) => {
                    let sender: String = r.get(19)?;
                    let kind = Kind::parse(&r.get::<_, String>(20)?);
                    let mut text: String = r.get(21)?;
                    if text.contains('@') {
                        let detail: Detail = serde_json::from_str(&r.get::<_, String>(25)?).unwrap_or_default();
                        text = name_mentions(&text, &detail.mentions);
                    }
                    Some(Preview {
                        from_me,
                        sender: r.get::<_, Option<String>>(24)?.unwrap_or_else(|| phone_label(&sender)),
                        kind,
                        text,
                        status: Delivery::from_i64(r.get(22)?),
                        deleted: r.get(23)?,
                    })
                }
                None => None,
            };
            let alert: String = r.get(15)?;
            Ok(Chat {
                folders: folders.remove(&jid).unwrap_or_default(),
                jid,
                name,
                kind,
                last_ts: r.get(2)?,
                preview,
                unread: r.get(3)?,
                marked_unread: r.get(4)?,
                mentions: r.get(5)?,
                pinned: r.get(6)?,
                archived: r.get(7)?,
                muted_until: r.get(8)?,
                locked: r.get(9)?,
                favorite: r.get(10)?,
                draft: r.get(11)?,
                draft_quote: r.get(26)?,
                note: r.get(12)?,
                ephemeral: r.get(13)?,
                appearance: r.get(14)?,
                alert: match alert.as_str() {
                    "Always" => AlertRule::Always,
                    "MentionsOnly" => AlertRule::MentionsOnly,
                    "Never" => AlertRule::Never,
                    _ => AlertRule::Default,
                },
                avatar: r.get(16)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // ---- channels -------------------------------------------------------------------------

    /// The channels I follow, the ones with the newest posts first.
    pub fn channels(&self, me: &str) -> Result<Vec<Channel>> {
        let chats = self.chats_where(me, "k.jid IN (SELECT jid FROM channels)", &[])?;
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT about, followers, verified, invite, created, admin FROM channels WHERE jid = ?1")?;
        let facts = |chat: &Chat| {
            q.query_row([&chat.jid], |r| {
                Ok(ChannelFacts {
                    jid: chat.jid.clone(),
                    name: chat.name.clone(),
                    about: r.get(0)?,
                    followers: r.get::<_, i64>(1)? as u64,
                    verified: r.get(2)?,
                    invite: r.get(3)?,
                    created: r.get(4)?,
                    admin: r.get(5)?,
                })
            })
        };
        let facts = chats.iter().map(facts).collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(chats.into_iter().zip(facts).map(|(chat, facts)| Channel { chat: Arc::new(chat), facts }).collect())
    }

    pub fn follows(&self, channel: &str) -> Result<bool> {
        Ok(self.db.lock().query_row("SELECT EXISTS(SELECT 1 FROM channels WHERE jid = ?1)", [channel], |r| r.get(0))?)
    }

    /// Files a channel as one that I follow. `muted` is what WhatsApp knows about it; without that a new one is
    /// muted, as on the phone, and one that is here already stays as it is.
    pub fn follow(&self, facts: &ChannelFacts, muted: Option<bool>) -> Result<()> {
        self.write(|tx| {
            let known: bool = tx.0.query_row("SELECT EXISTS(SELECT 1 FROM channels WHERE jid = ?1)", [&facts.jid], |r| r.get(0))?;
            tx.exec(
                "INSERT INTO channels(jid, about, followers, verified, invite, created, admin) VALUES (?1,?2,?3,?4,?5,?6,?7) \
                 ON CONFLICT(jid) DO UPDATE SET about = ?2, followers = ?3, verified = ?4, admin = ?7, \
                   invite = CASE WHEN ?5 <> '' THEN ?5 ELSE invite END, created = CASE WHEN ?6 > 0 THEN ?6 ELSE created END",
                params![facts.jid, facts.about, facts.followers as i64, facts.verified, facts.invite, facts.created, facts.admin],
            )?;
            tx.ensure_chat(&facts.jid, 0)?;
            tx.exec("UPDATE chats SET name = ?2 WHERE jid = ?1", params![facts.jid, facts.name])?;
            // Its posts are by the channel itself, which is found like the writer of any message.
            tx.push_name(&facts.jid, &facts.name)?;
            if let Some(muted) = muted.or((!known).then_some(true)) {
                tx.exec("UPDATE chats SET muted_until = ?2 WHERE jid = ?1", params![facts.jid, if muted { i64::MAX } else { 0 }])?;
            }
            Ok(())
        })
    }

    /// Forgets a channel with its posts. Returns the files that came with them, and its picture.
    pub fn unfollow(&self, channel: &str) -> Result<(Vec<String>, Option<String>)> {
        let picture = self.contact(channel)?.and_then(|c| c.avatar);
        let files = self.delete_chat(channel)?;
        self.write(|tx| {
            tx.exec("DELETE FROM channels WHERE jid = ?1", [channel])?;
            tx.exec("DELETE FROM contacts WHERE jid = ?1", [channel])
        })?;
        Ok((files, picture))
    }

    /// Files posts of a channel, and brings up to date what is counted on those that are here. The flag says
    /// that a post was changed since it was written. A post later than all others is new to me, unless this is
    /// the first time that the channel is read; one that comes in while I follow it (`live`) is so in any case.
    /// Returns which were not here before, and whether anything is different now.
    pub fn file_posts(&self, channel: &str, posts: &[(NewMessage, bool)], live: bool) -> Result<(Vec<String>, bool)> {
        self.write(|tx| {
            let known: Vec<(String, i64, i64)> = tx
                .0
                .prepare_cached("SELECT id, COALESCE(json_extract(detail, '$.post.number'), 0), ts FROM messages WHERE chat = ?1")?
                .query_map([channel], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let newest = known.iter().map(|k| k.2).max();
            let (mut fresh, mut changed) = (vec![], false);
            for (m, edited) in posts {
                let number = m.detail.post.as_ref().map_or(0, |p| p.number as i64);
                if let Some((id, ..)) = known.iter().find(|k| k.0 == m.id || (number > 0 && k.1 == number)) {
                    changed |= tx.revise_post(channel, id, m)?;
                    continue;
                }
                if !tx.insert(m)? {
                    continue;
                }
                if *edited {
                    tx.exec("UPDATE messages SET edited = 1 WHERE chat = ?1 AND id = ?2", [channel, &m.id])?;
                }
                if !m.from_me && newest.map_or(live, |newest| m.ts > newest) {
                    tx.exec("UPDATE chats SET unread = unread + 1 WHERE jid = ?1", [channel])?;
                }
                fresh.push(m.id.clone());
                changed = true;
            }
            Ok((fresh, changed))
        })
    }

    /// Changes what is known about the post with this number. True when it is here and is different now.
    pub fn update_post(&self, channel: &str, number: u64, change: impl FnOnce(&mut Detail)) -> Result<bool> {
        let Some(id) = self.post_id(channel, number)? else { return Ok(false) };
        self.write(|tx| tx.change_detail(channel, &id, change))
    }

    pub fn post_id(&self, channel: &str, number: u64) -> Result<Option<String>> {
        if number == 0 {
            return Ok(None);
        }
        let sql = "SELECT id FROM messages WHERE chat = ?1 AND json_extract(detail, '$.post.number') = ?2";
        Ok(self.db.lock().prepare_cached(sql)?.query_row(params![channel, number as i64], |r| r.get(0)).optional()?)
    }

    /// The number of the oldest post, to ask for the ones before it. Those that only a star keeps here do not
    /// count: between them and the others there are some missing.
    pub fn oldest_post(&self, channel: &str) -> Result<Option<u64>> {
        let sql = "SELECT MIN(json_extract(detail, '$.post.number')) FROM messages \
                   WHERE chat = ?1 AND starred = 0 AND json_extract(detail, '$.post.number') > 0";
        Ok(self.db.lock().query_row(sql, [channel], |r| r.get::<_, Option<i64>>(0))?.map(|n| n as u64))
    }

    /// The number of the newest post.
    pub fn newest_post(&self, channel: &str) -> Result<Option<u64>> {
        let sql = "SELECT MAX(json_extract(detail, '$.post.number')) FROM messages WHERE chat = ?1";
        Ok(self.db.lock().query_row(sql, [channel], |r| r.get::<_, Option<i64>>(0))?.map(|n| n as u64))
    }

    /// Puts my reaction on a post, or takes it back with nothing, and counts it.
    pub fn react_to_post(&self, channel: &str, id: &str, me: &str, emoji: &str, ts: i64) -> Result<()> {
        self.write(|tx| {
            let before: Option<String> =
                tx.0.query_row("SELECT emoji FROM reactions WHERE chat = ?1 AND id = ?2 AND sender = ?3", [channel, id, me], |r| r.get(0)).optional()?;
            tx.react(channel, id, me, emoji, ts)?;
            tx.change_detail(channel, id, |d| d.post.get_or_insert_default().react(before.as_deref().unwrap_or_default(), emoji))?;
            Ok(())
        })
    }

    /// The same for my vote in a poll.
    pub fn vote_on_post(&self, channel: &str, id: &str, me: &str, options: &[String], ts: i64) -> Result<()> {
        self.write(|tx| {
            let before: Option<String> =
                tx.0.query_row("SELECT options FROM votes WHERE chat = ?1 AND id = ?2 AND voter = ?3", [channel, id, me], |r| r.get(0)).optional()?;
            let before: Vec<String> = before.and_then(|b| serde_json::from_str(&b).ok()).unwrap_or_default();
            tx.vote(channel, id, me, options, ts)?;
            tx.change_detail(channel, id, |d| {
                let all = d.poll.as_ref().map(|p| p.options.clone()).unwrap_or_default();
                d.post.get_or_insert_default().vote(&all, &before, options)
            })?;
            Ok(())
        })
    }

    /// Takes over what I did in a channel on another device: what I chose on each of these posts, as WhatsApp has
    /// it. It is in the numbers already.
    pub fn settle_mine(&self, channel: &str, me: &str, posts: &[(String, String, Option<Vec<String>>)]) -> Result<bool> {
        self.write(|tx| {
            let mut changed = false;
            for (id, emoji, options) in posts {
                let here: Option<String> =
                    tx.0.query_row("SELECT emoji FROM reactions WHERE chat = ?1 AND id = ?2 AND sender = ?3", [channel, id, me], |r| r.get(0)).optional()?;
                if here.as_deref().unwrap_or_default() != emoji {
                    tx.react(channel, id, me, emoji, now())?;
                    changed = true;
                }
                if let Some(options) = options {
                    tx.vote(channel, id, me, options, now())?;
                    changed = true;
                }
            }
            Ok(changed)
        })
    }

    /// Keeps the newest posts of every channel and those with a star, and forgets the others: whoever scrolls up
    /// gets them again. `but` is the channel being read, which is left for later. Returns the channels that lost
    /// some, and the files.
    pub fn trim_channels(&self, most: usize, but: Option<&str>) -> Result<(Vec<String>, Vec<String>)> {
        let most = most as i64;
        self.write(|tx| {
            let crowded: Vec<String> = tx
                .0
                .prepare_cached("SELECT jid FROM channels WHERE jid IS NOT ?2 AND (SELECT COUNT(*) FROM messages WHERE chat = jid AND starred = 0) > ?1")?
                .query_map(params![most, but], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let (mut chats, mut files) = (vec![], vec![]);
            for channel in crowded {
                let old = "chat = ?1 AND starred = 0 AND rowid NOT IN \
                           (SELECT rowid FROM messages WHERE chat = ?1 AND starred = 0 ORDER BY ts DESC, rowid DESC LIMIT ?2)";
                files.extend(tx.remove(old, params![channel, most])?.1);
                tx.exec("UPDATE chats SET unread = MIN(unread, ?2) WHERE jid = ?1", params![channel, most])?;
                chats.push(channel);
            }
            Ok((chats, files))
        })
    }

    pub fn set_flag(&self, chat: &str, flag: Flag, on: bool) -> Result<()> {
        self.exec(&format!("UPDATE chats SET {} = ?2 WHERE jid = ?1", flag.column()), params![chat, on])
    }

    pub fn set_pinned(&self, chat: &str, at: i64) -> Result<()> {
        self.exec("UPDATE chats SET pinned = ?2 WHERE jid = ?1", params![chat, at])
    }

    pub fn set_muted(&self, chat: &str, until: i64) -> Result<()> {
        self.exec("UPDATE chats SET muted_until = ?2 WHERE jid = ?1", params![chat, until])
    }

    /// Keeps what is being written in a chat, and the message it answers.
    pub fn set_draft(&self, chat: &str, draft: &str, quote: Option<&str>) -> Result<()> {
        self.exec("UPDATE chats SET draft = ?2, draft_quote = ?3 WHERE jid = ?1", params![chat, draft, quote])
    }

    pub fn set_note(&self, chat: &str, note: &str) -> Result<()> {
        self.exec("UPDATE chats SET note = ?2 WHERE jid = ?1", params![chat, note])
    }

    pub fn set_ephemeral(&self, chat: &str, seconds: u32) -> Result<()> {
        self.exec("UPDATE chats SET ephemeral = ?2 WHERE jid = ?1", params![chat, seconds])
    }

    pub fn set_chat_appearance(&self, chat: &str, json: Option<&str>) -> Result<()> {
        self.exec("UPDATE chats SET appearance = ?2 WHERE jid = ?1", params![chat, json])
    }

    pub fn set_alert(&self, chat: &str, rule: AlertRule) -> Result<()> {
        self.exec("UPDATE chats SET alert = ?2 WHERE jid = ?1", params![chat, format!("{rule:?}")])
    }

    pub fn set_chat_name(&self, chat: &str, name: &str) -> Result<()> {
        self.write(|tx| {
            tx.ensure_chat(chat, 0)?;
            tx.exec("UPDATE chats SET name = ?2 WHERE jid = ?1", params![chat, name])
        })
    }

    /// Chats where it is my turn: the last word is somebody else's, I have read it and it came after `since`. In a
    /// group people talk to each other, and only what names or quotes me asks for an answer. A reaction or a vote of
    /// mine is one, and nobody waits behind the buttons of a business.
    pub fn waiting(&self, me: &str, since: i64) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached(
            "SELECT k.jid, m.kind, m.text, m.detail FROM chats k JOIN messages m ON m.rowid = CASE WHEN k.jid LIKE '%@g.us' \
               THEN (SELECT rowid FROM messages WHERE chat = k.jid AND id = k.asked) \
               ELSE (SELECT rowid FROM messages WHERE chat = k.jid AND kind <> 'notice' AND deleted = 0 ORDER BY ts DESC, rowid DESC LIMIT 1) END \
             WHERE k.last_ts > ?2 AND k.unread = 0 AND k.marked_unread = 0 AND k.archived = 0 AND k.locked = 0 AND k.hidden = 0 AND k.jid <> ?1 \
             AND m.from_me = 0 AND m.deleted = 0 AND m.ts > ?2 AND m.ts > k.settled \
             AND NOT EXISTS (SELECT 1 FROM contacts c WHERE c.jid = k.jid AND c.blocked = 1) \
             AND NOT EXISTS (SELECT 1 FROM reactions r WHERE r.chat = m.chat AND r.id = m.id AND r.sender = ?1) \
             AND NOT EXISTS (SELECT 1 FROM votes v WHERE v.chat = m.chat AND v.id = m.id AND v.voter = ?1)",
        )?;
        let mut rows = q.query(params![me, since])?;
        let mut out = vec![];
        while let Some(r) = rows.next()? {
            let (jid, text): (String, String) = (r.get(0)?, r.get(2)?);
            let detail: Detail = serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default();
            // A call that was taken is over; one that was missed is a question.
            let over = Kind::parse(&r.get::<_, String>(1)?) == Kind::Call && !text.starts_with("Missed");
            let business = detail.card.is_some_and(|c| !c.buttons.is_empty());
            if matches!(ChatKind::of(&jid), ChatKind::Direct | ChatKind::Group) && !over && !business {
                out.push(jid);
            }
        }
        Ok(out)
    }

    /// Takes a chat out of [`Self::waiting`] until something new comes, or puts it back.
    pub fn settle(&self, chat: &str, on: bool) -> Result<()> {
        self.exec("UPDATE chats SET settled = CASE WHEN ?2 THEN last_ts ELSE 0 END WHERE jid = ?1", params![chat, on])
    }

    /// Clears the counters and returns the unread incoming messages, oldest first.
    pub fn mark_read(&self, chat: &str) -> Result<Vec<(String, String)>> {
        self.write(|tx| {
            let unread: i64 = tx
                .0
                .query_row("SELECT unread FROM chats WHERE jid = ?1", [chat], |r| r.get(0))
                .optional()?
                .unwrap_or(0);
            let ids = {
                let mut q = tx.0.prepare_cached(
                    "SELECT id, sender FROM messages WHERE chat = ?1 AND from_me = 0 AND kind <> 'notice' \
                     ORDER BY ts DESC, rowid DESC LIMIT ?2",
                )?;
                let mut v: Vec<(String, String)> =
                    q.query_map(params![chat, unread], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                v.reverse();
                v
            };
            tx.exec("UPDATE chats SET unread = 0, mentions = 0, marked_unread = 0 WHERE jid = ?1", [chat])?;
            Ok(ids)
        })
    }

    /// Read on another device up to this moment; what came later stays unread.
    pub fn read_up_to(&self, chat: &str, ts: i64) -> Result<()> {
        self.write(|tx| {
            tx.exec(
                "UPDATE chats SET unread = MIN(unread, (SELECT COUNT(*) FROM messages \
                   WHERE chat = ?1 AND ts > ?2 AND from_me = 0 AND kind <> 'notice')) WHERE jid = ?1",
                params![chat, ts],
            )?;
            tx.exec("UPDATE chats SET mentions = 0, marked_unread = 0 WHERE jid = ?1 AND unread = 0", [chat])
        })
    }

    // Whatever deletes messages returns the files they had. Another message may still use one:
    // ask [`Self::needs_file`] before deleting it.

    pub fn clear_chat(&self, chat: &str, keep_starred: bool) -> Result<Vec<String>> {
        self.write(|tx| {
            let files = tx.empty(chat, keep_starred)?;
            tx.exec("UPDATE chats SET unread = 0, mentions = 0 WHERE jid = ?1", [chat])?;
            Ok(files)
        })
    }

    pub fn delete_chat(&self, chat: &str) -> Result<Vec<String>> {
        self.write(|tx| {
            let files = tx.empty(chat, false)?;
            tx.exec("DELETE FROM folder_chats WHERE chat = ?1", [chat])?;
            tx.exec("DELETE FROM chats WHERE jid = ?1", [chat])?;
            Ok(files)
        })
    }

    /// Whether a message or the sticker tray uses this file.
    pub fn needs_file(&self, path: &str) -> Result<bool> {
        Ok(self.db.lock().query_row(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE json_extract(detail, '$.media.path') IS NOT NULL \
               AND json_extract(detail, '$.media.path') = ?1) OR EXISTS(SELECT 1 FROM stickers WHERE path = ?1)",
            [path],
            |r| r.get(0),
        )?)
    }

    // ---- messages -------------------------------------------------------------------------

    fn messages(&self, tail: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Message>> {
        Self::messages_on(&self.db.lock(), tail, args)
    }

    fn messages_on(db: &Connection, tail: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Message>> {
        let mut q = db.prepare_cached(&format!("SELECT {MESSAGE_COLUMNS} {MESSAGE_FROM} {tail}"))?;
        let mut list: Vec<Message> = q.query_map(args, read_message)?.collect::<rusqlite::Result<_>>()?;
        let mut react = db.prepare_cached(&format!(
            "SELECT r.sender, r.emoji, {NAME_OF} FROM reactions r LEFT JOIN contacts c ON c.jid = r.sender \
             WHERE r.chat = ?1 AND r.id = ?2 ORDER BY r.ts"
        ))?;
        let mut votes = db.prepare_cached(&format!(
            "SELECT v.voter, v.options, {NAME_OF} FROM votes v LEFT JOIN contacts c ON c.jid = v.voter \
             WHERE v.chat = ?1 AND v.id = ?2 ORDER BY v.ts"
        ))?;
        let me: String = db
            .query_row("SELECT value FROM kv WHERE key = 'me'", [], |r| r.get(0))
            .optional()?
            .unwrap_or_default();
        for m in &mut list {
            m.reactions = react
                .query_map(params![m.chat, m.id], |r| {
                    let sender: String = r.get(0)?;
                    let from_me = sender == me;
                    Ok(Reaction {
                        sender_name: if from_me {
                            "You".into()
                        } else {
                            r.get::<_, Option<String>>(2)?.unwrap_or_else(|| phone_label(&sender))
                        },
                        from_me,
                        emoji: r.get(1)?,
                        sender,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            if m.kind == Kind::Poll {
                m.votes = votes
                    .query_map(params![m.chat, m.id], |r| {
                        let voter: String = r.get(0)?;
                        Ok(Vote {
                            voter_name: if voter == me {
                                "You".into()
                            } else {
                                r.get::<_, Option<String>>(2)?.unwrap_or_else(|| phone_label(&voter))
                            },
                            options: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
                            voter,
                        })
                    })?
                    .collect::<rusqlite::Result<_>>()?;
            }
        }
        Ok(list)
    }

    /// The newest `limit` messages older than `before`, oldest first.
    pub fn page_before(&self, chat: &str, before: Option<(i64, &str)>, limit: usize) -> Result<Vec<Message>> {
        let limit = limit as i64;
        let mut list = match before {
            Some((ts, id)) => self.messages(
                "WHERE m.chat = ?1 AND (m.ts < ?2 OR (m.ts = ?2 AND m.rowid < \
                 (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?3))) ORDER BY m.ts DESC, m.rowid DESC LIMIT ?4",
                &[&chat, &ts, &id, &limit],
            )?,
            None => self.messages("WHERE m.chat = ?1 ORDER BY m.ts DESC, m.rowid DESC LIMIT ?2", &[&chat, &limit])?,
        };
        list.reverse();
        Ok(list)
    }

    /// Everything from `ts` on.
    pub fn page_from(&self, chat: &str, ts: i64) -> Result<Vec<Message>> {
        self.page_between(chat, ts, i64::MAX)
    }

    /// Everything from one moment to another, both included.
    pub fn page_between(&self, chat: &str, from: i64, to: i64) -> Result<Vec<Message>> {
        self.messages("WHERE m.chat = ?1 AND m.ts >= ?2 AND m.ts <= ?3 ORDER BY m.ts, m.rowid", &[&chat, &from, &to])
    }

    /// The oldest `limit` messages newer than `after`, or the first ones of the chat; oldest first.
    pub fn page_after(&self, chat: &str, after: Option<(i64, &str)>, limit: usize) -> Result<Vec<Message>> {
        let limit = limit as i64;
        match after {
            Some((ts, id)) => self.messages(
                "WHERE m.chat = ?1 AND (m.ts > ?2 OR (m.ts = ?2 AND m.rowid > \
                 (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?3))) ORDER BY m.ts, m.rowid LIMIT ?4",
                &[&chat, &ts, &id, &limit],
            ),
            None => self.messages("WHERE m.chat = ?1 ORDER BY m.ts, m.rowid LIMIT ?2", &[&chat, &limit]),
        }
    }

    /// Every message from `ts` on, for an export. Read in pages, so that nothing else waits long.
    pub fn all_from(&self, chat: &str, ts: i64) -> Result<Vec<Message>> {
        const PAGE: usize = 2000;
        let mut all = Self::messages_on(&self.side(), "WHERE m.chat = ?1 AND m.ts >= ?2 ORDER BY m.ts, m.rowid LIMIT ?3", &[&chat, &ts, &(PAGE as i64)])?;
        let mut read = all.len();
        while read == PAGE
            && let Some((ts, id)) = all.last().map(|m| (m.ts, m.id.clone()))
        {
            let next = "WHERE m.chat = ?1 AND (m.ts > ?2 OR (m.ts = ?2 AND m.rowid > \
                        (SELECT rowid FROM messages WHERE chat = ?1 AND id = ?3))) ORDER BY m.ts, m.rowid LIMIT ?4";
            let page = Self::messages_on(&self.side(), next, &[&chat, &ts, &id, &(PAGE as i64)])?;
            read = page.len();
            all.extend(page);
        }
        Ok(all)
    }

    /// Which of these stretches of time have a message in this chat. The end does not belong to them.
    pub fn filled(&self, chat: &str, spans: &[(i64, i64)]) -> Result<Vec<bool>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM messages WHERE chat = ?1 AND ts >= ?2 AND ts < ?3)")?;
        Ok(spans.iter().map(|(from, to)| q.query_row(params![chat, from, to], |r| r.get(0))).collect::<rusqlite::Result<_>>()?)
    }

    /// The first message from `ts` on: its id and time.
    pub fn first_from(&self, chat: &str, ts: i64) -> Result<Option<(String, i64)>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT id, ts FROM messages WHERE chat = ?1 AND ts >= ?2 ORDER BY ts, rowid LIMIT 1")?;
        Ok(q.query_row(params![chat, ts], |r| Ok((r.get(0)?, r.get(1)?))).optional()?)
    }

    /// When the first and the last message of a chat were written.
    pub fn reach(&self, chat: &str) -> Result<Option<(i64, i64)>> {
        let one = |order: &str| {
            let sql = format!("SELECT ts FROM messages WHERE chat = ?1 ORDER BY ts {order} LIMIT 1");
            self.db.lock().prepare_cached(&sql)?.query_row([chat], |r| r.get(0)).optional()
        };
        Ok(one("ASC")?.zip(one("DESC")?))
    }

    /// The message after this one.
    pub fn next_message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        let after = "WHERE m.chat = ?1 AND (m.ts, m.rowid) > (SELECT ts, rowid FROM messages WHERE chat = ?1 AND id = ?2) \
                     ORDER BY m.ts, m.rowid LIMIT 1";
        Ok(self.messages(after, &[&chat, &id])?.pop())
    }

    pub fn message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        Ok(self.messages("WHERE m.chat = ?1 AND m.id = ?2", &[&chat, &id])?.pop())
    }

    pub fn starred(&self) -> Result<Vec<Message>> {
        self.messages(
            "WHERE m.starred = 1 AND m.chat NOT IN (SELECT jid FROM chats WHERE locked = 1) ORDER BY m.ts DESC LIMIT 500",
            &[],
        )
    }

    /// The starred messages of one chat, also of a locked one: for places inside that chat.
    pub fn starred_in(&self, chat: &str) -> Result<Vec<Message>> {
        self.messages("WHERE m.chat = ?1 AND m.starred = 1 ORDER BY m.ts DESC LIMIT 500", &[&chat])
    }

    pub fn pinned_messages(&self, chat: &str) -> Result<Vec<Message>> {
        self.messages("WHERE m.chat = ?1 AND m.pinned = 1 AND m.deleted = 0 ORDER BY m.ts DESC LIMIT 3", &[&chat])
    }

    pub fn gallery(&self, chat: &str, kinds: &[Kind], limit: usize) -> Result<Vec<Message>> {
        let list = kinds.iter().map(|k| format!("'{}'", k.as_str())).collect::<Vec<_>>().join(",");
        self.messages(
            &format!("WHERE m.chat = ?1 AND m.deleted = 0 AND m.kind IN ({list}) ORDER BY m.ts DESC LIMIT ?2"),
            &[&chat, &(limit as i64)],
        )
    }

    pub fn links(&self, chat: &str, limit: usize) -> Result<Vec<Message>> {
        self.messages(
            "WHERE m.chat = ?1 AND m.deleted = 0 AND (m.text LIKE '%http://%' OR m.text LIKE '%https://%') ORDER BY m.ts DESC LIMIT ?2",
            &[&chat, &(limit as i64)],
        )
    }

    /// Status posts of the last day, newest author last.
    pub fn statuses(&self) -> Result<Vec<Message>> {
        self.messages("WHERE m.chat = 'status@broadcast' AND m.deleted = 0 AND m.ts > ?1 ORDER BY m.ts", &[&(now() - 86_400)])
    }

    pub fn search(&self, query: &str, filter: &SearchFilter, limit: usize) -> Result<Vec<Message>> {
        let terms = fts_query(query);
        let mut sql = String::from("WHERE m.deleted = 0 AND m.kind <> 'notice' ");
        let mut args: Vec<Value> = Vec::new();
        if !terms.is_empty() {
            args.push(terms.into());
            // The plus keeps SQLite from fetching every hit of a common word and sorting them all: it
            // goes back in time instead, until there are enough.
            sql.push_str(&format!("AND +m.rowid IN (SELECT rowid FROM search WHERE search MATCH ?{}) ", args.len()));
        } else if !query.trim().is_empty() {
            // The index knows only words; an emoji has to be looked for in the text.
            args.push(query.trim().to_owned().into());
            sql.push_str(&format!("AND instr(m.text, ?{}) > 0 ", args.len()));
        }
        if let Some(chat) = &filter.chat {
            args.push(chat.clone().into());
            sql.push_str(&format!("AND m.chat = ?{} ", args.len()));
        } else {
            sql.push_str("AND m.chat <> 'status@broadcast' AND m.chat NOT IN (SELECT jid FROM chats WHERE locked = 1) ");
        }
        if let Some(kind) = filter.kind {
            args.push(kind.as_str().to_owned().into());
            sql.push_str(&format!("AND m.kind = ?{} ", args.len()));
        }
        if let Some(mine) = filter.from_me {
            args.push((mine as i64).into());
            sql.push_str(&format!("AND m.from_me = ?{} ", args.len()));
        }
        if filter.links {
            sql.push_str("AND m.text LIKE '%http%' ");
        }
        args.push((limit as i64).into());
        sql.push_str(&format!("ORDER BY m.ts DESC LIMIT ?{}", args.len()));
        let refs: Vec<&dyn rusqlite::ToSql> = args.iter().map(|v| v as _).collect();
        Self::messages_on(&self.side(), &sql, &refs)
    }

    pub fn thumb(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .lock()
            .prepare_cached("SELECT thumb FROM messages WHERE chat = ?1 AND id = ?2")?
            .query_row([chat, id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn raw(&self, chat: &str, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .lock()
            .query_row("SELECT raw FROM messages WHERE chat = ?1 AND id = ?2", [chat, id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn oldest(&self, chat: &str) -> Result<Option<(String, bool, i64)>> {
        Ok(self
            .db
            .lock()
            .query_row(
                "SELECT id, from_me, ts FROM messages WHERE chat = ?1 AND kind <> 'notice' ORDER BY ts, rowid LIMIT 1",
                [chat],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }

    /// Files a live message and updates the chat's counters. Returns false for a duplicate.
    pub fn insert(&self, m: &NewMessage, count_unread: bool, mentions_me: bool) -> Result<bool> {
        self.write(|tx| {
            let fresh = tx.insert(m)?;
            if fresh && !m.from_me && m.kind != Kind::Notice {
                tx.exec(
                    "UPDATE chats SET unread = unread + ?2, mentions = mentions + ?3 WHERE jid = ?1",
                    params![m.chat, count_unread, mentions_me],
                )?;
            }
            if fresh && m.kind != Kind::Notice {
                tx.take_turns(m, mentions_me)?;
            }
            Ok(fresh)
        })
    }

    /// Remembers an edit (`text`) or a deletion (no text) whose message has not arrived yet;
    /// [`Tx::insert`] applies it. `keep` as in [`Self::revoke`].
    pub fn hold(&self, chat: &str, id: &str, sender: &str, text: Option<&str>, keep: bool, ts: i64) -> Result<()> {
        self.exec(
            "INSERT OR REPLACE INTO late(chat, id, sender, ts, text, keep) VALUES (?1,?2,?3,?4,?5,?6)",
            params![chat, id, sender, ts, text, keep],
        )
    }

    /// Takes away the stand-in for a message that turned out to be something without a row of its
    /// own, and its share in the unread count.
    pub fn drop_waiting(&self, chat: &str, id: &str) -> Result<()> {
        self.write(|tx| {
            // The newest `unread` incoming messages are the unread ones.
            tx.exec(
                "UPDATE chats SET unread = unread - 1 WHERE jid = ?1 AND unread > (SELECT COUNT(*) FROM messages m, messages w \
                   WHERE w.chat = ?1 AND w.id = ?2 AND m.chat = ?1 AND m.from_me = 0 AND m.kind <> 'notice' \
                   AND (m.ts, m.rowid) > (w.ts, w.rowid))",
                [chat, id],
            )?;
            tx.exec("DELETE FROM messages WHERE chat = ?1 AND id = ?2", [chat, id])
        })
    }

    pub fn set_status(&self, chat: &str, id: &str, status: Delivery) -> Result<bool> {
        // Receipts arrive out of order; a message never goes back from read to delivered. Only one
        // that nobody has received can still fail.
        let n = self.db.lock().execute(
            "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND from_me = 1 AND (status < ?3 OR (?3 = 0 AND status <= 2))",
            params![chat, id, status as i64],
        )?;
        Ok(n > 0)
    }

    /// (chat, id, time) of my messages that have not been sent yet, oldest first.
    pub fn pending(&self) -> Result<Vec<(String, String, i64)>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached(
            "SELECT chat, id, ts FROM messages WHERE status = 1 AND from_me = 1 AND kind NOT IN ('notice', 'call') ORDER BY ts, rowid",
        )?;
        Ok(q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// A pending message left this computer. The server may have refused it already, or the other
    /// side received it, and that stands.
    pub fn mark_sent(&self, chat: &str, id: &str) -> Result<()> {
        self.exec("UPDATE messages SET status = 2 WHERE chat = ?1 AND id = ?2 AND from_me = 1 AND status = 1", params![chat, id])
    }

    /// Gives a message I sent the time the server took it in, which is the time everybody else
    /// sees. True when this moved it.
    pub fn stamp(&self, chat: &str, id: &str, ts: i64) -> Result<bool> {
        self.write(|tx| {
            // The clock here may be a second off; that is no reason to draw the chat again.
            let moved = tx
                .0
                .prepare_cached("UPDATE messages SET ts = ?3 WHERE chat = ?1 AND id = ?2 AND from_me = 1 AND ABS(ts - ?3) > 2")?
                .execute(params![chat, id, ts])?
                > 0;
            if moved {
                tx.exec("UPDATE chats SET last_ts = (SELECT MAX(ts) FROM messages WHERE chat = ?1) WHERE jid = ?1", [chat])?;
            }
            Ok(moved)
        })
    }

    pub fn set_receipt(&self, chat: &str, id: &str, who: &str, status: Delivery, ts: i64) -> Result<()> {
        self.exec(
            "INSERT OR IGNORE INTO receipts(chat, id, who, status, ts) VALUES (?1,?2,?3,?4,?5)",
            params![chat, id, who, status as i64, ts],
        )
    }

    /// (name, status, time), newest first.
    pub fn receipts(&self, chat: &str, id: &str) -> Result<Vec<(String, Delivery, i64)>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached(&format!(
            "SELECT r.who, r.status, r.ts, {NAME_OF} FROM receipts r LEFT JOIN contacts c ON c.jid = r.who \
             WHERE r.chat = ?1 AND r.id = ?2 ORDER BY r.ts DESC"
        ))?;
        let rows = q.query_map([chat, id], |r| {
            let who: String = r.get(0)?;
            Ok((
                r.get::<_, Option<String>>(3)?.unwrap_or_else(|| phone_label(&who)),
                Delivery::from_i64(r.get(1)?),
                r.get(2)?,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn edits(&self, chat: &str, id: &str) -> Result<Vec<(i64, String)>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT ts, text FROM edits WHERE chat = ?1 AND id = ?2 ORDER BY ts")?;
        Ok(q.query_map([chat, id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Applies an edit, keeping what the message said before.
    pub fn edit(&self, chat: &str, id: &str, text: &str, ts: i64) -> Result<()> {
        self.write(|tx| tx.edit(chat, id, text, ts))
    }

    pub fn set_starred(&self, chat: &str, id: &str, on: bool) -> Result<()> {
        self.exec("UPDATE messages SET starred = ?3 WHERE chat = ?1 AND id = ?2", params![chat, id, on])
    }

    pub fn set_message_pinned(&self, chat: &str, id: &str, on: bool) -> Result<()> {
        self.exec("UPDATE messages SET pinned = ?3 WHERE chat = ?1 AND id = ?2", params![chat, id, on])
    }

    /// Marks a message deleted for everyone. `keep` leaves its content readable on this computer.
    pub fn revoke(&self, chat: &str, id: &str, keep: bool) -> Result<Vec<String>> {
        self.write(|tx| tx.revoke(chat, id, keep))
    }

    pub fn delete_message(&self, chat: &str, id: &str) -> Result<Vec<String>> {
        self.write(|tx| Ok(tx.remove("chat = ?1 AND id = ?2", [chat, id])?.1))
    }

    pub fn update_detail(&self, chat: &str, id: &str, change: impl FnOnce(&mut Detail)) -> Result<()> {
        self.write(|tx| tx.change_detail(chat, id, change)).map(|_| ())
    }

    /// Reads the originals of older messages again, for what Tern has learned to show since they came. `read` gets
    /// one that is text or could not be shown, and returns what it is now if that is something else.
    pub fn read_again(&self, read: impl Fn(&[u8]) -> Option<crate::wa::convert::Body>) -> Result<usize> {
        let found = {
            let db = self.db.lock();
            let mut q = db.prepare("SELECT rowid, raw, detail FROM messages WHERE raw IS NOT NULL AND deleted = 0 AND edited = 0 AND kind IN ('text', 'unsupported')")?;
            let mut rows = q.query([])?;
            let mut found = vec![];
            while let Some(r) = rows.next()? {
                if let Some(body) = r.get_ref(1)?.as_blob().ok().and_then(&read) {
                    found.push((r.get::<_, i64>(0)?, body, r.get::<_, String>(2)?));
                }
            }
            found
        };
        self.write(|tx| {
            for (row, body, detail) in &found {
                // Names that were found out later stay.
                let mut detail: Detail = serde_json::from_str(detail).unwrap_or_default();
                (detail.card, detail.media) = (body.detail.card.clone(), detail.media.take().or(body.detail.media.clone()));
                tx.exec(
                    "UPDATE messages SET kind = ?2, text = ?3, detail = ?4, thumb = COALESCE(thumb, ?5) WHERE rowid = ?1",
                    params![row, body.kind.as_str(), body.text, serde_json::to_string(&detail)?, body.thumb],
                )?;
            }
            Ok(found.len())
        })
    }

    pub fn set_raw(&self, chat: &str, id: &str, raw: &[u8]) -> Result<()> {
        self.exec("UPDATE messages SET raw = ?3 WHERE chat = ?1 AND id = ?2", params![chat, id, raw])
    }

    pub fn set_thumb(&self, chat: &str, id: &str, jpeg: &[u8]) -> Result<()> {
        self.exec("UPDATE messages SET thumb = ?3 WHERE chat = ?1 AND id = ?2", params![chat, id, jpeg])
    }

    pub fn react(&self, chat: &str, id: &str, sender: &str, emoji: &str, ts: i64) -> Result<()> {
        self.write(|tx| {
            tx.react(chat, id, sender, emoji, ts)?;
            // A thumb up is an answer as well.
            tx.exec(
                "UPDATE reminders SET answered = ?4 WHERE chat = ?1 AND message = ?2 AND unless = 1 AND answered = 0 \
                 AND ?5 <> '' AND ?3 <> COALESCE((SELECT value FROM kv WHERE key = 'me'), '')",
                params![chat, id, sender, now(), emoji],
            )
        })
    }

    pub fn vote(&self, chat: &str, id: &str, voter: &str, options: &[String], ts: i64) -> Result<()> {
        self.write(|tx| tx.vote(chat, id, voter, options, ts))
    }

    /// Deletes messages whose disappearing timer has run out, and status posts after their day.
    /// Returns the chats that changed and the files.
    pub fn purge_expired(&self) -> Result<(Vec<String>, Vec<String>)> {
        let now = now();
        self.write(|tx| {
            // Written like the index `messages_expiring`, because this runs every minute.
            let expired = "json_extract(detail, '$.ephemeral') IS NOT NULL \
                           AND ts + json_extract(detail, '$.ephemeral') < ?1 AND starred = 0";
            let (mut chats, mut files) = tx.remove(expired, [now])?;
            let (statuses, more) = tx.remove("chat = 'status@broadcast' AND ts < ?1", [now - 86_400])?;
            chats.extend(statuses);
            files.extend(more);
            chats.sort();
            chats.dedup();
            // An edit whose message never came.
            tx.exec("DELETE FROM late WHERE ts < ?1", [now - 30 * 86_400])?;
            tx.exec("DELETE FROM reminders WHERE answered > 0 AND answered < ?1", [now - SPARED])?;
            Ok((chats, files))
        })
    }

    // ---- people ---------------------------------------------------------------------------

    pub fn contacts(&self) -> Result<Vec<Contact>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached(
            "SELECT jid, COALESCE(NULLIF(saved_name,''), push_name), about, avatar FROM contacts \
             WHERE jid LIKE '%@s.whatsapp.net' AND (saved_name <> '' OR push_name <> '') \
             ORDER BY saved_name = '', 2 COLLATE NOCASE",
        )?;
        Ok(q.query_map([], |r| Ok(Contact { jid: r.get(0)?, name: r.get(1)?, about: r.get(2)?, avatar: r.get(3)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Everybody who is in the contacts of the phone, and not only known here because they wrote once.
    pub fn address_book(&self) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT jid FROM contacts WHERE saved_name <> '' ORDER BY jid")?;
        Ok(q.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn contact(&self, jid: &str) -> Result<Option<Contact>> {
        Ok(self
            .db
            .lock()
            .query_row(
                "SELECT jid, COALESCE(NULLIF(saved_name,''), push_name), about, avatar FROM contacts WHERE jid = ?1",
                [jid],
                |r| Ok(Contact { jid: r.get(0)?, name: r.get(1)?, about: r.get(2)?, avatar: r.get(3)? }),
            )
            .optional()?)
    }

    pub fn name_of(&self, jid: &str) -> String {
        if jid == EVERYONE {
            return user_of(EVERYONE).to_owned();
        }
        self.contact(jid)
            .ok()
            .flatten()
            .map(|c| c.name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| phone_label(jid))
    }

    pub fn set_push_name(&self, jid: &str, name: &str) -> Result<()> {
        self.write(|tx| tx.push_name(jid, name))
    }

    pub fn set_saved_name(&self, jid: &str, name: &str) -> Result<()> {
        self.exec(
            "INSERT INTO contacts(jid, saved_name) VALUES (?1, ?2) ON CONFLICT(jid) DO UPDATE SET saved_name = ?2",
            params![jid, name],
        )
    }

    pub fn set_about(&self, jid: &str, about: &str) -> Result<()> {
        self.exec(
            "INSERT INTO contacts(jid, about) VALUES (?1, ?2) ON CONFLICT(jid) DO UPDATE SET about = ?2",
            params![jid, about],
        )
    }

    pub fn set_avatar(&self, jid: &str, path: Option<&str>, id: Option<&str>) -> Result<()> {
        self.exec(
            "INSERT INTO contacts(jid, avatar, avatar_id, avatar_at) VALUES (?1,?2,?3,?4) \
             ON CONFLICT(jid) DO UPDATE SET avatar = ?2, avatar_id = ?3, avatar_at = ?4",
            params![jid, path, id, now()],
        )
    }

    pub fn face(&self, jid: &str) -> Result<Face> {
        let read = |r: &Row| Ok(Face { path: r.get(0)?, id: r.get(1)?, asked: r.get(2)?, chat: r.get(3)? });
        let sql = "SELECT avatar, avatar_id, avatar_at, EXISTS(SELECT 1 FROM chats WHERE jid = ?1) FROM contacts WHERE jid = ?1";
        let known = self.db.lock().query_row(sql, [jid], read);
        Ok(known.optional()?.unwrap_or_default())
    }

    /// The picture is another one by now, but the new one could not be asked for yet.
    pub fn forget_face(&self, jid: &str) -> Result<()> {
        self.exec("UPDATE contacts SET avatar_id = NULL, avatar_at = 0 WHERE jid = ?1", [jid])
    }

    pub fn set_blocked(&self, jids: &[String]) -> Result<()> {
        self.write(|tx| {
            tx.exec("UPDATE contacts SET blocked = 0 WHERE blocked = 1", [])?;
            for jid in jids {
                tx.exec(
                    "INSERT INTO contacts(jid, blocked) VALUES (?1, 1) ON CONFLICT(jid) DO UPDATE SET blocked = 1",
                    [jid],
                )?;
            }
            Ok(())
        })
    }

    pub fn blocked(&self) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT jid FROM contacts WHERE blocked = 1")?;
        Ok(q.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Learns that a hidden id and a phone number are one person, and folds their rows together.
    pub fn learn_alias(&self, lid: &str, pn: &str) -> Result<bool> {
        self.write(|tx| tx.learn_alias(lid, pn))
    }

    /// The phone-number JID for a hidden id when it is known.
    pub fn canonical(&self, jid: &str) -> String {
        let jid = bare(jid);
        if !jid.ends_with("@lid") {
            return jid;
        }
        self.db
            .lock()
            .query_row("SELECT pn FROM aliases WHERE lid = ?1", [&jid], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .unwrap_or(jid)
    }

    // ---- folders, snippets, schedule, reminders -------------------------------------------

    pub fn folders(&self) -> Result<Vec<Folder>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT id, name, icon FROM folders ORDER BY position, id")?;
        Ok(q.query_map([], |r| Ok(Folder { id: r.get(0)?, name: r.get(1)?, icon: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_folder(&self, name: &str) -> Result<i64> {
        let db = self.db.lock();
        db.execute("INSERT INTO folders(name, position) VALUES (?1, (SELECT COUNT(*) FROM folders))", [name])?;
        Ok(db.last_insert_rowid())
    }

    pub fn remove_folder(&self, id: i64) -> Result<()> {
        self.write(|tx| {
            tx.exec("DELETE FROM folder_chats WHERE folder = ?1", [id])?;
            tx.exec("DELETE FROM folders WHERE id = ?1", [id])
        })
    }

    pub fn rename_folder(&self, id: i64, name: &str) -> Result<()> {
        self.exec("UPDATE folders SET name = ?2 WHERE id = ?1", params![id, name])
    }

    /// Puts a folder at `place` in the list, counted from 0.
    pub fn move_folder(&self, id: i64, place: usize) -> Result<()> {
        self.write(|tx| {
            let mut order: Vec<i64> = {
                let mut q = tx.0.prepare_cached("SELECT id FROM folders WHERE id <> ?1 ORDER BY position, id")?;
                q.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
            };
            order.insert(place.min(order.len()), id);
            for (position, id) in order.iter().enumerate() {
                tx.exec("UPDATE folders SET position = ?2 WHERE id = ?1", params![id, position as i64])?;
            }
            Ok(())
        })
    }

    pub fn set_in_folder(&self, id: i64, chat: &str, on: bool) -> Result<()> {
        if on {
            self.exec("INSERT OR IGNORE INTO folder_chats(folder, chat) VALUES (?1, ?2)", params![id, chat])
        } else {
            self.exec("DELETE FROM folder_chats WHERE folder = ?1 AND chat = ?2", params![id, chat])
        }
    }

    pub fn snippets(&self) -> Result<Vec<Snippet>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT id, shortcut, text FROM snippets ORDER BY shortcut")?;
        Ok(q.query_map([], |r| Ok(Snippet { id: r.get(0)?, shortcut: r.get(1)?, text: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_snippet(&self, shortcut: &str, text: &str) -> Result<()> {
        self.exec(
            "INSERT INTO snippets(shortcut, text) VALUES (?1, ?2) ON CONFLICT(shortcut) DO UPDATE SET text = ?2",
            params![shortcut, text],
        )
    }

    pub fn remove_snippet(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM snippets WHERE id = ?1", [id])
    }

    /// Plans a message. `text`, `mentions` and `quote` are what [`crate::wa::Command::Send`] takes.
    pub fn schedule(&self, chat: &str, text: &str, mentions: &[String], quote: Option<&str>, at: i64) -> Result<()> {
        self.plan(chat, text, mentions, quote, at, false)
    }

    /// Plans a message for the moment its person is seen online, or for `at` if that comes first.
    pub fn schedule_online(&self, chat: &str, text: &str, mentions: &[String], quote: Option<&str>, at: i64) -> Result<()> {
        self.plan(chat, text, mentions, quote, at, true)
    }

    fn plan(&self, chat: &str, text: &str, mentions: &[String], quote: Option<&str>, at: i64, online: bool) -> Result<()> {
        self.exec(
            "INSERT INTO scheduled(chat, text, mentions, quote, at, online) VALUES (?1,?2,?3,?4,?5,?6)",
            params![chat, text, serde_json::to_string(mentions)?, quote, at, online],
        )
    }

    pub fn scheduled(&self) -> Result<Vec<Scheduled>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT id, chat, text, mentions, quote, at, online FROM scheduled ORDER BY at")?;
        Ok(q.query_map([], |r| {
            Ok(Scheduled {
                id: r.get(0)?,
                chat: r.get(1)?,
                text: r.get(2)?,
                mentions: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                quote: r.get(4)?,
                at: r.get(5)?,
                online: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }

    /// Removes a scheduled message; true when it was still there, so it is sent once.
    pub fn take_scheduled(&self, id: i64) -> Result<bool> {
        Ok(self.db.lock().execute("DELETE FROM scheduled WHERE id = ?1", [id])? > 0)
    }

    /// `unless` lets go of it when somebody answers before its time.
    pub fn remind(&self, chat: &str, message: &str, text: &str, at: i64, unless: bool) -> Result<()> {
        self.exec("INSERT INTO reminders(chat, message, text, at, unless) VALUES (?1,?2,?3,?4,?5)", params![chat, message, text, at, unless])
    }

    pub fn reminders(&self) -> Result<Vec<Reminder>> {
        self.reminders_where("at FROM reminders WHERE answered = 0 ORDER BY at")
    }

    /// Reminders nobody needed because an answer came, newest first; `at` is when it did.
    pub fn spared(&self) -> Result<Vec<Reminder>> {
        self.reminders_where("answered FROM reminders WHERE answered > 0 ORDER BY answered DESC")
    }

    fn reminders_where(&self, which: &str) -> Result<Vec<Reminder>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached(&format!("SELECT id, chat, message, text, unless, {which}"))?;
        Ok(q.query_map([], |r| {
            Ok(Reminder { id: r.get(0)?, chat: r.get(1)?, message: r.get(2)?, text: r.get(3)?, unless: r.get(4)?, at: r.get(5)? })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }

    pub fn remove_reminder(&self, id: i64) -> Result<()> {
        self.exec("DELETE FROM reminders WHERE id = ?1", [id])
    }

    // ---- calls, stickers, settings --------------------------------------------------------

    pub fn log_call(&self, c: &CallEntry) -> Result<()> {
        self.exec(
            "INSERT INTO calls(id, chat, ts, video, from_me, missed) VALUES (?1,?2,?3,?4,?5,?6) \
             ON CONFLICT(id) DO UPDATE SET missed = ?6",
            params![c.id, c.chat, c.ts, c.video, c.from_me, c.missed],
        )
    }

    pub fn calls(&self) -> Result<Vec<CallEntry>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT id, chat, ts, video, from_me, missed FROM calls ORDER BY ts DESC LIMIT 300")?;
        Ok(q.query_map([], |r| {
            Ok(CallEntry {
                id: r.get(0)?,
                chat: r.get(1)?,
                ts: r.get(2)?,
                video: r.get(3)?,
                from_me: r.get(4)?,
                missed: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }

    pub fn use_sticker(&self, path: &str) -> Result<()> {
        self.exec(
            "INSERT INTO stickers(path, used) VALUES (?1, ?2) ON CONFLICT(path) DO UPDATE SET used = ?2",
            params![path, now()],
        )
    }

    pub fn stickers(&self) -> Result<Vec<String>> {
        let db = self.db.lock();
        let mut q = db.prepare_cached("SELECT path FROM stickers ORDER BY favorite DESC, used DESC LIMIT 200")?;
        let list: Vec<String> = q.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(list.into_iter().filter(|p| Path::new(p).exists()).collect())
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.db.lock().query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
    }

    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.exec("INSERT OR REPLACE INTO kv(key, value) VALUES (?1, ?2)", params![key, value])
    }

    /// The folder of the account may have been moved, as that of a portable Tern is from one drive to another. What
    /// the archive knows about its own files goes along.
    pub fn live_in(&self, folder: &Path) -> Result<()> {
        const KEY: &str = "folder";
        let here = format!("{}{}", folder.display(), std::path::MAIN_SEPARATOR);
        let known = self.get(KEY);
        if known.as_ref() == Some(&here) {
            return Ok(());
        }
        // Up to 1.1 only the files themselves tell where they were.
        let file = || -> Option<String> {
            let sql = "SELECT avatar FROM contacts WHERE instr(avatar, '\\avatars\\') > 0 LIMIT 1";
            self.db.lock().query_row(sql, [], |r| r.get(0)).optional().ok().flatten()
        };
        let before = known.or_else(|| file().and_then(|f| f.rfind("\\avatars\\").map(|i| f[..=i].to_owned())));
        if let Some(before) = before.filter(|b| *b != here) {
            self.write(|tx| {
                let moved = |column: &str| format!("?2 || substr({column}, length(?1) + 1)");
                let ours = |column: &str| format!("{column} IS NOT NULL AND substr({column}, 1, length(?1)) = ?1");
                for sql in [
                    format!("UPDATE contacts SET avatar = {} WHERE {}", moved("avatar"), ours("avatar")),
                    format!("UPDATE OR REPLACE stickers SET path = {} WHERE {}", moved("path"), ours("path")),
                    format!("UPDATE messages SET detail = json_set(detail, '$.media.path', {}) WHERE {}", moved(FILE), ours(FILE)),
                ] {
                    tx.exec(&sql, params![before, here])?;
                }
                Ok(())
            })?;
        }
        self.set(KEY, &here)
    }

    // ---- insight --------------------------------------------------------------------------

    pub fn stats(&self, chat: &str) -> Result<ChatStats> {
        use chrono::{Datelike, Local, TimeZone, Timelike};
        let db = self.side();
        let mut s = ChatStats::default();
        // By JID, because two members may have the same name.
        let mut senders: HashMap<String, (String, u32)> = HashMap::new();
        let mut months: std::collections::BTreeMap<(i32, u32), u32> = Default::default();
        let mut emoji: HashMap<String, u32> = HashMap::new();
        let mut q = db.prepare(&format!(
            "SELECT m.ts, m.from_me, m.kind, m.text, m.detail, m.sender, {NAME_OF} {MESSAGE_FROM} \
             WHERE m.chat = ?1 AND m.kind NOT IN ('notice', 'call') ORDER BY m.ts"
        ))?;
        let mut rows = q.query([chat])?;
        while let Some(r) = rows.next()? {
            let ts: i64 = r.get(0)?;
            let mine: bool = r.get(1)?;
            let kind = Kind::parse(&r.get::<_, String>(2)?);
            let text: String = r.get(3)?;
            s.total += 1;
            s.mine += mine as u32;
            if s.first_ts == 0 {
                s.first_ts = ts;
            }
            s.media += (kind.is_visual() || kind == Kind::Document) as u32;
            if kind == Kind::Voice {
                let d: Detail = serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default();
                s.voice_seconds += d.media.map_or(0, |m| m.seconds as u64);
            }
            s.words += text.split_whitespace().count() as u64;
            use unicode_segmentation::UnicodeSegmentation;
            for g in text.graphemes(true).filter(|g| !g.is_ascii() && emojis::get(g).is_some()) {
                *emoji.entry(g.to_owned()).or_default() += 1;
            }
            if let Some(t) = Local.timestamp_opt(ts, 0).single() {
                s.by_hour[t.hour() as usize] += 1;
                s.by_weekday[t.weekday().num_days_from_monday() as usize] += 1;
                *months.entry((t.year(), t.month())).or_default() += 1;
            }
            let sender: String = if mine { String::new() } else { r.get(5)? };
            match senders.get_mut(&sender) {
                Some((_, n)) => *n += 1,
                None => {
                    let known = r.get::<_, Option<String>>(6)?.filter(|_| !mine);
                    let name = known.unwrap_or_else(|| if mine { "You".into() } else { phone_label(&sender) });
                    senders.insert(sender, (name, 1));
                }
            }
        }
        s.by_month = months
            .into_iter()
            .map(|((y, m), n)| {
                let names = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
                (format!("{} {:02}", names[m as usize - 1], y % 100), n)
            })
            .collect();
        s.top_senders = top(senders.into_values(), 6);
        s.top_emoji = top(emoji, 8);
        Ok(s)
    }

    /// Bytes and file count of downloaded media, per chat, largest first.
    pub fn storage(&self) -> Result<Vec<(String, u64, u32)>> {
        let db = self.side();
        let mut q = db.prepare(
            // Named, because SQLite would rather walk the whole archive in the order of its chats.
            "SELECT chat, SUM(json_extract(detail, '$.media.size')), COUNT(*) FROM messages INDEXED BY messages_file \
             WHERE json_extract(detail, '$.media.path') IS NOT NULL GROUP BY chat ORDER BY 2 DESC",
        )?;
        Ok(q.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0) as u64, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Hands the downloaded files of a chat, or of all, to `delete` and forgets those it says are
    /// gone. Files that still have to be sent and the ones in the sticker tray are left out.
    pub fn release_media(&self, chat: Option<&str>, delete: impl Fn(&str) -> bool) -> Result<()> {
        let paths: Vec<String> = {
            let db = self.side();
            let mut q = db.prepare(&format!(
                "SELECT DISTINCT {FILE} FROM messages WHERE {FILE} IS NOT NULL AND (?1 IS NULL OR chat = ?1) AND raw IS NOT NULL \
                 AND {FILE} NOT IN (SELECT path FROM stickers) \
                 AND {FILE} NOT IN (SELECT {FILE} FROM messages WHERE status < 2 AND from_me = 1 AND {FILE} IS NOT NULL)"
            ))?;
            q.query_map([chat], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
        };
        let gone: Vec<String> = paths.into_iter().filter(|p| delete(p)).collect();
        self.forget_files(&gone).map(|_| ())
    }

    /// Files that came from elsewhere and can be fetched again, that nothing written since `before` uses and nobody
    /// has starred or pinned; each with the size it came with. Those that were sent from here are left out, and those
    /// that somebody else has deleted: Tern may have the only copy.
    pub fn old_files(&self, before: i64) -> Result<Vec<(String, u64)>> {
        let db = self.side();
        let mut q = db.prepare(&format!(
            "SELECT {FILE}, MAX(json_extract(detail, '$.media.size')) FROM messages INDEXED BY messages_file WHERE {FILE} IS NOT NULL \
             GROUP BY {FILE} HAVING MAX(ts) < ?1 AND MAX(starred) = 0 AND MAX(pinned) = 0 AND MAX(deleted) = 0 AND MIN(raw IS NOT NULL) = 1 \
             AND MAX(from_me = 1 AND id LIKE '3EB0%') = 0 AND {FILE} NOT IN (SELECT path FROM stickers)"
        ))?;
        Ok(q.query_map([before], |r| Ok((r.get(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0) as u64)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// These files are gone: their messages offer them for download again. Returns the chats those are in.
    pub fn forget_files(&self, gone: &[String]) -> Result<Vec<String>> {
        self.write(|tx| {
            // Another chat may have the same file, forwarded.
            let forget = format!("UPDATE messages SET detail = json_remove(detail, '$.media.path') WHERE {FILE} IS NOT NULL AND {FILE} = ?1 RETURNING chat");
            let mut q = tx.0.prepare_cached(&forget)?;
            let mut chats: Vec<String> = vec![];
            for path in gone {
                chats.extend(q.query_map([path], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?);
            }
            chats.sort();
            chats.dedup();
            Ok(chats)
        })
    }

    /// Forgets the account: everything but the text snippets.
    pub fn wipe(&self) -> Result<()> {
        self.write(|tx| {
            // Emptying the search index as a whole is far quicker than message by message.
            tx.0.execute_batch("DROP TRIGGER messages_ad; INSERT INTO search(search) VALUES ('delete-all');")?;
            for t in [
                "messages", "chats", "channels", "reactions", "votes", "receipts", "edits", "late", "contacts", "aliases",
                "folders", "folder_chats", "scheduled", "reminders", "calls", "stickers", "kv",
            ] {
                tx.exec(&format!("DELETE FROM {t}"), [])?;
            }
            Ok(tx.0.execute_batch(SCHEMA)?)
        })?;
        // Deleted rows stay readable in the file until it is written anew. Only safe while it is
        // empty: this may renumber the rows that the search index points at.
        self.db.lock().execute_batch("VACUUM")?;
        self.checkpoint()
    }

    fn exec(&self, sql: &str, args: impl rusqlite::Params) -> Result<()> {
        self.db.lock().prepare_cached(sql)?.execute(args)?;
        Ok(())
    }
}

/// Writes inside one transaction.
pub struct Tx<'a>(&'a rusqlite::Transaction<'a>);

impl Tx<'_> {
    fn exec(&self, sql: &str, args: impl rusqlite::Params) -> Result<()> {
        self.0.prepare_cached(sql)?.execute(args)?;
        Ok(())
    }

    pub fn ensure_chat(&self, jid: &str, ts: i64) -> Result<()> {
        self.exec(
            "INSERT INTO chats(jid, last_ts) VALUES (?1, ?2) \
             ON CONFLICT(jid) DO UPDATE SET last_ts = MAX(last_ts, ?2), hidden = 0",
            params![jid, ts],
        )
    }

    /// Chat facts from a history sync; only fills in what the phone knows better.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_chat(&self, jid: &str, name: &str, ts: i64, unread: u32, pinned: i64, archived: bool, muted: i64, ephemeral: u32) -> Result<()> {
        self.exec(
            "INSERT INTO chats(jid, name, last_ts, unread, pinned, archived, muted_until, ephemeral) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(jid) DO UPDATE SET \
             name = CASE WHEN ?2 <> '' THEN ?2 ELSE name END, last_ts = MAX(last_ts, ?3), \
             unread = ?4, pinned = ?5, archived = ?6, muted_until = ?7, ephemeral = ?8",
            params![jid, name, ts, unread, pinned, archived, muted, ephemeral],
        )
    }

    /// The same for a chat that has been here for a while: what the person did since, such as
    /// reading or muting it, is newer than the history.
    pub fn revisit_chat(&self, jid: &str, name: &str, ts: i64) -> Result<()> {
        self.exec(
            "UPDATE chats SET last_ts = MAX(last_ts, ?3), name = CASE WHEN name = '' THEN ?2 ELSE name END WHERE jid = ?1",
            params![jid, name, ts],
        )
    }

    pub fn insert(&self, m: &NewMessage) -> Result<bool> {
        let n = self
            .0
            .prepare_cached(
                // Only a row that could not be read, and so has no `raw`, is ever filled in later.
                "INSERT INTO messages(chat, id, sender, from_me, ts, kind, text, status, starred, detail, thumb, raw) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12) ON CONFLICT(chat, id) DO UPDATE SET \
                 kind = excluded.kind, text = excluded.text, status = MAX(status, excluded.status), \
                 detail = excluded.detail, thumb = excluded.thumb, raw = excluded.raw \
                 WHERE kind = 'unsupported' AND raw IS NULL AND deleted = 0 AND excluded.raw IS NOT NULL",
            )?
            .execute(params![
                m.chat, m.id, m.sender, m.from_me, m.ts, m.kind.as_str(), m.text, m.status as i64, m.starred,
                serde_json::to_string(&m.detail)?, m.thumb, m.raw
            ])?;
        self.ensure_chat(&m.chat, m.ts)?;
        if n > 0 {
            self.catch_up(m)?;
        }
        Ok(n > 0)
    }

    /// Keeps up with whose turn it is. What I write answers whatever I was asked in a group, and what somebody else
    /// writes makes the reminders superfluous that were only meant for the case that nobody does. In a group it has to
    /// be about me, or about the message in question.
    fn take_turns(&self, m: &NewMessage, for_me: bool) -> Result<()> {
        if m.from_me {
            return self.exec("UPDATE chats SET asked = NULL WHERE jid = ?1 AND asked IS NOT NULL", [&m.chat]);
        }
        let group = ChatKind::of(&m.chat) == ChatKind::Group;
        if group && for_me {
            self.exec("UPDATE chats SET asked = ?2 WHERE jid = ?1", [&m.chat, &m.id])?;
        }
        let about = m.detail.quote.as_ref().map(|q| q.id.as_str());
        self.exec(
            "UPDATE reminders SET answered = ?2 WHERE chat = ?1 AND unless = 1 AND answered = 0 AND (?3 OR message = ?4)",
            params![m.chat, now(), !group || for_me, about],
        )
    }

    /// Applies what arrived before the message it is about. The writer may edit and delete; in a
    /// group admins delete too, which the server has checked.
    fn catch_up(&self, m: &NewMessage) -> Result<()> {
        let held: Vec<(String, i64, Option<String>, bool)> = self
            .0
            .prepare_cached("SELECT sender, ts, text, keep FROM late WHERE chat = ?1 AND id = ?2 ORDER BY ts")?
            .query_map([&m.chat, &m.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if held.is_empty() {
            return Ok(());
        }
        for (sender, ts, text, keep) in held {
            match text {
                Some(text) if sender == m.sender => self.edit(&m.chat, &m.id, &text, ts)?,
                None if sender == m.sender || ChatKind::of(&m.chat) == ChatKind::Group => _ = self.revoke(&m.chat, &m.id, keep)?,
                _ => {}
            }
        }
        self.exec("DELETE FROM late WHERE chat = ?1 AND id = ?2", [&m.chat, &m.id])
    }

    pub fn edit(&self, chat: &str, id: &str, text: &str, ts: i64) -> Result<()> {
        self.exec(
            "INSERT OR IGNORE INTO edits(chat, id, ts, text) SELECT chat, id, ?3, text FROM messages \
             WHERE chat = ?1 AND id = ?2 AND text <> ?4 AND deleted = 0",
            params![chat, id, ts, text],
        )?;
        self.exec("UPDATE messages SET text = ?3, edited = 1 WHERE chat = ?1 AND id = ?2 AND deleted = 0", params![chat, id, text])
    }

    pub fn revoke(&self, chat: &str, id: &str, keep: bool) -> Result<Vec<String>> {
        if keep {
            self.exec("UPDATE messages SET deleted = 1 WHERE chat = ?1 AND id = ?2", params![chat, id])?;
            return Ok(vec![]);
        }
        let file: Option<Option<String>> = self
            .0
            .prepare_cached("SELECT json_extract(detail, '$.media.path') FROM messages WHERE chat = ?1 AND id = ?2")?
            .query_row([chat, id], |r| r.get(0))
            .optional()?;
        // What it said before it was edited goes too.
        self.exec("DELETE FROM edits WHERE chat = ?1 AND id = ?2", params![chat, id])?;
        self.exec(
            "UPDATE messages SET deleted = 1, text = '', detail = '{}', thumb = NULL, raw = NULL WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )?;
        Ok(file.flatten().into_iter().collect())
    }

    /// Deletes the messages that match, with everything that hangs on them. Returns their chats
    /// and files.
    fn remove(&self, which: &str, args: impl rusqlite::Params) -> Result<(Vec<String>, Vec<String>)> {
        let gone: Vec<(String, String, Option<String>)> = self
            .0
            .prepare_cached(&format!("DELETE FROM messages WHERE {which} RETURNING chat, id, json_extract(detail, '$.media.path')"))?
            .query_map(args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let (mut chats, mut files) = (vec![], vec![]);
        for (chat, id, file) in gone {
            for table in ["reactions", "votes", "receipts", "edits"] {
                self.exec(&format!("DELETE FROM {table} WHERE chat = ?1 AND id = ?2"), [&chat, &id])?;
            }
            chats.push(chat);
            files.extend(file);
        }
        Ok((chats, files))
    }

    /// The same for all messages of a chat, or all without a star.
    fn empty(&self, chat: &str, keep_starred: bool) -> Result<Vec<String>> {
        let files: Vec<Option<String>> = self
            .0
            .prepare_cached("DELETE FROM messages WHERE chat = ?1 AND (starred = 0 OR ?2 = 0) RETURNING json_extract(detail, '$.media.path')")?
            .query_map(params![chat, keep_starred], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for table in ["reactions", "votes", "receipts", "edits"] {
            self.exec(
                &format!("DELETE FROM {table} WHERE chat = ?1 AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.chat = ?1 AND m.id = {table}.id)"),
                [chat],
            )?;
        }
        Ok(files.into_iter().flatten().collect())
    }

    pub fn react(&self, chat: &str, id: &str, sender: &str, emoji: &str, ts: i64) -> Result<()> {
        if emoji.is_empty() {
            self.exec("DELETE FROM reactions WHERE chat = ?1 AND id = ?2 AND sender = ?3", params![chat, id, sender])
        } else {
            self.exec(
                "INSERT OR REPLACE INTO reactions(chat, id, sender, emoji, ts) VALUES (?1,?2,?3,?4,?5)",
                params![chat, id, sender, emoji, ts],
            )
        }
    }

    pub fn vote(&self, chat: &str, id: &str, voter: &str, options: &[String], ts: i64) -> Result<()> {
        self.exec(
            "INSERT OR REPLACE INTO votes(chat, id, voter, options, ts) VALUES (?1,?2,?3,?4,?5)",
            params![chat, id, voter, serde_json::to_string(options)?, ts],
        )
    }

    /// Changes the facts beside a message; true when they are different now.
    fn change_detail(&self, chat: &str, id: &str, change: impl FnOnce(&mut Detail)) -> Result<bool> {
        let json: Option<String> =
            self.0.prepare_cached("SELECT detail FROM messages WHERE chat = ?1 AND id = ?2")?.query_row([chat, id], |r| r.get(0)).optional()?;
        let Some(json) = json else { return Ok(false) };
        let before: Detail = serde_json::from_str(&json).unwrap_or_default();
        let mut after = before.clone();
        change(&mut after);
        if after != before {
            self.exec("UPDATE messages SET detail = ?3 WHERE chat = ?1 AND id = ?2", params![chat, id, serde_json::to_string(&after)?])?;
        }
        Ok(after != before)
    }

    /// Takes over what a post that is here already says by now, and what was counted on it.
    fn revise_post(&self, channel: &str, id: &str, m: &NewMessage) -> Result<bool> {
        let (text, deleted): (String, bool) = self
            .0
            .prepare_cached("SELECT text, deleted FROM messages WHERE chat = ?1 AND id = ?2")?
            .query_row([channel, id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if deleted {
            return Ok(false);
        }
        let rewritten = text != m.text;
        if rewritten {
            self.edit(channel, id, &m.text, now())?;
            self.exec("UPDATE messages SET raw = COALESCE(?3, raw) WHERE chat = ?1 AND id = ?2", params![channel, id, m.raw])?;
        }
        let counted = self.change_detail(channel, id, |d| {
            if rewritten {
                (d.link, d.mentions) = (m.detail.link.clone(), m.detail.mentions.clone());
            }
            if let Some(new) = &m.detail.post {
                let old = d.post.take().unwrap_or_default();
                let number = if new.number > 0 { new.number } else { old.number };
                d.post = Some(Post { number, views: new.views.or(old.views), forwards: new.forwards.or(old.forwards), ..new.clone() });
            }
        })?;
        Ok(rewritten || counted)
    }

    pub fn push_name(&self, jid: &str, name: &str) -> Result<()> {
        if name.is_empty() || name == "-" {
            return Ok(());
        }
        self.exec(
            "INSERT INTO contacts(jid, push_name) VALUES (?1, ?2) ON CONFLICT(jid) DO UPDATE SET push_name = ?2",
            params![jid, name],
        )
    }

    pub fn learn_alias(&self, lid: &str, pn: &str) -> Result<bool> {
        let known: Option<String> =
            self.0.prepare_cached("SELECT pn FROM aliases WHERE lid = ?1")?.query_row([lid], |r| r.get(0)).optional()?;
        if known.as_deref() == Some(pn) {
            return Ok(false);
        }
        self.exec("INSERT OR REPLACE INTO aliases(lid, pn) VALUES (?1, ?2)", params![lid, pn])?;
        let had: bool = self.0.query_row("SELECT EXISTS(SELECT 1 FROM chats WHERE jid = ?1)", [lid], |r| r.get(0))?;
        if had {
            self.exec(
                "INSERT INTO chats(jid, name, last_ts, unread, marked_unread, mentions, pinned, archived, muted_until, \
                   locked, favorite, draft, draft_quote, note, ephemeral, appearance, alert, settled) \
                 SELECT ?2, name, last_ts, unread, marked_unread, mentions, pinned, archived, muted_until, \
                   locked, favorite, draft, draft_quote, note, ephemeral, appearance, alert, settled FROM chats WHERE jid = ?1 \
                 ON CONFLICT(jid) DO UPDATE SET last_ts = MAX(last_ts, excluded.last_ts), unread = unread + excluded.unread, \
                   marked_unread = MAX(marked_unread, excluded.marked_unread), mentions = mentions + excluded.mentions, \
                   locked = MAX(locked, excluded.locked), favorite = MAX(favorite, excluded.favorite), settled = MAX(settled, excluded.settled), \
                   draft = CASE WHEN draft = '' THEN excluded.draft ELSE draft END, \
                   draft_quote = CASE WHEN draft = '' THEN excluded.draft_quote ELSE draft_quote END, \
                   note = CASE WHEN note = '' THEN excluded.note ELSE note END, \
                   appearance = COALESCE(appearance, excluded.appearance), \
                   alert = CASE WHEN alert = 'Default' THEN excluded.alert ELSE alert END",
                params![lid, pn],
            )?;
            for t in ["messages", "reactions", "votes", "receipts", "edits", "late", "folder_chats"] {
                self.exec(&format!("UPDATE OR IGNORE {t} SET chat = ?2 WHERE chat = ?1"), params![lid, pn])?;
                self.exec(&format!("DELETE FROM {t} WHERE chat = ?1"), [lid])?;
            }
            for t in ["scheduled", "reminders"] {
                self.exec(&format!("UPDATE {t} SET chat = ?2 WHERE chat = ?1"), params![lid, pn])?;
            }
            self.exec("DELETE FROM chats WHERE jid = ?1", [lid])?;
        }
        self.exec("UPDATE calls SET chat = ?2 WHERE chat = ?1", params![lid, pn])?;
        // A big group teaches hundreds of these at once. The second condition is the one of the
        // indexes that hold only the hidden ids, so none of them reads the whole archive.
        for (table, person) in
            [("messages", "sender"), ("reactions", "sender"), ("votes", "voter"), ("receipts", "who"), ("late", "sender")]
        {
            self.exec(
                &format!("UPDATE OR REPLACE {table} SET {person} = ?2 WHERE {person} = ?1 AND {person} LIKE '%@lid'"),
                params![lid, pn],
            )?;
        }
        self.exec(
            "INSERT INTO contacts(jid, saved_name, push_name, about, avatar, avatar_id, avatar_at) \
             SELECT ?2, saved_name, push_name, about, avatar, avatar_id, avatar_at FROM contacts WHERE jid = ?1 \
             ON CONFLICT(jid) DO UPDATE SET \
               saved_name = CASE WHEN saved_name = '' THEN excluded.saved_name ELSE saved_name END, \
               push_name = CASE WHEN push_name = '' THEN excluded.push_name ELSE push_name END, \
               avatar_id = CASE WHEN avatar IS NULL THEN excluded.avatar_id ELSE avatar_id END, \
               avatar_at = CASE WHEN avatar IS NULL THEN excluded.avatar_at ELSE avatar_at END, \
               avatar = COALESCE(avatar, excluded.avatar)",
            params![lid, pn],
        )?;
        Ok(true)
    }
}

fn read_message(r: &Row) -> rusqlite::Result<Message> {
    let sender: String = r.get(2)?;
    let from_me: bool = r.get(3)?;
    let mut detail: Detail = serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default();
    if let Some(q) = &mut detail.quote
        && q.from_me
    {
        q.sender_name = "You".into();
    }
    Ok(Message {
        id: r.get(0)?,
        chat: r.get(1)?,
        sender_name: if from_me {
            "You".into()
        } else {
            r.get::<_, Option<String>>(14)?.unwrap_or_else(|| phone_label(&sender))
        },
        sender,
        from_me,
        ts: r.get(4)?,
        kind: Kind::parse(&r.get::<_, String>(5)?),
        text: r.get(6)?,
        status: Delivery::from_i64(r.get(7)?),
        starred: r.get(8)?,
        pinned: r.get(9)?,
        deleted: r.get(10)?,
        edited: r.get(11)?,
        detail,
        reactions: vec![],
        votes: vec![],
        has_thumb: r.get(13)?,
    })
}

/// Replaces `@15551234` with `@Name` for display.
pub fn name_mentions(text: &str, mentions: &[(String, String)]) -> String {
    let mut out = text.to_owned();
    for (user, name) in mentions {
        if !name.is_empty() {
            out = out.replace(&format!("@{user}"), &format!("@{name}"));
        }
    }
    out
}

/// Every word becomes a quoted prefix term, so user input can never be FTS syntax. A single letter
/// stands for itself: looking up all words that begin with it takes seconds.
fn fts_query(input: &str) -> String {
    input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| if w.len() == 1 { format!("\"{w}\"") } else { format!("\"{w}\"*") })
        .collect::<Vec<_>>()
        .join(" ")
}

fn top(counted: impl IntoIterator<Item = (String, u32)>, n: usize) -> Vec<(String, u32)> {
    let mut v: Vec<_> = counted.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open(Path::new(":memory:")).unwrap()
    }
    fn msg(chat: &str, id: &str, ts: i64, text: &str) -> NewMessage {
        NewMessage { id: id.into(), chat: chat.into(), sender: chat.into(), ts, text: text.into(), ..Default::default() }
    }
    const A: &str = "111@s.whatsapp.net";

    #[test]
    fn pages_are_ordered_and_contiguous() {
        let s = store();
        for i in 0..10 {
            // Pairs share a second, which is where naive paging loses rows.
            s.insert(&msg(A, &format!("m{i}"), 100 + i / 2, "x"), true, false).unwrap();
        }
        let last = s.page_before(A, None, 3).unwrap();
        assert_eq!(last.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m7", "m8", "m9"]);
        let prev = s.page_before(A, Some((last[0].ts, &last[0].id)), 3).unwrap();
        assert_eq!(prev.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m4", "m5", "m6"]);
        let ids = |list: Vec<Message>| list.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(s.page_after(A, Some((102, "m4")), 3).unwrap()), ["m5", "m6", "m7"]);
        assert_eq!(ids(s.page_after(A, Some((104, "m8")), 3).unwrap()), ["m9"]);
        assert_eq!(ids(s.page_after(A, None, 2).unwrap()), ["m0", "m1"]);
        assert_eq!(ids(s.page_between(A, 101, 102).unwrap()), ["m2", "m3", "m4", "m5"]);
        assert_eq!(s.page_from(A, 103).unwrap().len(), 4);
        assert_eq!(s.next_message(A, "m4").unwrap().unwrap().id, "m5");
        assert_eq!(s.next_message(A, "m5").unwrap().unwrap().id, "m6");
        assert!(s.next_message(A, "m9").unwrap().is_none());
    }

    #[test]
    fn duplicates_do_not_count_twice() {
        let s = store();
        assert!(s.insert(&msg(A, "1", 1, "hi"), true, false).unwrap());
        assert!(!s.insert(&msg(A, "1", 1, "hi"), true, false).unwrap());
        assert_eq!(s.chat("", A).unwrap().unwrap().unread, 1);
        assert_eq!(s.mark_read(A).unwrap().len(), 1);
        assert_eq!(s.chat("", A).unwrap().unwrap().unread, 0);
    }

    #[test]
    fn reading_elsewhere_counts_as_far_as_it_went() {
        let s = store();
        for i in 1..=5 {
            s.insert(&msg(A, &i.to_string(), i, "x"), true, i == 2).unwrap();
        }
        let counts = || s.chat("", A).unwrap().map(|c| (c.unread, c.mentions)).unwrap();
        s.read_up_to(A, 3).unwrap();
        assert_eq!(counts(), (2, 1));
        // The receipt of a message that is not here says nothing.
        s.read_up_to(A, 0).unwrap();
        assert_eq!(counts(), (2, 1));
        s.read_up_to(A, 5).unwrap();
        assert_eq!(counts(), (0, 0));
    }

    #[test]
    fn receipts_never_go_backwards() {
        let s = store();
        let mut m = msg(A, "1", 1, "hi");
        m.from_me = true;
        s.insert(&m, false, false).unwrap();
        assert!(s.set_status(A, "1", Delivery::Read).unwrap());
        assert!(!s.set_status(A, "1", Delivery::Delivered).unwrap());
        assert_eq!(s.message(A, "1").unwrap().unwrap().status, Delivery::Read);
        assert!(!s.set_status(A, "1", Delivery::Failed).unwrap(), "what was read has not failed");
    }

    #[test]
    fn sent_messages_take_the_time_of_the_server() {
        let s = store();
        s.insert(&msg(A, "theirs", 1000, "question"), false, false).unwrap();
        // This computer's clock is an hour ahead.
        s.insert(&NewMessage { from_me: true, ..msg(A, "mine", 4600, "answer") }, false, false).unwrap();
        assert!(!s.stamp(A, "mine", 4601).unwrap());
        assert!(s.stamp(A, "mine", 1010).unwrap());
        s.insert(&msg(A, "next", 1020, "thanks"), false, false).unwrap();
        assert_eq!(s.page_before(A, None, 9).unwrap().iter().map(|m| m.id.clone()).collect::<Vec<_>>(), ["theirs", "mine", "next"]);
        assert_eq!(s.chat("", A).unwrap().unwrap().last_ts, 1020);
    }

    #[test]
    fn search_survives_syntax_and_edits() {
        let s = store();
        s.insert(&msg(A, "1", 1, "Café on Friday?"), false, false).unwrap();
        let f = SearchFilter::default();
        assert_eq!(s.search("cafe fri", &f, 10).unwrap().len(), 1);
        s.insert(&msg(A, "2", 2, "see you 🎉"), false, false).unwrap();
        assert_eq!(s.search(" 🎉 ", &f, 10).unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["2"]);
        assert!(s.search("🐟", &f, 10).unwrap().is_empty());
        assert!(s.search("\" OR (", &SearchFilter { chat: Some("none".into()), ..Default::default() }, 10).unwrap().is_empty());
        s.edit(A, "1", "Tea on Friday", 2).unwrap();
        assert!(s.search("cafe", &f, 10).unwrap().is_empty());
        assert_eq!(s.edits(A, "1").unwrap(), vec![(2, "Café on Friday?".into())]);
    }

    #[test]
    fn a_learned_number_merges_both_threads() {
        let s = store();
        let lid = "999@lid";
        s.insert(&msg(lid, "1", 5, "from lid"), true, false).unwrap();
        s.insert(&msg(A, "2", 6, "from pn"), true, false).unwrap();
        assert!(s.learn_alias(lid, A).unwrap());
        assert_eq!(s.canonical("999:3@lid"), A);
        assert_eq!(s.page_before(A, None, 10).unwrap().len(), 2);
        assert!(s.chat("", lid).unwrap().is_none());
        assert_eq!(s.chat("", A).unwrap().unwrap().unread, 2);
    }

    #[test]
    fn files_are_found_after_the_folder_was_moved() {
        for known in [true, false] {
            let s = store();
            let (old, new) = (Path::new("E:\\Tern\\data\\main"), Path::new("F:\\Stick\\Tern\\data\\main"));
            if known {
                s.live_in(old).unwrap();
            }
            s.set_avatar(A, Some("E:\\Tern\\data\\main\\avatars\\1-2-s.jpg"), Some("2")).unwrap();
            s.use_sticker("E:\\Tern\\data\\main\\media\\cat.webp").unwrap();
            // The second was sent from where it was, which is nobody's business here.
            for (id, path) in [("1", "E:\\Tern\\data\\main\\media\\1.jpg"), ("2", "E:\\Tern\\holiday.mp4")] {
                let media = Media { path: Some(path.into()), ..Default::default() };
                let mut m = msg(A, id, 5, "");
                m.detail.media = Some(media);
                s.insert(&m, false, false).unwrap();
            }
            s.live_in(new).unwrap();
            let path = |id: &str| s.message(A, id).unwrap().unwrap().detail.media.unwrap().path.unwrap();
            assert_eq!(s.face(A).unwrap().path.unwrap(), "F:\\Stick\\Tern\\data\\main\\avatars\\1-2-s.jpg");
            // Not by way of `stickers`, which leaves out what is not there.
            let sticker: String = s.db.lock().query_row("SELECT path FROM stickers", [], |r| r.get(0)).unwrap();
            assert_eq!(sticker, "F:\\Stick\\Tern\\data\\main\\media\\cat.webp");
            assert_eq!((path("1").as_str(), path("2").as_str()), ("F:\\Stick\\Tern\\data\\main\\media\\1.jpg", "E:\\Tern\\holiday.mp4"));
            // And where nothing has moved, nothing changes.
            s.live_in(new).unwrap();
            assert_eq!(path("1"), "F:\\Stick\\Tern\\data\\main\\media\\1.jpg");
        }
    }

    #[test]
    fn a_learned_number_keeps_the_picture() {
        let s = store();
        let lid = "999@lid";
        s.insert(&msg(lid, "1", 5, "from lid"), true, false).unwrap();
        s.set_avatar(lid, Some("maya.jpg"), Some("7")).unwrap();
        // The number is known already, from the address book, but nobody has seen its picture yet.
        s.set_saved_name(A, "Maya").unwrap();
        s.learn_alias(lid, A).unwrap();
        let face = s.face(A).unwrap();
        assert_eq!((face.path.as_deref(), face.id.as_deref(), face.asked > 0), (Some("maya.jpg"), Some("7"), true));
        assert_eq!(s.chat("", A).unwrap().unwrap().avatar.as_deref(), Some("maya.jpg"));

        // One that is known under the number is newer than what the hidden id had.
        let other = "998@lid";
        s.set_avatar(other, Some("old.jpg"), Some("1")).unwrap();
        s.learn_alias(other, A).unwrap();
        assert_eq!(s.face(A).unwrap().path.as_deref(), Some("maya.jpg"));
        s.forget_face(A).unwrap();
        let face = s.face(A).unwrap();
        assert_eq!((face.path.as_deref(), face.id, face.asked), (Some("maya.jpg"), None, 0), "it is still shown, and asked for again");
    }

    #[test]
    fn a_learned_number_keeps_what_was_set_on_the_chat() {
        for known in [false, true] {
            let s = store();
            let lid = "999@lid";
            s.insert(&msg(lid, "1", 5, "from lid"), true, false).unwrap();
            if known {
                s.insert(&msg(A, "2", 6, "from pn"), true, false).unwrap();
            }
            s.set_flag(lid, Flag::Locked, true).unwrap();
            s.set_draft(lid, "half a sentence", Some("1")).unwrap();
            s.set_alert(lid, AlertRule::Never).unwrap();
            let folder = s.add_folder("Work").unwrap();
            s.set_in_folder(folder, lid, true).unwrap();
            s.schedule(lid, "later", &[], None, 10).unwrap();
            s.learn_alias(lid, A).unwrap();
            let chat = s.chat("", A).unwrap().unwrap();
            assert!(chat.locked, "a locked chat must not come into the open");
            assert_eq!((chat.draft.as_str(), chat.draft_quote.as_deref()), ("half a sentence", Some("1")));
            assert_eq!((chat.alert, chat.folders), (AlertRule::Never, vec![folder]));
            assert_eq!(s.scheduled().unwrap()[0].chat, A);
        }
    }

    #[test]
    fn rare_rows_are_found_by_index() {
        let s = store();
        let plan = |sql: &str| -> String {
            let db = s.db.lock();
            let mut q = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let rows = q.query_map([], |r| r.get::<_, String>(3)).unwrap();
            rows.collect::<rusqlite::Result<Vec<_>>>().unwrap().join("; ")
        };
        for (sql, index) in [
            ("UPDATE messages SET sender = 'b' WHERE sender = 'a' AND sender LIKE '%@lid'", "messages_hidden"),
            ("UPDATE receipts SET who = 'b' WHERE who = 'a' AND who LIKE '%@lid'", "receipts_hidden"),
            (
                "SELECT m.text FROM messages m LEFT JOIN contacts c ON c.jid = m.sender WHERE m.deleted = 0 \
                 AND +m.rowid IN (SELECT rowid FROM search WHERE search MATCH 'a') AND m.chat <> 'x' ORDER BY m.ts DESC LIMIT 60",
                "messages_time",
            ),
            (
                "DELETE FROM messages WHERE json_extract(detail, '$.ephemeral') IS NOT NULL \
                 AND ts + json_extract(detail, '$.ephemeral') < 5 AND starred = 0",
                "messages_expiring",
            ),
            (
                "SELECT chat FROM messages INDEXED BY messages_file WHERE json_extract(detail, '$.media.path') IS NOT NULL GROUP BY chat",
                "messages_file",
            ),
            (
                "SELECT 1 FROM messages WHERE json_extract(detail, '$.media.path') IS NOT NULL AND json_extract(detail, '$.media.path') = 'x'",
                "messages_file",
            ),
            (
                "SELECT rowid FROM messages WHERE chat = 'a' AND kind <> 'notice' AND deleted = 0 ORDER BY ts DESC, rowid DESC LIMIT 1",
                "messages_page",
            ),
            ("SELECT EXISTS(SELECT 1 FROM messages WHERE chat = 'a' AND ts >= 1 AND ts < 2)", "messages_page"),
        ] {
            assert!(plan(sql).contains(index), "{sql}: {}", plan(sql));
        }
    }

    #[test]
    fn deleted_messages_keep_or_lose_their_text() {
        let s = store();
        s.insert(&msg(A, "1", 1, "secret"), false, false).unwrap();
        s.insert(&msg(A, "2", 1, "secret"), false, false).unwrap();
        s.revoke(A, "1", true).unwrap();
        s.revoke(A, "2", false).unwrap();
        assert_eq!(s.message(A, "1").unwrap().unwrap().text, "secret");
        assert_eq!(s.message(A, "2").unwrap().unwrap().text, "");
    }

    #[test]
    fn deleting_names_the_files_and_leaves_no_trace() {
        let s = store();
        let file = |id: &str| -> NewMessage {
            let media = Media { path: Some(format!("C:/m/{id}.jpg")), ..Default::default() };
            NewMessage { detail: Detail { media: Some(media), ..Default::default() }, raw: Some(vec![1]), ..msg(A, id, 1, id) }
        };
        for id in ["1", "2", "3", "4"] {
            s.insert(&file(id), false, false).unwrap();
            s.react(A, id, A, "x", 1).unwrap();
            s.edit(A, id, "edited", 2).unwrap();
        }
        assert!(s.needs_file("C:/m/1.jpg").unwrap());
        assert_eq!(s.delete_message(A, "1").unwrap(), ["C:/m/1.jpg"]);
        assert!(!s.needs_file("C:/m/1.jpg").unwrap());
        assert_eq!(s.revoke(A, "2", false).unwrap(), ["C:/m/2.jpg"]);
        s.set_starred(A, "3", true).unwrap();
        assert_eq!(s.clear_chat(A, true).unwrap(), ["C:/m/4.jpg"]);
        assert_eq!(s.message(A, "3").unwrap().unwrap().reactions.len(), 1);
        assert!(s.edits(A, "1").unwrap().is_empty() && s.edits(A, "4").unwrap().is_empty() && s.edits(A, "3").unwrap().len() == 1);
        // A file that still has to go out is not free yet.
        s.insert(&NewMessage { from_me: true, status: Delivery::Pending, ..file("5") }, false, false).unwrap();
        s.insert(&file("6"), false, false).unwrap();
        s.insert(&file("7"), false, false).unwrap();
        s.use_sticker("C:/m/7.jpg").unwrap();
        let offered = std::cell::RefCell::new(vec![]);
        // The first one is open in some program and stays.
        s.release_media(None, |p| {
            offered.borrow_mut().push(p.to_owned());
            p != "C:/m/3.jpg"
        })
        .unwrap();
        offered.borrow_mut().sort();
        assert_eq!(*offered.borrow(), ["C:/m/3.jpg", "C:/m/6.jpg"]);
        let has = |id: &str| s.message(A, id).unwrap().unwrap().detail.media.unwrap().path.is_some();
        assert_eq!(["3", "5", "6", "7"].map(has), [true, true, false, true]);
    }

    #[test]
    fn exports_read_everything_and_statistics_count_right() {
        let s = store();
        s.batch(|tx| {
            for i in 0..4500 {
                // Several in a second, also where two pages meet.
                tx.insert(&msg(A, &format!("m{i}"), 100 + i / 7, "x"))?;
            }
            Ok(())
        })
        .unwrap();
        let all = s.all_from(A, 100).unwrap();
        assert_eq!(all.len(), 4500);
        assert!(all.iter().enumerate().all(|(i, m)| m.id == format!("m{i}")));
        assert_eq!(s.all_from(A, 700).unwrap().len(), 4500 - 600 * 7);

        let group = "1@g.us";
        let from = |id: &str, sender: &str, kind| NewMessage { sender: sender.into(), kind, ..msg(group, id, 5, "") };
        for (id, sender, kind) in [
            ("1", "111@lid", Kind::Image), ("2", "222@lid", Kind::Document), ("3", "222@lid", Kind::Voice), ("4", "222@lid", Kind::Sticker),
            ("5", "111@lid", Kind::Call), ("6", "111@lid", Kind::Notice),
        ] {
            s.insert(&from(id, sender, kind), false, false).unwrap();
        }
        for jid in ["111@lid", "222@lid"] {
            s.set_push_name(jid, "Alex").unwrap();
        }
        let stats = s.stats(group).unwrap();
        assert_eq!((stats.total, stats.media), (4, 2));
        assert_eq!(stats.top_senders, [("Alex".to_owned(), 3), ("Alex".to_owned(), 1)]);
    }

    #[test]
    fn expired_messages_and_old_statuses_go() {
        let s = store();
        let timed = |id: &str, ts, seconds| NewMessage { detail: Detail { ephemeral: seconds, ..Default::default() }, ..msg(A, id, ts, id) };
        s.insert(&timed("old", now() - 100, 60), false, false).unwrap();
        s.insert(&timed("fresh", now() - 100, 600), false, false).unwrap();
        s.insert(&msg(A, "plain", 5, "stays"), false, false).unwrap();
        s.insert(&msg(STATUS_CHAT, "yesterday", now() - 90_000, "x"), false, false).unwrap();
        s.insert(&msg(STATUS_CHAT, "today", now() - 80_000, "x"), false, false).unwrap();
        assert_eq!(s.purge_expired().unwrap().0, [A, STATUS_CHAT]);
        assert_eq!(s.page_before(A, None, 9).unwrap().iter().map(|m| m.id.clone()).collect::<Vec<_>>(), ["plain", "fresh"]);
        assert!(s.message(STATUS_CHAT, "yesterday").unwrap().is_none() && s.message(STATUS_CHAT, "today").unwrap().is_some());
    }

    #[test]
    fn nothing_brings_the_text_of_a_deleted_message_back() {
        let s = store();
        s.insert(&msg(A, "1", 1, "secret"), false, false).unwrap();
        s.edit(A, "1", "secrets", 2).unwrap();
        s.revoke(A, "1", false).unwrap();
        s.edit(A, "1", "secret again", 3).unwrap();
        assert_eq!(s.message(A, "1").unwrap().unwrap().text, "");
        assert!(s.edits(A, "1").unwrap().is_empty());
    }

    #[test]
    fn a_stand_in_takes_its_unread_mark_along() {
        let s = store();
        let stand_in = |id: &str, ts| NewMessage { kind: Kind::Unsupported, ..msg(A, id, ts, "wait") };
        let unread = || s.chat("", A).unwrap().unwrap().unread;
        s.insert(&stand_in("1", 1), true, false).unwrap();
        s.insert(&msg(A, "2", 2, "hi"), true, false).unwrap();
        s.drop_waiting(A, "1").unwrap();
        assert_eq!(unread(), 1);
        // One that has been read counts for nothing any more.
        s.mark_read(A).unwrap();
        s.insert(&stand_in("3", 3), true, false).unwrap();
        s.mark_read(A).unwrap();
        s.insert(&msg(A, "4", 4, "new"), true, false).unwrap();
        s.drop_waiting(A, "3").unwrap();
        assert_eq!(unread(), 1);
    }

    /// How long the screens' queries take on a large archive. Run it with
    /// `cargo tst big_archive -- --ignored --nocapture`.
    #[test]
    #[ignore = "writes half a million messages"]
    fn big_archive_timings() {
        let dir = std::env::temp_dir().join(format!("tern-big-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let time = |what: &str, work: &mut dyn FnMut() -> usize| {
            let start = std::time::Instant::now();
            let found = work();
            println!("{what}: {:.1} ms ({found})", start.elapsed().as_secs_f64() * 1e3);
        };
        let s = Store::open(&dir.join("archive.db")).unwrap();
        let mut seed = 1u64;
        let mut dice = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let chat_of = |c: u64| if c < 150 { format!("{}@s.whatsapp.net", 15_550_000_000 + c) } else { format!("{}@g.us", 120_363_000_000 + c) };
        let common = ["friday", "the", "and", "tomorrow", "meeting", "lunch", "a", "photo", "from", "yes"];
        time("write 500 000 messages in 200 chats", &mut || {
            for block in 0..1000u64 {
                s.batch(|tx| {
                    for i in 0..500 {
                        let n = block * 500 + i;
                        // One chat holds a fifth of everything, as a busy group does.
                        let chat = chat_of(if n % 5 == 0 { 199 } else { dice(200) });
                        let text: Vec<String> =
                            (0..8).map(|w| if w % 3 == 0 { common[dice(10) as usize].to_owned() } else { format!("word{}", dice(20_000)) }).collect();
                        let sender = if chat.ends_with("@g.us") { format!("{}@lid", 900_000_000 + dice(3000)) } else { chat.clone() };
                        let media = n % 10 == 0;
                        tx.insert(&NewMessage {
                            id: format!("3EB0{n:016X}"),
                            sender,
                            from_me: n % 3 == 0,
                            ts: 1_700_000_000 + n as i64 * 60,
                            kind: if media { Kind::Image } else { Kind::Text },
                            text: text.join(" "),
                            detail: Detail {
                                media: media.then(|| Media { size: 100_000, path: Some(format!("C:/media/{n}.jpg")), ..Default::default() }),
                                ephemeral: if n % 50 == 0 { 4_000_000_000 } else { 0 },
                                ..Default::default()
                            },
                            thumb: media.then(|| vec![7; 1000]),
                            raw: Some(vec![9; 150]),
                            chat,
                            ..Default::default()
                        })?;
                    }
                    Ok(())
                })
                .unwrap();
            }
            500_000
        });
        let busy = chat_of(199);
        for round in ["first", "again"] {
            println!("-- {round}");
            time("list chats", &mut || s.chats("").unwrap().len());
            time("open a chat (80 messages)", &mut || s.page_before(&busy, None, 80).unwrap().len());
            time("jump to an old message", &mut || s.page_after(&busy, Some((1_700_000_000, "")), 80).unwrap().len());
            time("read a whole chat", &mut || s.page_from(&busy, 0).unwrap().len());
            let everywhere = SearchFilter::default();
            let here = SearchFilter { chat: Some(busy.clone()), ..Default::default() };
            time("search a rare word", &mut || s.search("word1234", &everywhere, 60).unwrap().len());
            time("search a common word", &mut || s.search("friday", &everywhere, 60).unwrap().len());
            time("search one letter", &mut || s.search("w", &everywhere, 60).unwrap().len());
            time("search a common word in one chat", &mut || s.search("friday", &here, 500).unwrap().len());
            time("gallery", &mut || s.gallery(&busy, &[Kind::Image, Kind::Video, Kind::Gif], 1000).unwrap().len());
            time("links", &mut || s.links(&busy, 3000).unwrap().len());
            time("starred", &mut || s.starred().unwrap().len());
            time("who waits for me", &mut || s.waiting("", 0).unwrap().len());
            let days: Vec<_> = (0..31).map(|d| (1_720_000_000 + d * 86_400, 1_720_086_400 + d * 86_400)).collect();
            time("the days of a month", &mut || s.filled(&busy, &days).unwrap().len());
        }
        time("old files", &mut || s.old_files(i64::MAX).unwrap().len());
        time("statistics of the busiest chat", &mut || s.stats(&busy).unwrap().total as usize);
        time("storage by chat", &mut || s.storage().unwrap().len());
        let learn = |s: &Store, from: u64, many: u64| {
            time(&format!("learn {many} phone numbers"), &mut || {
                (from..from + many)
                    .filter(|n| s.learn_alias(&format!("{}@lid", 900_000_000 + n), &format!("{}@s.whatsapp.net", 316_000_000 + n)).unwrap())
                    .count()
            });
            time("look for expired messages", &mut || {
                s.purge_expired().unwrap();
                0
            });
        };
        learn(&s, 0, 100);
        println!("-- without the indexes on hidden and expiring rows");
        for index in ["messages_hidden", "messages_expiring"] {
            s.exec(&format!("DROP INDEX {index}"), []).unwrap();
        }
        learn(&s, 100, 10);
        drop(s);
        println!("archive: {} MB", std::fs::metadata(dir.join("archive.db")).unwrap().len() / 1_000_000);
        time("open the archive", &mut || Store::open(&dir.join("archive.db")).unwrap().chats("").unwrap().len());
        std::fs::remove_dir_all(dir).unwrap();
    }

    const MUSEUM: &str = "120363000000000001@newsletter";

    fn post(number: u64, ts: i64, text: &str) -> (NewMessage, bool) {
        let detail = Detail { post: Some(Post { number, reactions: vec![("👍".into(), 3)], ..Default::default() }), ..Default::default() };
        (NewMessage { detail, raw: Some(vec![1]), ..msg(MUSEUM, &format!("P{number}"), ts, text) }, false)
    }
    fn museum() -> ChannelFacts {
        ChannelFacts { jid: MUSEUM.into(), name: "Museum".into(), followers: 1204, verified: true, invite: "CODE".into(), ..Default::default() }
    }

    #[test]
    fn a_channel_is_no_chat() {
        let s = store();
        s.insert(&msg(A, "1", 1, "hi"), true, false).unwrap();
        s.follow(&museum(), None).unwrap();
        s.file_posts(MUSEUM, &[post(1, 10, "The first post")], true).unwrap();
        assert_eq!(s.chats("").unwrap().iter().map(|c| c.jid.as_str()).collect::<Vec<_>>(), [A]);
        let all = s.channels("").unwrap();
        let c = &all[0];
        assert_eq!((all.len(), c.chat.name.as_str(), c.chat.unread, c.facts.followers), (1, "Museum", 1, 1204));
        assert!(c.facts.verified && c.chat.is_muted(now()), "a new one is quiet");
        assert_eq!(c.facts.link().as_deref(), Some("https://whatsapp.com/channel/CODE"));
        assert_eq!(s.message(MUSEUM, "P1").unwrap().unwrap().sender_name, "Museum");
        // The search over everything finds it all the same.
        assert_eq!(s.search("first", &SearchFilter::default(), 9).unwrap().len(), 1);
        // What was chosen here stays until WhatsApp says otherwise.
        s.set_muted(MUSEUM, 0).unwrap();
        s.follow(&ChannelFacts { followers: 1300, invite: String::new(), ..museum() }, None).unwrap();
        let c = s.channels("").unwrap().remove(0);
        assert!(!c.chat.is_muted(now()) && c.facts.followers == 1300 && c.facts.invite == "CODE");
        s.follow(&museum(), Some(true)).unwrap();
        assert!(s.channels("").unwrap()[0].chat.is_muted(now()));
    }

    #[test]
    fn only_what_comes_later_counts_as_new() {
        let s = store();
        let new = || s.channels("").unwrap()[0].chat.unread;
        s.follow(&museum(), None).unwrap();
        // Reading a channel for the first time brings posts that others have long read.
        assert_eq!(s.file_posts(MUSEUM, &[post(5, 50, "a"), post(6, 60, "b")], false).unwrap().0, ["P5", "P6"]);
        assert_eq!(new(), 0);
        // The same page again with one more, then older ones.
        assert_eq!(s.file_posts(MUSEUM, &[post(5, 50, "a"), post(6, 60, "b"), post(7, 70, "c")], false).unwrap(), (vec!["P7".to_owned()], true));
        assert_eq!(new(), 1);
        s.file_posts(MUSEUM, &[post(3, 30, "x"), post(4, 40, "y")], false).unwrap();
        assert_eq!((new(), s.oldest_post(MUSEUM).unwrap(), s.newest_post(MUSEUM).unwrap()), (1, Some(3), Some(7)));
        assert_eq!(s.mark_read(MUSEUM).unwrap(), [("P7".to_owned(), MUSEUM.to_owned())]);
        assert_eq!(new(), 0);
        let mine = post(8, 80, "I am an admin").0;
        s.file_posts(MUSEUM, &[(NewMessage { from_me: true, ..mine }, false)], true).unwrap();
        assert_eq!(new(), 0);
        assert_eq!(s.file_posts(MUSEUM, &[post(7, 70, "c")], false).unwrap(), (vec![], false), "nothing is different");
    }

    #[test]
    fn a_post_takes_over_its_numbers_and_what_it_says_now() {
        let s = store();
        s.follow(&museum(), None).unwrap();
        let mut first = post(5, 50, "Open until 17:00");
        first.0.detail.post.as_mut().unwrap().views = Some(90);
        first.0.detail.media = Some(Media { path: Some("C:/m/5.jpg".into()), ..Default::default() });
        s.file_posts(MUSEUM, &[first], false).unwrap();
        // The same post without the id of its author, counted anew and corrected.
        let mut again = post(5, 50, "Open until 18:00");
        again.0.id = "nameless".into();
        again.0.detail.post.as_mut().unwrap().reactions = vec![("👍".into(), 9)];
        assert_eq!(s.file_posts(MUSEUM, &[again], false).unwrap(), (vec![], true));
        let m = s.message(MUSEUM, "P5").unwrap().unwrap();
        let p = m.detail.post.unwrap();
        assert_eq!((m.text.as_str(), m.edited, p.views, p.reactions), ("Open until 18:00", true, Some(90), vec![("👍".to_owned(), 9)]));
        assert!(m.detail.media.unwrap().path.is_some(), "the file stays");
        assert_eq!(s.edits(MUSEUM, "P5").unwrap()[0].1, "Open until 17:00");
        assert!(s.update_post(MUSEUM, 5, |d| d.post.get_or_insert_default().forwards = Some(2)).unwrap());
        assert!(!s.update_post(MUSEUM, 9, |d| d.post = None).unwrap());
        // Once it is gone, no page brings it back.
        s.revoke(MUSEUM, "P5", true).unwrap();
        assert!(!s.file_posts(MUSEUM, &[post(5, 50, "Open until 19:00")], false).unwrap().1);
    }

    #[test]
    fn what_i_do_on_a_post_is_counted() {
        let s = store();
        s.follow(&museum(), None).unwrap();
        let mut poll = post(6, 60, "Which hall?");
        (poll.0.kind, poll.0.detail.poll) = (Kind::Poll, Some(Poll { options: vec!["Oost".into(), "Noord".into()], selectable: 1 }));
        s.file_posts(MUSEUM, &[post(5, 50, "a"), poll], false).unwrap();
        s.set("me", A).unwrap();
        let read = |id: &str| s.message(MUSEUM, id).unwrap().unwrap();
        s.react_to_post(MUSEUM, "P5", A, "👍", 1).unwrap();
        assert!(read("P5").reactions[0].from_me);
        assert_eq!(read("P5").detail.post.unwrap().reactions, [("👍".to_owned(), 4)]);
        s.react_to_post(MUSEUM, "P5", A, "", 2).unwrap();
        assert_eq!((read("P5").reactions.len(), read("P5").detail.post.unwrap().reactions), (0, vec![("👍".to_owned(), 3)]));
        for vote in ["Oost", "Noord"] {
            s.vote_on_post(MUSEUM, "P6", A, &[vote.to_owned()], 3).unwrap();
        }
        assert_eq!((read("P6").detail.post.unwrap().votes, read("P6").votes[0].options.clone()), (vec![0, 1], vec!["Noord".to_owned()]));
        // On the phone I liked it with something else, and took my vote back.
        assert!(s.settle_mine(MUSEUM, A, &[("P5".into(), "🎉".into(), None), ("P6".into(), String::new(), Some(vec![]))]).unwrap());
        assert_eq!((read("P5").reactions[0].emoji.as_str(), read("P6").votes[0].options.len()), ("🎉", 0));
        assert_eq!(read("P5").detail.post.unwrap().reactions, [("👍".to_owned(), 3)], "WhatsApp has counted that already");
    }

    #[test]
    fn a_channel_keeps_its_newest_posts_and_the_ones_with_a_star() {
        let s = store();
        let quiet = "120363000000000002@newsletter";
        s.follow(&museum(), None).unwrap();
        s.follow(&ChannelFacts { jid: quiet.into(), name: "Quiet".into(), ..Default::default() }, None).unwrap();
        s.insert(&msg(A, "1", 1, "hi"), false, false).unwrap();
        s.insert(&NewMessage { chat: quiet.into(), ..post(1, 1, "alone").0 }, false, false).unwrap();
        let with_file = |n: u64| {
            let (mut m, edited) = post(n, n as i64 * 10, "x");
            m.detail.media = Some(Media { path: Some(format!("C:/m/{n}.jpg")), ..Default::default() });
            (m, edited)
        };
        s.file_posts(MUSEUM, &(1..=8).map(with_file).collect::<Vec<_>>(), false).unwrap();
        s.set_starred(MUSEUM, "P2", true).unwrap();
        s.react_to_post(MUSEUM, "P1", A, "👍", 1).unwrap();
        assert_eq!(s.trim_channels(5, Some(MUSEUM)).unwrap(), (vec![], vec![]), "it is being read");
        let (chats, mut files) = s.trim_channels(5, None).unwrap();
        files.sort();
        assert_eq!((chats, files), (vec![MUSEUM.to_owned()], vec!["C:/m/1.jpg".to_owned(), "C:/m/3.jpg".to_owned()]));
        let ids = s.page_before(MUSEUM, None, 99).unwrap().into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids, ["P2", "P4", "P5", "P6", "P7", "P8"]);
        assert_eq!(s.oldest_post(MUSEUM).unwrap(), Some(4), "what is between the star and the others can be asked for again");
        assert_eq!(s.trim_channels(5, None).unwrap().0, Vec::<String>::new());
        // Unfollowing takes everything along, and nothing else.
        s.set_avatar(MUSEUM, Some("C:/a/museum.jpg"), Some("7")).unwrap();
        assert_eq!(s.face(MUSEUM).unwrap().id.as_deref(), Some("7"));
        let (files, picture) = s.unfollow(MUSEUM).unwrap();
        assert_eq!((files.len(), picture.as_deref()), (6, Some("C:/a/museum.jpg")));
        assert_eq!(s.channels("").unwrap().iter().map(|c| c.chat.jid.as_str()).collect::<Vec<_>>(), [quiet]);
        assert!(s.page_before(MUSEUM, None, 9).unwrap().is_empty() && s.contact(MUSEUM).unwrap().is_none());
        assert!(s.message(quiet, "P1").unwrap().is_some() && s.message(A, "1").unwrap().is_some());
    }

    #[test]
    fn a_scheduled_message_is_taken_once() {
        let s = store();
        s.schedule(A, "later", &[], None, 10).unwrap();
        let id = s.scheduled().unwrap()[0].id;
        assert!(s.take_scheduled(id).unwrap());
        assert!(!s.take_scheduled(id).unwrap());
    }

    const ME: &str = "1@s.whatsapp.net";
    /// An archive that knows who I am.
    fn mine() -> Store {
        let s = store();
        s.set("me", ME).unwrap();
        s
    }

    #[test]
    fn whoever_wrote_last_and_was_read_waits_for_me() {
        let s = mine();
        let add = |m: NewMessage| assert!(s.insert(&m, !m.from_me, false).unwrap());
        let waits = || s.waiting(ME, 100).unwrap() == [A];
        add(msg(A, "1", 200, "are you there?"));
        assert!(!waits(), "it has not even been read");
        s.mark_read(A).unwrap();
        assert!(waits());
        assert!(s.waiting(ME, 200).unwrap().is_empty(), "too long ago");
        add(NewMessage { from_me: true, ..msg(A, "2", 210, "yes") });
        assert!(!waits());
        // What was taken back says nothing, and neither does a line about the chat.
        s.revoke(A, "2", true).unwrap();
        add(NewMessage { kind: Kind::Notice, from_me: true, ..msg(A, "3", 220, "You changed something") });
        assert!(waits());
        for (on, off) in [(Flag::Archived, true), (Flag::Locked, true), (Flag::MarkedUnread, true)] {
            s.set_flag(A, on, off).unwrap();
            assert!(!waits(), "{on:?}");
            s.set_flag(A, on, !off).unwrap();
        }
        s.set_blocked(&[A.into()]).unwrap();
        assert!(!waits());
        s.set_blocked(&[]).unwrap();
        // A heart below it is an answer, until it is taken away.
        s.react(A, "1", ME, "❤️", 230).unwrap();
        assert!(!waits());
        s.react(A, "1", ME, "", 231).unwrap();
        s.react(A, "1", A, "❤️", 232).unwrap();
        assert!(waits(), "their own is none");
    }

    #[test]
    fn a_chat_is_settled_until_something_new_comes() {
        let s = mine();
        s.insert(&msg(A, "1", 200, "thanks!"), false, false).unwrap();
        assert_eq!(s.waiting(ME, 0).unwrap(), [A]);
        s.settle(A, true).unwrap();
        assert!(s.waiting(ME, 0).unwrap().is_empty());
        s.settle(A, false).unwrap();
        assert_eq!(s.waiting(ME, 0).unwrap(), [A]);
        s.settle(A, true).unwrap();
        s.insert(&msg(A, "2", 260, "one more thing"), false, false).unwrap();
        assert_eq!(s.waiting(ME, 0).unwrap(), [A]);
    }

    #[test]
    fn calls_and_businesses_wait_only_when_there_is_something_to_say() {
        let s = mine();
        let waits = |m: NewMessage| {
            s.insert(&m, false, false).unwrap();
            !s.waiting(ME, 0).unwrap().is_empty()
        };
        assert!(!waits(NewMessage { kind: Kind::Call, ..msg(A, "1", 200, "Voice call · 34 min") }));
        assert!(waits(NewMessage { kind: Kind::Call, ..msg(A, "2", 201, "Missed voice call") }));
        let card = |buttons| Detail { card: Some(Card { buttons, ..Default::default() }), ..Default::default() };
        let button = CardButton { label: "Track".into(), does: Press::Copy("1".into()) };
        assert!(!waits(NewMessage { detail: card(vec![button]), ..msg(A, "3", 202, "Your parcel is on its way") }));
        assert!(waits(NewMessage { detail: card(vec![]), ..msg(A, "4", 203, "Do you still want it?") }));
        assert!(waits(NewMessage { chat: ME.into(), from_me: true, ..msg(ME, "5", 204, "a note to myself") }), "only the other one");
        assert_eq!(s.waiting(ME, 0).unwrap(), [A]);
    }

    #[test]
    fn a_group_waits_only_when_it_asked_for_me() {
        let s = mine();
        let group = "1@g.us";
        let say = |id: &str, ts, me: bool, for_me| {
            let sender = if me { ME } else { A };
            s.insert(&NewMessage { sender: sender.into(), from_me: me, ..msg(group, id, ts, "x") }, false, for_me).unwrap();
            s.waiting(ME, 0).unwrap() == [group]
        };
        assert!(!say("1", 200, false, false));
        assert!(say("2", 201, false, true));
        assert!(say("3", 202, false, false), "others going on does not answer it");
        assert!(!say("4", 203, true, false));
        assert!(!say("5", 204, false, false));
        assert!(say("6", 205, false, true));
        s.react(group, "6", ME, "👍", 206).unwrap();
        assert!(s.waiting(ME, 0).unwrap().is_empty());
    }

    #[test]
    fn a_reminder_goes_when_somebody_answers() {
        let s = mine();
        let group = "1@g.us";
        let later = now() + 9000;
        s.remind(A, "q", "Did you send it?", later, true).unwrap();
        s.remind(A, "x", "Buy bread", later, false).unwrap();
        s.remind(group, "g", "Who brings the tent?", later, true).unwrap();
        let open = || s.reminders().unwrap().into_iter().map(|r| r.text).collect::<Vec<_>>();
        let spared = || s.spared().unwrap().into_iter().map(|r| r.message).collect::<Vec<_>>();
        assert_eq!(open().len(), 3);
        s.insert(&NewMessage { from_me: true, ..msg(A, "1", 10, "hello?") }, false, false).unwrap();
        s.insert(&NewMessage { kind: Kind::Notice, ..msg(A, "2", 11, "changed their number") }, false, false).unwrap();
        s.react(A, "q", ME, "👍", 12).unwrap();
        assert_eq!((open().len(), spared()), (3, vec![]), "nothing of that is an answer");
        s.insert(&msg(A, "3", 13, "yes, just now"), false, false).unwrap();
        assert_eq!((open(), spared()), (vec!["Buy bread".to_owned(), "Who brings the tent?".into()], vec!["q".to_owned()]));

        // In a group the others may be talking about something else.
        s.insert(&msg(group, "4", 14, "nice weather"), false, false).unwrap();
        assert_eq!(open().len(), 2);
        let quote = Quote { id: "g".into(), ..Default::default() };
        s.insert(&NewMessage { detail: Detail { quote: Some(quote), ..Default::default() }, ..msg(group, "5", 15, "me") }, false, false).unwrap();
        assert_eq!((open(), spared().len()), (vec!["Buy bread".to_owned()], 2));
        s.remind(group, "g", "Who brings the tent?", later, true).unwrap();
        s.react(group, "g", A, "🙋", 16).unwrap();
        assert_eq!(open(), ["Buy bread"]);

        // After a week nobody asks any more why there was none.
        s.purge_expired().unwrap();
        assert_eq!(spared().len(), 3);
        s.exec("UPDATE reminders SET answered = answered - ?1 WHERE message = 'g'", [SPARED + 5]).unwrap();
        s.purge_expired().unwrap();
        assert_eq!((open().len(), spared()), (1, vec!["q".to_owned()]));
    }

    #[test]
    fn days_with_messages_are_known_and_lead_to_their_first_one() {
        let s = store();
        assert_eq!((s.reach(A).unwrap(), s.first_from(A, 0).unwrap()), (None, None));
        for (id, ts) in [("a", 100), ("b", 150), ("c", 150), ("d", 420)] {
            s.insert(&msg(A, id, ts, "x"), false, false).unwrap();
        }
        s.insert(&msg("2@s.whatsapp.net", "e", 250, "somewhere else"), false, false).unwrap();
        assert_eq!(s.filled(A, &[(0, 100), (100, 200), (200, 300), (400, 500)]).unwrap(), [false, true, false, true]);
        assert_eq!(s.reach(A).unwrap(), Some((100, 420)));
        let first = |ts| s.first_from(A, ts).unwrap().map(|f| f.0);
        assert_eq!([first(0), first(101), first(200), first(421)], [Some("a".into()), Some("b".into()), Some("d".into()), None]);
    }

    #[test]
    fn only_old_files_that_can_be_had_again_are_offered() {
        let s = store();
        let add = |id: &str, ts, change: &dyn Fn(&mut NewMessage)| {
            let media = Media { path: Some(format!("C:/m/{id}.jpg")), size: 70, ..Default::default() };
            let mut m = NewMessage { detail: Detail { media: Some(media), ..Default::default() }, raw: Some(vec![1]), ..msg(A, id, ts, id) };
            change(&mut m);
            s.insert(&m, false, false).unwrap();
        };
        let same_as = |name: &'static str| move |m: &mut NewMessage| m.detail.media.as_mut().unwrap().path = Some(format!("C:/m/{name}.jpg"));
        add("old", 100, &|_| {});
        add("new", 900, &|_| {});
        add("lost", 100, &|m| m.raw = None);
        add("star", 100, &|m| m.starred = true);
        add("pin", 100, &|_| {});
        s.set_message_pinned(A, "pin", true).unwrap();
        add("tray", 100, &|_| {});
        s.use_sticker("C:/m/tray.jpg").unwrap();
        // Forwarded lately, or starred somewhere else: one that is needed keeps the file for all.
        add("shared", 100, &|_| {});
        add("again", 900, &same_as("shared"));
        // Sent from here, and from the phone.
        add("3EB0C0", 100, &|m| m.from_me = true);
        add("3AFF01", 100, &|m| m.from_me = true);
        // Deleted by who sent it, and kept here: it is nowhere else any more.
        add("kept", 100, &|_| {});
        s.revoke(A, "kept", true).unwrap();
        let mut found = s.old_files(500).unwrap();
        found.sort();
        assert_eq!(found, [("C:/m/3AFF01.jpg".to_owned(), 70), ("C:/m/old.jpg".into(), 70)]);
        assert_eq!(s.forget_files(&["C:/m/old.jpg".into()]).unwrap(), [A]);
        assert_eq!(s.message(A, "old").unwrap().unwrap().detail.media, Some(Media { size: 70, ..Default::default() }), "all but the place of it stays");
        assert_eq!(s.old_files(500).unwrap().len(), 1);
    }

    #[test]
    fn a_plan_can_wait_for_somebody() {
        let s = store();
        s.schedule_online(A, "call me", &[], None, 90).unwrap();
        s.schedule(A, "at ten", &[], None, 10).unwrap();
        assert_eq!(s.scheduled().unwrap().into_iter().map(|p| (p.at, p.online)).collect::<Vec<_>>(), [(10, false), (90, true)]);
    }

    #[test]
    fn an_older_archive_gains_the_new_columns() {
        let dir = std::env::temp_dir().join(format!("tern-older-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.db");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(SCHEMA).unwrap();
            db.execute_batch("INSERT INTO chats(jid, draft) VALUES ('1@g.us', 'hm'); INSERT INTO scheduled(chat, text, at) VALUES ('1@g.us', 'soon', 5)")
                .unwrap();
        }
        // Twice, because the second start finds them there.
        for _ in 0..2 {
            let s = Store::open(&path).unwrap();
            let chat = s.chat("", "1@g.us").unwrap().unwrap();
            assert_eq!((chat.draft.as_str(), chat.draft_quote), ("hm", None));
            let plan = s.scheduled().unwrap().remove(0);
            assert_eq!((plan.text.as_str(), plan.mentions, plan.quote, plan.at), ("soon", vec![], None, 5));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_long_search_holds_up_nobody() {
        let dir = std::env::temp_dir().join(format!("tern-side-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Store::open(&dir.join("archive.db")).unwrap();
        s.insert(&msg(A, "1", 1, "hello"), false, false).unwrap();
        {
            // As if a search were still running.
            let _busy = s.side();
            assert_eq!(s.page_before(A, None, 9).unwrap().len(), 1);
            s.insert(&msg(A, "2", 2, "hello again"), false, false).unwrap();
        }
        assert_eq!(s.search("hello", &SearchFilter::default(), 9).unwrap().len(), 2, "it sees what was written since");
        assert_eq!(s.stats(A).unwrap().total, 2);
        drop(s);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_set_aside_with_its_content() {
        let dir = std::env::temp_dir().join(format!("tern-damaged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.db");
        assert!(!is_damaged(&path), "missing is not damaged");
        Store::open(&path).unwrap().insert(&msg(A, "1", 1, "hi"), false, false).unwrap();
        assert!(!is_damaged(&path));
        std::fs::write(&path, vec![0x5a; 9000]).unwrap();
        assert!(is_damaged(&path));
        let aside = set_aside(&path).unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), vec![0x5a; 9000]);
        assert!(aside.file_name().unwrap().to_string_lossy().starts_with("archive.damaged-"));
        assert!(Store::open(&path).unwrap().chats("").unwrap().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_wiped_archive_works_and_remembers_nothing() {
        let dir = std::env::temp_dir().join(format!("tern-wipe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.db");
        let s = Store::open(&path).unwrap();
        s.insert(&msg(A, "1", 1, "a secret nobody should find"), true, false).unwrap();
        s.add_folder("Work").unwrap();
        s.wipe().unwrap();
        assert!(s.chats("").unwrap().is_empty() && s.folders().unwrap().is_empty());
        let left = |name: &str| std::fs::read(dir.join(name)).unwrap_or_default().windows(6).any(|w| w == b"secret");
        assert!(!left("archive.db") && !left("archive.db-wal"));
        s.insert(&msg(A, "1", 1, "hello"), true, false).unwrap();
        assert_eq!(s.search("hello", &SearchFilter::default(), 5).unwrap().len(), 1);
        assert_eq!(s.search("secret", &SearchFilter::default(), 5).unwrap().len(), 0);
        s.delete_message(A, "1").unwrap();
        assert_eq!(s.search("hello", &SearchFilter::default(), 5).unwrap().len(), 0);
        drop(s);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn folders_are_renamed_and_moved() {
        let s = store();
        let ids = ["Work", "Home", "Club"].map(|name| s.add_folder(name).unwrap());
        s.rename_folder(ids[0], "Office").unwrap();
        let names = || s.folders().unwrap().into_iter().map(|f| f.name).collect::<Vec<_>>();
        s.move_folder(ids[2], 0).unwrap();
        assert_eq!(names(), ["Club", "Office", "Home"]);
        s.move_folder(ids[2], 9).unwrap();
        assert_eq!(names(), ["Office", "Home", "Club"]);
    }
}
