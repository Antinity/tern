//! What arrives from the server, one event at a time and in order.

use whatsapp_rust::ChatActivity;
use whatsapp_rust::PresenceStatus;
use whatsapp_rust::types::call::{CallAction, IncomingCall};
use whatsapp_rust::types::events::{GroupUpdate, Receipt, ServerAck, TempBanReason, UnavailableType, UndecryptableMessage};
use whatsapp_rust::types::message::{MessageInfo, MessageSource};
use whatsapp_rust::types::presence::ReceiptType;
use whatsapp_rust::types::wire_enums::DecryptFailMode;
use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction as Action, GroupParticipantInfo};

use super::notice::Change;
use super::*;
use crate::store::{Flag, NewMessage};
use crate::wa::convert::{self, Parsed};

/// How long a call rings when the server never says that it ended.
const RING: Duration = Duration::from_secs(60);

/// Who wrote what where, in the forms the store uses.
struct Origin {
    chat: String,
    sender: String,
    mine: bool,
    ts: i64,
    live: bool,
}

impl Live {
    pub fn on_event(self: &Arc<Self>, event: Arc<Event>, client: Arc<Client>) -> After {
        let offline = |text: &str| self.emit(Out::Connection(Connection::Offline(text.to_owned())));
        match &*event {
            // ---- connection ---------------------------------------------------------------
            Event::PairingQrCode(qr) => self.show_pairing(|s| s.qr = Some(qr.code.clone())),
            Event::PairingCode(code) => self.show_pairing(|s| s.code = Some(code.code.clone())),
            Event::PairingCodeError(error) => {
                log::debug!("pairing code: {}", error.error);
                self.show_pairing(|s| s.code = None);
                self.emit(Out::Error("The pairing code was not accepted. Ask for a new one, or scan the QR code.".into()));
            }
            // The codes for a phone number live on when the QR codes run out.
            Event::PairingQrCodesExhausted(spent) if !spent.disconnected => self.show_pairing(|s| s.qr = None),
            Event::PairingQrCodesExhausted(_) => {
                self.show_pairing(|s| (s.qr, s.code) = (None, None));
                return After::Stop;
            }
            Event::QrScannedWithoutMultidevice(_) => {
                self.emit(Out::Error("Your phone's WhatsApp is too old to link a computer. Update it and scan again.".into()));
            }
            Event::PairSuccess(pair) => {
                self.state.lock().linked = true;
                self.remember_me(Some(pair.id.clone()), Some(pair.lid.clone()), "");
                self.emit(Out::Connection(Connection::Connecting));
            }
            Event::PairError(_) => {
                self.emit(Out::Error("Your phone could not link this computer. Try again with a new code.".into()));
            }
            Event::Connected(_) => {
                tokio::spawn(self.clone().on_connected(client));
            }
            Event::Disconnected(_) => {
                // Linking and the first attempts also end in a disconnect; those say nothing new.
                let was_online = self.online.swap(false, Ordering::Relaxed);
                if was_online && !self.state.lock().fatal {
                    offline("Reconnecting…");
                }
            }
            Event::LoggedOut(out) => {
                let reason = match out.logout_message.as_ref().and_then(|m| m.header.clone()) {
                    Some(text) => text,
                    None => "This computer was unlinked from your WhatsApp account. Scan the code to link it again.".into(),
                };
                self.emit(Out::Connection(Connection::LoggedOut(reason)));
                return After::Forget;
            }
            Event::ClientOutdated(_) => {
                self.state.lock().fatal = true;
                offline("WhatsApp no longer accepts this version of Tern. Install the newest version.");
            }
            Event::StreamReplaced(_) => {
                self.state.lock().fatal = true;
                offline("This account's session was opened somewhere else. Reconnect to use it here.");
                return After::Stop;
            }
            Event::TemporaryBan(ban) => {
                self.state.lock().fatal = true;
                offline(&ban_text(&ban.code, ban.expire));
            }
            Event::ConnectFailure(failure) => {
                log::warn!("the server refused the connection: {:?}", failure.reason);
                if !failure.reason.should_reconnect() {
                    // The library gives up for good after these.
                    self.state.lock().fatal = true;
                    offline("WhatsApp refused the connection. Reconnect to try again.");
                    return After::Stop;
                }
                if self.has_session() && !self.state.lock().fatal {
                    offline("WhatsApp refused the connection. Trying again…");
                }
            }

            // ---- messages -----------------------------------------------------------------
            // The others were stored before they were acknowledged, by `commit`.
            Event::Messages(batch) if !batch.hook_committed => {
                let live = matches!(batch.origin, BatchOrigin::Live);
                for message in batch.messages.iter() {
                    self.on_message(message, live, &client);
                }
            }
            Event::UndecryptableMessage(lost) => self.on_undecryptable(lost),
            Event::HistorySync(_) => {
                let _ = self.history.send((self.epoch.load(Ordering::SeqCst), event.clone()));
            }
            Event::Receipt(receipt) => self.on_receipt(receipt, client),
            Event::ServerAck(ack) if ack.class.as_deref() == Some("message") => self.on_ack(ack),

            // ---- people -------------------------------------------------------------------
            Event::Presence(p) => {
                let presence = match (p.status, p.last_seen) {
                    (PresenceStatus::Available, _) => Presence::Online,
                    (_, Some(at)) => Presence::LastSeen(at.as_secs()),
                    _ => Presence::Hidden,
                };
                self.emit(Out::Presence { jid: self.canonical(&p.from), presence });
            }
            Event::ChatPresence(p) => {
                self.learn(&p.source.sender, p.source.sender_alt.as_ref());
                let activity = match p.state {
                    ChatActivity::Typing => Activity::Typing,
                    ChatActivity::RecordingAudio => Activity::Recording,
                    _ => Activity::Idle,
                };
                self.emit(Out::Activity { chat: self.canonical(&p.source.chat), who: self.canonical(&p.source.sender), activity });
            }
            Event::PictureUpdate(p) => {
                let (app, jid, removed) = (self.clone(), self.canonical(&p.jid), p.removed);
                if removed {
                    self.keep(self.store.set_avatar(&jid, None, None));
                    self.emit(Out::Chats);
                } else {
                    tokio::spawn(async move { app.fetch_avatar(&client, &jid, false).await });
                }
                if p.jid.is_group() {
                    let actor = p.author.as_ref().map(|a| self.name(&self.canonical(a))).unwrap_or_default();
                    let (jid, at) = (self.canonical(&p.jid), p.timestamp.as_secs());
                    self.notice(&jid, &format!("photo-{at}"), at, notice::sentence(&actor, &[], Change::Photo { removed }));
                }
            }
            Event::UserAboutUpdate(about) => {
                self.keep(self.store.set_about(&self.canonical(&about.jid), &about.status));
            }
            Event::ContactUpdate(c) => {
                let other = c.action.lid_jid.as_ref().or(c.action.pn_jid.as_ref()).and_then(|j| j.parse::<Jid>().ok());
                self.learn(&c.jid, other.as_ref());
                if let Some(name) = c.action.full_name.as_ref().or(c.action.first_name.as_ref()) {
                    self.keep(self.store.set_saved_name(&self.canonical(&c.jid), name));
                    self.emit(Out::Chats);
                }
            }
            Event::ContactNumberChanged(c) => {
                self.learn(&c.new_jid, c.new_lid.as_ref());
                let (old, at) = (self.canonical(&c.old_jid), c.timestamp.as_secs());
                if self.keep(self.store.chat(&self.me(), &old)).flatten().is_some() {
                    let text = format!("{} changed their phone number to {}", self.name(&old), phone_label(&self.canonical(&c.new_jid)));
                    self.notice(&old, &format!("number-{at}"), at, text);
                }
            }
            Event::SelfPushNameUpdated(update) => {
                self.renamed(update.new_name.clone());
                // Presence carries the name. After linking it arrives later than the connection.
                let app = self.clone();
                tokio::spawn(async move { app.show_presence(&client).await });
            }

            // ---- changes made on other devices --------------------------------------------
            Event::PinUpdate(u) => {
                let at = if u.action.pinned == Some(true) { u.timestamp.as_secs().max(1) } else { 0 };
                self.keep(self.store.set_pinned(&self.canonical(&u.jid), at));
                self.emit(Out::Chats);
            }
            Event::MuteUpdate(u) => {
                let until = if u.action.muted == Some(true) { mute_end(u.action.mute_end_timestamp.unwrap_or(-1)) } else { 0 };
                self.keep(self.store.set_muted(&self.canonical(&u.jid), until));
                self.emit(Out::Chats);
            }
            Event::ArchiveUpdate(u) => {
                self.keep(self.store.set_flag(&self.canonical(&u.jid), Flag::Archived, u.action.archived == Some(true)));
                self.emit(Out::Chats);
            }
            Event::StarUpdate(u) => {
                let chat = self.canonical(&u.chat_jid);
                self.keep(self.store.set_starred(&chat, &u.message_id, u.action.starred == Some(true)));
                self.emit(Out::Messages(chat));
            }
            Event::MarkChatAsReadUpdate(u) => {
                let chat = self.canonical(&u.jid);
                if u.action.read == Some(true) {
                    // A full sync replays old marks, which say nothing about today's messages.
                    if !u.from_full_sync {
                        self.keep(self.store.mark_read(&chat));
                    }
                } else {
                    self.keep(self.store.set_flag(&chat, Flag::MarkedUnread, true));
                }
                self.emit(Out::Chats);
            }
            Event::DeleteChatUpdate(u) if !u.from_full_sync => {
                let chat = self.canonical(&u.jid);
                self.discard(self.store.delete_chat(&chat));
                self.changed(&chat);
            }
            Event::ClearChatUpdate(u) if !u.from_full_sync => {
                let chat = self.canonical(&u.jid);
                self.discard(self.store.clear_chat(&chat, !u.delete_starred));
                self.changed(&chat);
            }
            Event::DeleteMessageForMeUpdate(u) => {
                let chat = self.canonical(&u.chat_jid);
                self.discard(self.store.delete_message(&chat, &u.message_id));
                self.changed(&chat);
            }

            Event::GroupUpdate(update) => self.on_group(update),

            // ---- calls --------------------------------------------------------------------
            Event::IncomingCall(call) => self.on_call(call),
            Event::MissedCall(call) => {
                self.log_missed(&call.from, &call.call_id, call.timestamp.as_secs());
            }
            Event::CallEndedElsewhere(call) => self.stop_ringing(&call.call_id, false),
            _ => {}
        }
        After::Nothing
    }

