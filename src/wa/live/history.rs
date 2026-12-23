//! History the phone sends after linking, and when older messages are asked for.
//!
//! Chunks are large, so each is read off the network threads as a stream of conversations, one
//! chunk at a time and one transaction per conversation.

use tokio::sync::mpsc::UnboundedReceiver;
use whatsapp_rust::types::events::LazyHistorySync;
use whatsapp_rust::wacore::history_sync::{HistorySyncStream, MAX_DECOMPRESSED};

use super::actions::picked;
use super::incoming::mute_end;
use super::*;
use crate::store::{Flag, NewMessage};
use crate::wa::convert::{self, Parsed};

const INITIAL: i32 = 0;
const FULL: i32 = 2;
const RECENT: i32 = 3;
const ON_DEMAND: i32 = 6;

pub async fn importer(app: Arc<Live>, mut queue: UnboundedReceiver<Arc<Event>>) {
    let mut syncing = false;
    loop {
        let event = match tokio::time::timeout(Duration::from_secs(45), queue.recv()).await {
            Ok(Some(event)) => event,
            Ok(None) => return,
            // The phone does not always announce the end; silence means the same.
            Err(_) => {
                if std::mem::take(&mut syncing) {
                    app.emit(Out::Syncing(None));
                }
                continue;
            }
        };
        let Event::HistorySync(chunk) = &*event else { continue };
        let first = matches!(chunk.sync_type(), INITIAL | FULL | RECENT);
        if first {
            syncing = true;
            app.emit(Out::Syncing(Some(chunk.progress().unwrap_or(0).min(100))));
        }
        let done = chunk.progress() == Some(100);
        let (worker, event) = (app.clone(), event.clone());
        let result = tokio::task::spawn_blocking(move || match &*event {
            Event::HistorySync(chunk) => worker.import(chunk),
            _ => Ok(()),
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => log::error!("a part of the history could not be read: {error}"),
            Err(_) => log::error!("reading a part of the history failed"),
        }
        app.emit(Out::Chats);
        if first && done && std::mem::take(&mut syncing) {
            app.emit(Out::Syncing(None));
        }
    }
}

/// Everything about one conversation, gathered before its transaction starts.
#[derive(Default)]
struct Batch {
    rows: Vec<NewMessage>,
    edits: Vec<(String, String, i64)>,
    /// Message, and whether what it said may stay on this computer.
    revoked: Vec<(String, bool)>,
    pinned: Vec<(String, bool)>,
    /// Message, sender, emoji, time.
    reactions: Vec<(String, String, String, i64)>,
    /// Message, voter, options, time.
    votes: Vec<(String, String, Vec<String>, i64)>,
    names: Vec<(String, String)>,
}

impl Live {
    pub(super) fn import(&self, chunk: &LazyHistorySync) -> Result<()> {
        let kind = chunk.sync_type();
        let mut stream = HistorySyncStream::new(chunk.compressed_bytes(), MAX_DECOMPRESSED);
        while let Some(conversation) = stream.next_conversation()? {
            // One chat that cannot be read must not cost the person all the others.
            if let Err(error) = self.import_chat(conversation, kind) {
                log::warn!("a chat in the history could not be read: {error}");
            }
        }
        let rest = stream.remainder()?;
        let bare_pair = |lid: &Option<String>, pn: &Option<String>| Some((bare(lid.as_deref()?), bare(pn.as_deref()?)));
        let pairs: Vec<_> = rest.phone_number_to_lid_mappings.iter().filter_map(|m| bare_pair(&m.lid_jid, &m.pn_jid)).collect();
        self.store.batch(|tx| {
            for (lid, pn) in &pairs {
                if lid.ends_with("@lid") && pn.ends_with("@s.whatsapp.net") {
                    tx.learn_alias(lid, pn)?;
                }
            }
            Ok(())
        })?;
        let names: Vec<_> = rest
            .pushnames
            .iter()
            .filter_map(|p| Some((self.store.canonical(p.id.as_deref()?), p.pushname.clone()?)))
            .collect();
        self.store.batch(|tx| {
            names.iter().try_for_each(|(jid, name)| tx.push_name(jid, name))
        })?;
        let mut statuses = Batch::default();
        for info in &rest.status_v3_messages {
            self.gather(STATUS_CHAT, info, &mut statuses);
        }
        self.write(STATUS_CHAT, statuses)?;
        Ok(())
    }

    fn import_chat(&self, c: wa::Conversation, kind: i32) -> Result<()> {
        let id = c.id.parse::<Jid>()?;
        if id.is_newsletter() || (id.is_broadcast_list() && !id.is_status_broadcast()) {
            return Ok(());
        }
        for other in [&c.pn_jid, &c.lid_jid].into_iter().flatten().filter_map(|j| j.parse::<Jid>().ok()) {
            self.learn(&id, Some(&other));
        }
        let chat = self.canonical(&id);
        let mut batch = Batch::default();
        for entry in &c.messages {
            if let Some(info) = entry.message.as_option() {
                self.gather(&chat, info, &mut batch);
            }
        }
        let newest = batch.rows.iter().map(|r| r.ts).max().unwrap_or(0);
        let found = self.write(&chat, batch)?;
        if chat != STATUS_CHAT && matches!(kind, INITIAL | FULL | RECENT) {
            let ts = (c.conversation_timestamp.or(c.last_msg_timestamp).unwrap_or(0) as i64).max(newest);
            // Without a time there is nothing in it: a contact the phone merely knows.
            if ts > 0 {
                let name = c.name.clone().or(c.display_name.clone()).unwrap_or_default();
                let muted = c.mute_end_time.map_or(0, |v| mute_end(i64::try_from(v).unwrap_or(-1)));
                let pinned = c.pinned.unwrap_or(0) as i64;
                let (unread, archived) = (c.unread_count.unwrap_or(0), c.archived == Some(true));
                self.store.batch(|tx| tx.sync_chat(&chat, &name, ts, unread, pinned, archived, muted, c.ephemeral_expiration.unwrap_or(0)))?;
                if c.marked_as_unread == Some(true) {
                    self.store.set_flag(&chat, Flag::MarkedUnread, true)?;
                }
            }
        }
        if kind == ON_DEMAND && self.state.lock().older.remove(&chat).is_some() {
            self.emit(Out::Older { chat: chat.clone(), found });
        }
        if found {
            self.emit(Out::Messages(chat));
        }
        Ok(())
    }

    /// Writes one conversation; true when it held messages that were not here yet.
    fn write(&self, chat: &str, batch: Batch) -> Result<bool> {
        self.store.batch(|tx| {
            let mut new = false;
            for (jid, name) in &batch.names {
                tx.push_name(jid, name)?;
            }
            for row in &batch.rows {
                new |= tx.insert(row)?;
            }
            for (id, sender, emoji, ts) in &batch.reactions {
                tx.react(chat, id, sender, emoji, *ts)?;
            }
            for (id, text, ts) in &batch.edits {
                tx.edit(chat, id, text, *ts)?;
            }
            Ok(new)
        })
        .and_then(|new| {
            for (id, keep) in &batch.revoked {
                self.store.revoke(chat, id, *keep)?;
            }
            for (id, on) in &batch.pinned {
                self.store.set_message_pinned(chat, id, *on)?;
            }
            for (id, voter, options, ts) in &batch.votes {
                self.store.vote(chat, id, voter, options, *ts)?;
            }
            Ok(new)
        })
    }

    fn gather(&self, chat: &str, info: &wa::WebMessageInfo, out: &mut Batch) {
        let (Some(key), Some(message)) = (info.key.as_option(), info.message.as_option()) else { return };
        let Some(id) = key.id.clone().filter(|id| !id.is_empty()) else { return };
        let mine = key.from_me == Some(true);
        let named = info.participant.as_deref().or(key.participant.as_deref()).filter(|p| !p.is_empty());
        let sender = match named {
            _ if mine => self.me(),
            Some(person) => self.store.canonical(person),
            None => chat.to_owned(),
        };
        let ts = info.message_timestamp.unwrap_or(0) as i64;
        if !mine && let Some(name) = info.push_name.clone().filter(|n| !n.is_empty()) {
            out.names.push((sender.clone(), name));
        }
        let (id, body, message) = match convert::parse(message) {
            Parsed::Message(body) => (id, body, message),
            // In history an edit stands in for the message it changed, whole and under a new key.
            Parsed::Edit { id: target, text } => {
                let inner = message.get_base_message().protocol_message.as_option().and_then(|p| p.edited_message.as_option());
                match inner.map(|m| (convert::parse(m), m)) {
                    Some((Parsed::Message(body), inner)) => {
                        out.edits.push((target.clone(), text, ts));
                        (target, body, inner)
                    }
                    _ => return,
                }
            }
            Parsed::Revoke { id } => return out.revoked.push((id, !mine && self.policy.read().keep_deleted)),
            Parsed::React { id, emoji } => return out.reactions.push((id, sender, emoji, ts)),
            Parsed::Pin { id, on } => return out.pinned.push((id, on)),
            // Votes and timers come decoded, on the poll and on the conversation.
            Parsed::Vote { .. } | Parsed::Ephemeral(_) | Parsed::Ignore => return,
        };
        let mut detail = body.detail;
        self.fill(chat, &mut detail);
        if detail.ephemeral == 0 && chat != STATUS_CHAT {
            detail.ephemeral = info.ephemeral_duration.unwrap_or(0);
        }
        for reaction in &info.reactions {
            let Some(key) = reaction.key.as_option() else { continue };
            let who = if key.from_me == Some(true) {
                self.me()
            } else {
                match key.participant.as_deref().filter(|p| !p.is_empty()) {
                    Some(person) => self.store.canonical(person),
                    None => chat.to_owned(),
                }
            };
            let at = reaction.sender_timestamp_ms.map_or(ts, |ms| ms / 1000);
            out.reactions.push((id.clone(), who, reaction.text.clone().unwrap_or_default(), at));
        }
        if let Some(poll) = &detail.poll {
            for update in &info.poll_updates {
                let (Some(key), Some(vote)) = (update.poll_update_message_key.as_option(), update.vote.as_option()) else { continue };
                let who = match key.participant.as_deref().filter(|p| !p.is_empty()) {
                    _ if key.from_me == Some(true) => self.me(),
                    Some(person) => self.store.canonical(person),
                    None => chat.to_owned(),
                };
                let at = update.sender_timestamp_ms.map_or(ts, |ms| ms / 1000);
                out.votes.push((id.clone(), who, picked(&poll.options, &vote.selected_options), at));
            }
        }
        let mut raw = message.clone();
        // The secret for polls and edits travels beside the message here, not inside it.
        if let Some(secret) = &info.message_secret {
            let context = raw.message_context_info.get_or_insert_default();
            if context.message_secret.is_none() {
                context.message_secret = Some(secret.clone());
            }
        }
        out.rows.push(NewMessage {
            id,
            chat: chat.to_owned(),
            sender,
            from_me: mine,
            ts,
            kind: body.kind,
            text: body.text,
            status: delivery(info, mine),
            starred: info.starred == Some(true),
            detail,
            thumb: body.thumb,
            raw: Some(convert::encode(&raw)),
        });
    }
}

fn delivery(info: &wa::WebMessageInfo, mine: bool) -> Delivery {
    use wa::web_message_info::Status;
    match info.status {
        _ if !mine => Delivery::Delivered,
        Some(Status::ERROR) => Delivery::Failed,
        Some(Status::DELIVERY_ACK) => Delivery::Delivered,
        Some(Status::READ) => Delivery::Read,
        Some(Status::PLAYED) => Delivery::Played,
        // Whatever the phone still calls pending is the phone's to send, not this computer's.
        _ => Delivery::Sent,
    }
}