    // ---- messages -------------------------------------------------------------------------

    /// Learns the two forms of everybody in a source and returns the chat and sender to file
    /// under. Broadcast lists are filed with the person who sent them.
    fn origin(&self, source: &MessageSource, ts: i64, live: bool) -> Option<Origin> {
        self.learn(&source.sender, source.sender_alt.as_ref());
        if source.chat.is_newsletter() {
            return None;
        }
        let status = source.chat.is_status_broadcast();
        if !source.is_group && !status {
            let peer = if source.is_from_me { source.recipient_alt.as_ref() } else { source.sender_alt.as_ref() };
            self.learn(&source.chat, peer);
        }
        let sender = if source.is_from_me { self.me() } else { self.canonical(&source.sender) };
        let chat = if source.chat.is_broadcast_list() && !status {
            if source.is_from_me {
                return None;
            }
            sender.clone()
        } else {
            self.canonical(&source.chat)
        };
        Some(Origin { chat, sender, mine: source.is_from_me, ts, live })
    }

    pub(super) fn on_message(self: &Arc<Self>, inbound: &InboundMessage, live: bool, client: &Arc<Client>) {
        let info = &*inbound.info;
        let id = info.id.to_string();
        let Some(from) = self.origin(&info.source, info.timestamp.as_secs(), live) else { return };
        if !from.mine && !info.push_name.is_empty() {
            self.keep(self.store.set_push_name(&from.sender, &info.push_name));
        }
        let chat = from.chat.clone();
        let parsed = convert::parse(&inbound.message);
        // What could not be read at first may turn out to be an edit or a reaction.
        if !matches!(parsed, Parsed::Message(_)) && self.is_waiting(&chat, &id) {
            self.keep(self.store.drop_waiting(&chat, &id));
            self.changed(&chat);
        }
        match parsed {
            Parsed::Ignore => {}
            Parsed::Message(body) => self.on_body(id, from, body, inbound),
            Parsed::Edit { id, text } => match self.keep(self.store.message(&chat, &id)).flatten().filter(|m| !waiting(m)) {
                // Only the author may change a message, whatever the server let through.
                Some(message) if message.sender == from.sender => {
                    self.keep(self.store.edit(&chat, &id, &text, from.ts));
                    self.changed(&chat);
                }
                Some(_) => {}
                None => _ = self.keep(self.store.hold(&chat, &id, &from.sender, Some(&text), false, from.ts)),
            },
            Parsed::Revoke { id } => {
                let keep = self.policy.read().keep_deleted && !from.mine;
                match self.keep(self.store.message(&chat, &id)).flatten().filter(|m| !(keep && waiting(m))) {
                    // In groups admins may delete too; the server checks that they are.
                    Some(message) if message.sender == from.sender || ChatKind::of(&chat) == ChatKind::Group => {
                        self.discard(self.store.revoke(&chat, &id, keep));
                        self.changed(&chat);
                    }
                    Some(_) => {}
                    None => _ = self.keep(self.store.hold(&chat, &id, &from.sender, None, keep, from.ts)),
                }
            }
            Parsed::React { id, emoji } => {
                self.keep(self.store.react(&chat, &id, &from.sender, &emoji, from.ts));
                self.emit(Out::Messages(chat.clone()));
                let about_me = || self.keep(self.store.message(&chat, &id)).flatten().is_some_and(|m| m.from_me);
                if live && !from.mine && !emoji.is_empty() && about_me() {
                    self.emit(Out::Reacted { chat, id, who: from.sender, emoji });
                }
            }
            Parsed::Pin { id: target, on } => {
                self.keep(self.store.set_message_pinned(&chat, &target, on));
                if on {
                    self.notice(&chat, &id, from.ts, notice::sentence(&self.name(&from.sender), &[], Change::Pinned));
                }
                self.changed(&chat);
            }
            Parsed::Vote { poll, creator, payload, iv } => {
                let creator = creator.and_then(|c| c.parse::<Jid>().ok());
                let mut creators: Vec<Jid> = creator.into_iter().collect();
                if let Some(message) = self.keep(self.store.message(&chat, &poll)).flatten() {
                    creators.extend(parse_jid(&message.sender));
                    if message.from_me {
                        creators.extend([client.lid(), client.pn()].into_iter().flatten().map(|j| j.to_non_ad()));
                    }
                }
                let voters = [Some(info.source.sender.clone()), info.source.sender_alt.clone()];
                let voters = voters.into_iter().flatten().map(|j| j.to_non_ad()).collect();
                let (app, client) = (self.clone(), client.clone());
                tokio::spawn(async move { app.count_vote(&client, chat, poll, creators, voters, payload, iv, from.ts).await });
            }
            Parsed::Ephemeral(seconds) => {
                self.keep(self.store.set_ephemeral(&chat, seconds));
                self.notice(&chat, &id, from.ts, notice::sentence(&self.name(&from.sender), &[], Change::Ephemeral(seconds)));
            }
        }
    }

    fn on_body(self: &Arc<Self>, id: String, from: Origin, mut body: convert::Body, inbound: &InboundMessage) {
        let status = from.chat == STATUS_CHAT;
        let mentions_me = !from.mine && self.fill(&from.chat, &mut body.detail);
        if body.detail.ephemeral == 0 && !status {
            body.detail.ephemeral = inbound.ephemeral_expiration.unwrap_or(0);
        }
        let row = NewMessage {
            id: id.clone(),
            chat: from.chat.clone(),
            sender: from.sender,
            from_me: from.mine,
            ts: from.ts,
            kind: body.kind,
            text: body.text,
            status: if from.mine { Delivery::Sent } else { Delivery::Delivered },
            starred: false,
            detail: body.detail,
            thumb: body.thumb,
            raw: Some(convert::encode(&inbound.message)),
        };
        let new_chat = !status && self.keep(self.store.chat(&self.me(), &from.chat)).flatten().is_none();
        // A placeholder was already counted as unread when it came in; the message takes its place.
        let count = !from.mine && !status && !self.is_waiting(&from.chat, &id);
        if self.keep(self.store.insert(&row, count, mentions_me)) != Some(true) {
            return;
        }
        self.changed(&from.chat);
        if new_chat {
            let (app, chat) = (self.clone(), from.chat.clone());
            tokio::spawn(async move { app.introduce(&chat).await });
        }
        if from.live && !from.mine && !status {
            self.emit(Out::Arrived { chat: from.chat.clone(), id: id.clone(), mentions_me });
        }
        let size = row.detail.media.as_ref().map(|m| m.size);
        if size.is_some_and(|size| self.policy.read().downloads(row.kind, size)) {
            let app = self.clone();
            tokio::spawn(async move { app.download(from.chat, id, false).await });
        }
    }

    /// Finds the picture of a chat that just appeared, and a group's name.
    async fn introduce(&self, chat: &str) {
        let Ok(client) = self.client() else { return };
        if ChatKind::of(chat) == ChatKind::Group && let Err(error) = self.group(chat).await {
            log::debug!("{error}");
        }
        self.fetch_avatar(&client, chat, false).await;
    }

    fn is_waiting(&self, chat: &str, id: &str) -> bool {
        self.keep(self.store.message(chat, id)).flatten().is_some_and(|m| waiting(&m))
    }

    /// Puts names on a quote and on mentions. True when the message is meant for me: it names me
    /// or, in a group, replies to me.
    pub fn fill(&self, chat: &str, detail: &mut Detail) -> bool {
        let me = self.me();
        let mut mine = false;
        if let Some(quote) = &mut detail.quote {
            quote.sender = self.store.canonical(&quote.sender);
            let original = self.keep(self.store.message(chat, &quote.id)).flatten();
            if let Some(original) = original.filter(|_| quote.sender.is_empty() || quote.text.is_empty()) {
                quote.sender = original.sender;
                (quote.kind, quote.text) = (original.kind, original.text);
            }
            quote.from_me = quote.sender == me;
            quote.sender_name = self.name(&quote.sender);
            mine = quote.from_me && ChatKind::of(chat) == ChatKind::Group;
        }
        for (user, name) in &mut detail.mentions {
            let jid = self.person(user);
            mine |= jid == me;
            *name = self.store.name_of(&jid);
        }
        mine
    }

    /// Mentions carry only the user part, which is a phone number or a hidden id.
    fn person(&self, user: &str) -> String {
        let hidden = format!("{user}@lid");
        let known = self.store.canonical(&hidden);
        if known != hidden || hidden == self.me.read().lid { known } else { format!("{user}@s.whatsapp.net") }
    }

    fn on_undecryptable(&self, lost: &UndecryptableMessage) {
        let info: &MessageInfo = &lost.info;
        if matches!(lost.decrypt_fail_mode, DecryptFailMode::Hide) {
            return;
        }
        let Some(from) = self.origin(&info.source, info.timestamp.as_secs(), false) else { return };
        let (kind, text) = if matches!(lost.unavailable_type, UnavailableType::ViewOnce) {
            (Kind::ViewOnce, String::new())
        } else {
            (Kind::Unsupported, WAITING.to_owned())
        };
        let row = NewMessage {
            id: info.id.to_string(),
            chat: from.chat.clone(),
            sender: from.sender,
            from_me: from.mine,
            ts: from.ts,
            kind,
            text,
            status: if from.mine { Delivery::Sent } else { Delivery::Delivered },
            ..Default::default()
        };
        let count = !from.mine && from.chat != STATUS_CHAT;
        if self.keep(self.store.insert(&row, count, false)) == Some(true) {
            self.changed(&from.chat);
        }
    }

    pub fn notice(&self, chat: &str, id: &str, ts: i64, text: String) {
        let row = NewMessage {
            id: id.to_owned(),
            chat: chat.to_owned(),
            ts,
            kind: Kind::Notice,
            text,
            status: Delivery::Read,
            ..Default::default()
        };
        if self.keep(self.store.insert(&row, false, false)) == Some(true) {
            self.changed(chat);
        }
    }

    // ---- receipts -------------------------------------------------------------------------

    /// The server took a message of mine in, or refused it. For the library both are sent.
    fn on_ack(&self, ack: &ServerAck) {
        let Some(chat) = ack.from.as_ref().map(|from| self.canonical(from)) else { return };
        let moved = match &ack.error {
            Some(code) => {
                log::warn!("the server refused a message: {code}");
                let failed = self.keep(self.store.set_status(&chat, &ack.id, Delivery::Failed)) == Some(true);
                if failed {
                    let why = "WhatsApp did not accept this message. Try again in a moment.".to_owned();
                    self.keep(self.store.update_detail(&chat, &ack.id, |d| d.error = Some(why)));
                }
                failed
            }
            None => ack.timestamp.is_some_and(|at| self.keep(self.store.stamp(&chat, &ack.id, at.as_secs())) == Some(true)),
        };
        if moved {
            self.changed(&chat);
        }
    }

    fn on_receipt(self: &Arc<Self>, receipt: &Receipt, client: Arc<Client>) {
        let source = &receipt.source;
        self.learn(&source.sender, source.sender_alt.as_ref());
        let chat = self.canonical(&source.chat);
        let status = match receipt.r#type {
            ReceiptType::Delivered | ReceiptType::Inactive => Delivery::Delivered,
            ReceiptType::Read => Delivery::Read,
            ReceiptType::Played => Delivery::Played,
            ReceiptType::ReadSelf => {
                // Read on another device. Anything newer than what was read stays unread.
                let newest = self.keep(self.store.page_before(&chat, None, 1)).unwrap_or_default().pop();
                let read = receipt.message_ids.iter().filter_map(|id| self.keep(self.store.message(&chat, id)).flatten());
                let upto = read.map(|m| m.ts).max().unwrap_or(0);
                if newest.is_some_and(|m| m.from_me || m.ts <= upto) {
                    self.keep(self.store.mark_read(&chat));
                    self.emit(Out::Chats);
                }
                return;
            }
            // My other devices only confirm reading in the chat with myself.
            ReceiptType::Sender if chat == self.me() => Delivery::Read,
            _ => return,
        };
        let who = self.canonical(&source.sender);
        let ids: Vec<String> = receipt.message_ids.iter().map(|id| id.to_string()).collect();
        let at = receipt.timestamp.as_secs();
        for id in &ids {
            self.keep(self.store.set_receipt(&chat, id, &who, status, at));
        }
        if ChatKind::of(&chat) != ChatKind::Group {
            for id in &ids {
                self.keep(self.store.set_status(&chat, id, status));
            }
            return self.changed(&chat);
        }
        // A group message counts as delivered or read once everybody has it.
        let (app, jid) = (self.clone(), source.chat.clone());
        tokio::spawn(async move {
            let Ok(routing) = client.groups().routing_info(&jid).await else { return };
            let others = routing.participants.len().saturating_sub(1).max(1);
            for id in &ids {
                let seen = app.keep(app.store.receipts(&chat, id)).unwrap_or_default();
                let reached = [Delivery::Read, Delivery::Delivered].into_iter().find(|want| everyone(&seen, *want, others));
                if let Some(reached) = reached {
                    app.keep(app.store.set_status(&chat, id, reached));
                }
            }
            app.changed(&chat);
        });
    }

    // ---- groups ---------------------------------------------------------------------------

    fn on_group(self: &Arc<Self>, update: &GroupUpdate) {
        let group = self.canonical(&update.group_jid);
        if let Some(actor) = &update.participant {
            self.learn(actor, update.participant_pn.as_ref());
        }
        let actor = update.participant.as_ref().map(|a| self.canonical(a)).unwrap_or_default();
        let jids = |list: &[GroupParticipantInfo]| -> Vec<String> {
            list.iter()
                .map(|p| {
                    self.learn(&p.jid, p.phone_number.as_ref());
                    self.learn(&p.jid, p.lid.as_ref());
                    let jid = self.canonical(&p.jid);
                    if let Some(name) = &p.display_name {
                        self.keep(self.store.set_push_name(&jid, name));
                    }
                    jid
                })
                .collect()
        };
        let alone = |people: &[String]| people == std::slice::from_ref(&actor) || actor.is_empty();
        let mut people = vec![];
        let change = match &*update.action {
            Action::Create { .. } => Change::Created,
            Action::Add { participants, .. } => {
                people = jids(participants);
                if alone(&people) { Change::Joined } else { Change::Added }
            }
            Action::Remove { participants, .. } => {
                people = jids(participants);
                if alone(&people) { Change::Left } else { Change::Removed }
            }
            Action::Promote { participants, .. } => {
                people = jids(participants);
                Change::Promoted
            }
            Action::Demote { participants, .. } => {
                people = jids(participants);
                Change::Demoted
            }
            Action::Subject { subject, .. } => {
                self.keep(self.store.set_chat_name(&group, subject));
                Change::Subject(subject)
            }
            Action::Description { description, .. } => Change::Description { removed: description.as_ref().is_none_or(String::is_empty) },
            Action::Locked { .. } => Change::Locked(true),
            Action::Unlocked => Change::Locked(false),
            Action::Announce => Change::Announce(true),
            Action::NotAnnounce => Change::Announce(false),
            Action::Ephemeral { expiration, .. } => {
                self.keep(self.store.set_ephemeral(&group, *expiration));
                Change::Ephemeral(*expiration)
            }
            Action::RevokeInvite => Change::LinkReset,
            _ => return,
        };
        let name = if actor.is_empty() { String::new() } else { self.name(&actor) };
        let names: Vec<String> = people.iter().map(|p| self.name(p)).collect();
        let at = update.timestamp.as_secs();
        let id = match &update.notification_id {
            Some(id) => format!("notice-{id}-{}", update.action_index),
            None => format!("notice-{at}-{}", update.action_index),
        };
        self.notice(&group, &id, at, notice::sentence(&name, &names, change));
        let app = self.clone();
        tokio::spawn(async move {
            if let Err(error) = app.group(&group).await {
                log::debug!("{error}");
            }
        });
    }

    // ---- calls ----------------------------------------------------------------------------

    fn on_call(self: &Arc<Self>, call: &IncomingCall) {
        let id = call.action.call_id().to_owned();
        let (video, pn, group) = match &call.action {
            CallAction::Offer { is_video, caller_pn, group_jid, .. } => (*is_video, caller_pn.as_ref(), group_jid.as_ref()),
            CallAction::Terminate { .. } => return self.stop_ringing(&id, true),
            CallAction::Reject { .. } => return self.stop_ringing(&id, false),
            _ => return,
        };
        let creator = call.action.call_creator().clone();
        self.learn(&creator, pn);
        let from = self.canonical(&creator);
        if from == self.me() {
            return;
        }
        let chat = group.map(|g| self.canonical(g)).unwrap_or_else(|| from.clone());
        let ts = call.timestamp.map_or_else(now, |t| t.as_secs());
        let entry = CallEntry { id: id.clone(), chat, ts, video, from_me: false, missed: true };
        // Filed as missed until it is answered or declined, so a crash cannot lose it.
        self.keep(self.store.log_call(&entry));
        if call.offline || call.is_stale_offer() {
            return;
        }
        let name = call.notify.clone().filter(|_| self.store.contact(&from).ok().flatten().is_none()).unwrap_or_else(|| self.name(&from));
        let shown = Call::incoming(id.clone(), entry.chat.clone(), name, video);
        let ring = Ring { from: call.from.clone(), creator, entry };
        if self.state.lock().calls.insert(id.clone(), ring).is_some() {
            return;
        }
        self.emit(Out::Call(shown));
        let app = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RING).await;
            app.stop_ringing(&id, true);
        });
    }

    fn stop_ringing(&self, id: &str, missed: bool) {
        let Some(ring) = self.state.lock().calls.remove(id) else { return };
        self.keep(self.store.log_call(&CallEntry { missed, ..ring.entry }));
        self.emit(Out::CallGone(id.to_owned()));
    }

    fn log_missed(&self, from: &Jid, id: &str, ts: i64) {
        if self.state.lock().calls.contains_key(id) {
            return self.stop_ringing(id, true);
        }
        let entry = CallEntry { id: id.to_owned(), chat: self.canonical(from), ts, video: false, from_me: false, missed: true };
        self.keep(self.store.log_call(&entry));
    }
}

/// A stand-in for a message whose keys have not arrived.
fn waiting(m: &Message) -> bool {
    m.kind == Kind::Unsupported && m.text == WAITING
}

/// Whether `others` different people have at least reached `want`. Someone who reads a message
/// has also received it, and a reader may have sent both receipts.
fn everyone(seen: &[(String, Delivery, i64)], want: Delivery, others: usize) -> bool {
    let at = |status: Delivery| seen.iter().filter(|r| r.1 == status).count();
    let read = at(Delivery::Read).max(at(Delivery::Played));
    if want == Delivery::Read { read >= others } else { at(Delivery::Delivered).max(read) >= others }
}

/// The server counts mutes in milliseconds, with -1 for "always".
pub fn mute_end(value: i64) -> i64 {
    match value {
        i64::MIN..0 => i64::MAX,
        v if v > 100_000_000_000 => v / 1000,
        v => v,
    }
}

fn ban_text(reason: &TempBanReason, left: Duration) -> String {
    let why = match reason {
        TempBanReason::SentToTooManyPeople => "messages went to too many people who do not know you",
        TempBanReason::BlockedByUsers => "many people blocked you",
        TempBanReason::CreatedTooManyGroups => "too many groups were created",
        TempBanReason::SentTooManySameMessage => "the same message was sent too often",
        TempBanReason::BroadcastList => "too much was sent to a broadcast list",
        _ => "its rules were broken",
    };
    let hours = left.as_secs().div_ceil(3600);
    let wait = match hours {
        0 => "a while".to_owned(),
        1 => "about an hour".to_owned(),
        2..=48 => format!("about {hours} hours"),
        _ => format!("about {} days", hours.div_ceil(24)),
    };
    format!("WhatsApp has paused this account because {why}. You can use it again in {wait}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutes_become_seconds() {
        assert_eq!(mute_end(-1), i64::MAX);
        assert_eq!(mute_end(1_800_000_000_000), 1_800_000_000);
        assert_eq!(mute_end(1_800_000_000), 1_800_000_000);
        assert_eq!(mute_end(0), 0);
    }

    #[test]
    fn group_ticks_need_everybody() {
        let r = |who: &str, status| (who.to_owned(), status, 1);
        let seen = [r("A", Delivery::Delivered), r("A", Delivery::Read), r("B", Delivery::Delivered)];
        assert!(everyone(&seen, Delivery::Delivered, 2));
        assert!(!everyone(&seen, Delivery::Read, 2));
        assert!(everyone(&seen, Delivery::Read, 1));
        assert!(!everyone(&[], Delivery::Delivered, 1));
    }

    #[test]
    fn bans_say_how_long() {
        let text = ban_text(&TempBanReason::BlockedByUsers, Duration::from_secs(7_000));
        assert!(text.contains("blocked you") && text.contains("about 2 hours"), "{text}");
    }
}
