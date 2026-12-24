//! What each command does. Changes that the phone syncs (pins, archive, mutes, stars) are
//! written to the store first and then sent; changes other people see are sent first.

use whatsapp_rust::privacy_settings::{PrivacyCategory, PrivacyValue};
use whatsapp_rust::{
    ClearChatOptions, GroupCreateOptions, GroupDescription, GroupError, GroupMetadata, GroupParticipantOptions, GroupSubject, IqError, JoinGroupResult, MediaDeletion, PinDuration,
    PollVoteCiphertext, PreviousDescription, ReceiptVisibility,
};

use super::notice::Change;
use super::*;
use crate::store::Flag;
use crate::wa::{GroupChange, MemberChange, card, convert};

/// How many older messages one request asks the phone for.
const OLDER: i32 = 50;

/// The code of an invite, from a full link or as typed.
pub fn invite_code(input: &str) -> Option<String> {
    let input = input.trim();
    let code = match input.split_once("chat.whatsapp.com/") {
        Some((_, rest)) => rest.strip_prefix("invite/").unwrap_or(rest),
        None => input,
    };
    let code = code.split(['?', '#', '/']).next().unwrap_or_default();
    ((16..=32).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        .then(|| code.to_owned())
}

/// Logs a sync that failed; the change stays on this computer.
fn synced<E: std::fmt::Display>(result: std::result::Result<(), E>) {
    if let Err(error) = result {
        log::info!("a change could not be synced to the phone");
        log::debug!("{error}");
    }
}

impl Live {
    pub async fn act(self: &Arc<Self>, command: Command) -> Result<()> {
        let Some(command) = self.act_on_channel(command).await? else { return Ok(()) };
        match command {
            // The loop handles these, because they replace the connection.
            Command::PairWithPhone(_) | Command::Reconnect | Command::Logout | Command::Shutdown => {}
            // Done already, by the way of channels.
            Command::FindChannel(_) | Command::FollowChannel(_) | Command::UnfollowChannel(_) => {}
            Command::Policy(policy) => {
                crate::call::prefer(policy.calls.clone());
                let before = std::mem::replace(&mut *self.policy.write(), policy.clone());
                if before.appear_online != policy.appear_online && let Ok(client) = self.client() {
                    self.show_presence(&client).await;
                }
            }
            Command::Open(chat) => self.open(chat).await?,
            Command::Face { who, group } => self.want_face(who, group),
            Command::Front(on) => {
                if self.front.swap(on, Ordering::Relaxed) != on && let Ok(client) = self.client() {
                    self.show_presence(&client).await;
                    if !on {
                        // Nobody may say when they leave.
                        self.state.lock().online.clear();
                    }
                }
            }
            Command::MarkRead(chat) => self.mark_read(chat).await?,
            Command::MarkUnread(chat) => {
                self.keep(self.store.set_flag(&chat, Flag::MarkedUnread, true));
                self.emit(Out::Chats);
                let Some((client, jid)) = self.phone(&chat) else { return Ok(()) };
                synced(client.chat_actions().mark_chat_as_read(&jid, false, None).await);
            }
            Command::Send { chat, text, quote, mentions, preview } => self.send_text(chat, text, quote, mentions, preview).await?,
            Command::SendMedia { chat, upload, quote } => self.send_media(chat, upload, quote).await?,
            Command::SendPoll { chat, question, options, multiple } => self.send_poll(chat, question, options, multiple).await?,
            Command::SendContact { chat, name, phone } => {
                let mut card = wa::message::ContactMessage::default();
                card.vcard = Some(convert::vcard(&name, &phone));
                card.display_name = Some(name);
                let mut message = wa::Message::default();
                message.contact_message = MessageField::some(card);
                self.send_ready(chat, message, None).await;
            }
            Command::SendLocation { chat, lat, lon, name } => {
                let mut place = wa::message::LocationMessage::default();
                place.degrees_latitude = Some(lat);
                place.degrees_longitude = Some(lon);
                place.name = (!name.is_empty()).then_some(name);
                let mut message = wa::Message::default();
                message.location_message = MessageField::some(place);
                self.send_ready(chat, message, None).await;
            }
            Command::PostStatus(text) => {
                let mut post = wa::message::ExtendedTextMessage::default();
                post.text = Some(text);
                post.text_argb = Some(0xFFFF_FFFF);
                post.background_argb = Some(0xFF1F_6F5C);
                let mut message = wa::Message::default();
                message.extended_text_message = MessageField::some(post);
                self.send_ready(STATUS_CHAT.into(), message, None).await;
            }
            Command::Retry { chat, id } => self.retry(chat, id).await,
            Command::Forward { from, ids, to } => self.forward(from, ids, to).await,
            Command::Edit { chat, id, text, mentions } => {
                if let Err(error) = self.edit(&chat, &id, &text, &mentions).await {
                    self.emit(Out::EditFailed { chat, id, text, mentions });
                    return Err(error);
                }
            }
            Command::Revoke { chat, id } => {
                let Some(message) = self.keep(self.store.message(&chat, &id)).flatten() else { return Ok(()) };
                if message.from_me && message.status <= Delivery::Pending {
                    // It never left this computer.
                    self.discard(self.store.delete_message(&chat, &id));
                } else if chat == STATUS_CHAT {
                    self.recall(&message).await?;
                    self.discard(self.store.revoke(&chat, &id, false));
                } else {
                    let client = self.client()?;
                    let (place, _) = self.locate(&client, &chat, &id).await?;
                    client
                        .revoke_message(&place.reference()?)
                        .await
                        .say("The message could not be deleted for everyone. It may be too old, or you may not be an admin.")?;
                    self.discard(self.store.revoke(&chat, &id, false));
                }
                self.changed(&chat);
            }
            Command::DeleteForMe { chat, id } => {
                let located = match self.client() {
                    Ok(client) => self.locate(&client, &chat, &id).await.ok().map(|l| (client, l)),
                    Err(_) => None,
                };
                self.discard(self.store.delete_message(&chat, &id));
                self.changed(&chat);
                if let Some((client, (place, message))) = located {
                    let when = Some(message.ts);
                    synced(client.chat_actions().delete_message_for_me(&place.reference()?, true, when).await);
                }
            }
            Command::React { chat, id, emoji } => {
                let me = self.me();
                let before = self
                    .keep(self.store.message(&chat, &id))
                    .flatten()
                    .and_then(|m| m.reactions.into_iter().find(|r| r.from_me))
                    .map_or(String::new(), |r| r.emoji);
                self.keep(self.store.react(&chat, &id, &me, &emoji, now()));
                self.emit(Out::Messages(chat.clone()));
                if let Err(error) = self.react(&chat, &id, &emoji).await {
                    self.keep(self.store.react(&chat, &id, &me, &before, now()));
                    self.emit(Out::Messages(chat));
                    return Err(error);
                }
            }
            Command::Star { chat, id, on } => {
                self.keep(self.store.set_starred(&chat, &id, on));
                self.emit(Out::Messages(chat.clone()));
                let Ok(client) = self.client() else { return Ok(()) };
                let (place, _) = self.locate(&client, &chat, &id).await?;
                let target = place.reference()?;
                let actions = client.chat_actions();
                synced(if on { actions.star_message(&target).await } else { actions.unstar_message(&target).await });
            }
            Command::PinMessage { chat, id, on } => {
                let client = self.client()?;
                let (place, _) = self.locate(&client, &chat, &id).await?;
                let target = place.reference()?;
                let sent = if on { client.pin_message(&target, PinDuration::Days7).await } else { client.unpin_message(&target).await };
                sent.say("The message could not be pinned or unpinned. In some groups only admins can do this.")?;
                self.keep(self.store.set_message_pinned(&chat, &id, on));
                self.emit(Out::Messages(chat));
            }
            Command::Vote { chat, id, options } => self.vote(chat, id, options).await?,
            Command::Answer { chat, id, answer } => self.answer(chat, id, answer).await?,
            Command::Typing { chat, activity } => {
                if self.policy.read().send_typing && let (Ok(client), Ok(jid)) = (self.client(), parse_jid(&chat)) {
                    let state = client.chatstate();
                    synced(match activity {
                        Activity::Typing => state.send_composing(&jid).await,
                        Activity::Recording => state.send_recording(&jid).await,
                        Activity::Idle => state.send_paused(&jid).await,
                    });
                }
            }
            Command::Played { chat, id } => {
                let Ok(client) = self.client() else { return Ok(()) };
                let (place, message) = self.locate(&client, &chat, &id).await?;
                if !message.from_me {
                    let seen = self.visibility();
                    synced(client.mark_as_played_with_visibility(&place.chat, place.sender.as_ref(), &[&id], seen).await);
                }
            }
            Command::PinChat { chat, on } => {
                self.keep(self.store.set_pinned(&chat, if on { now() } else { 0 }));
                self.emit(Out::Chats);
                let Some((client, jid)) = self.phone(&chat) else { return Ok(()) };
                let actions = client.chat_actions();
                synced(if on { actions.pin_chat(&jid).await } else { actions.unpin_chat(&jid).await });
            }
            Command::Archive { chat, on } => {
                self.keep(self.store.set_flag(&chat, Flag::Archived, on));
                self.emit(Out::Chats);
                let Some((client, jid)) = self.phone(&chat) else { return Ok(()) };
                let actions = client.chat_actions();
                synced(if on { actions.archive_chat(&jid, None).await } else { actions.unarchive_chat(&jid, None).await });
            }
            Command::Mute { chat, until } => {
                self.keep(self.store.set_muted(&chat, until));
                self.emit(Out::Chats);
                let Some((client, jid)) = self.phone(&chat) else { return Ok(()) };
                let actions = client.chat_actions();
                synced(match until {
                    i64::MAX => actions.mute_chat(&jid).await,
                    until if until > now() => actions.mute_chat_until(&jid, until.saturating_mul(1000)).await,
                    _ => actions.unmute_chat(&jid).await,
                });
            }
            Command::Clear { chat } => {
                self.discard(self.store.clear_chat(&chat, true));
                self.changed(&chat);
                let Some((client, jid)) = self.phone(&chat) else { return Ok(()) };
                synced(client.chat_actions().clear_chat_with_options(&jid, ClearChatOptions::default().with_media(MediaDeletion::Delete), None).await);
            }
            Command::DeleteChat { chat } => {
                self.discard(self.store.delete_chat(&chat));
                self.changed(&chat);
                let Some((client, jid)) = self.phone(&chat) else { return Ok(()) };
                synced(client.chat_actions().delete_chat(&jid, true, None).await);
            }
            Command::Ephemeral { chat, seconds } => {
                let (client, jid) = (self.client()?, parse_jid(&chat)?);
                const REFUSED: &str = "The timer could not be changed. In some groups only admins can do this.";
                if jid.is_group() {
                    client.groups().set_ephemeral(&jid, seconds).await.say(REFUSED)?;
                } else {
                    client.set_chat_disappearing_timer(jid, seconds).await.say(REFUSED)?;
                    // Groups are told by the server; here nobody else will say it.
                    self.notice(&chat, &self.new_id(), now(), notice::sentence("You", &[], Change::Ephemeral(seconds)));
                }
                self.keep(self.store.set_ephemeral(&chat, seconds));
                self.changed(&chat);
            }
            Command::Download { chat, id } => self.download(chat, id, true).await,
            Command::Older(chat) => self.older(chat).await,
            Command::Group(group) => self.group(&group).await?,
            Command::ChangeGroup { group, change } => self.change_group(&group, change).await?,
            Command::CreateGroup { subject, members } => self.create_group(subject, members).await?,
            Command::LeaveGroup(group) => {
                let (client, jid) = (self.client()?, parse_jid(&group)?);
                client.groups().leave(&jid).await.say("You could not leave the group. Try again in a moment.")?;
                self.emit(Out::Group(GroupInfo { jid: group.clone(), subject: self.store.name_of(&group), left: true, ..Default::default() }));
                self.changed(&group);
            }
            Command::InviteLink { group, reset } => {
                let (client, jid) = (self.client()?, parse_jid(&group)?);
                let link = client.groups().get_invite_link(&jid, reset).await.say("Only admins can see or reset the invite link of this group.")?;
                let link = if link.contains("://") { link } else { format!("https://chat.whatsapp.com/{link}") };
                self.emit(Out::InviteLink { group, link });
            }
            Command::JoinGroup(input) => {
                let code = invite_code(&input).ok_or_else(|| anyhow!("That is not a group invite. Paste the whole link, starting with https://chat.whatsapp.com."))?;
                let joined = self
                    .client()?
                    .groups()
                    .join_with_invite_code(&code)
                    .await
                    .say("This invite does not work. It may have been reset, or the group may be full. Ask for a new link.")?;
                match joined {
                    JoinGroupResult::Joined(jid) => {
                        let jid = bare(&jid.to_string());
                        self.group(&jid).await?;
                        self.emit(Out::OpenChat(jid));
                    }
                    _ => self.emit(Out::Notice("The admins have been asked to let you in.".into())),
                }
            }
            Command::Block { jid, on } => {
                let (client, person) = (self.client()?, parse_jid(&jid)?);
                let blocking = client.blocking();
                let result = if on { blocking.block(&person).await } else { blocking.unblock(&person).await };
                result.say("This person could not be blocked or unblocked. Try again in a moment.")?;
                let mut blocked = self.keep(self.store.blocked()).unwrap_or_default();
                blocked.retain(|b| *b != jid);
                if on {
                    blocked.push(jid);
                }
                self.keep(self.store.set_blocked(&blocked));
                self.emit(Out::Chats);
            }
            Command::FindNumber(query) => {
                let digits: String = query.chars().filter(char::is_ascii_digit).collect();
                let jid = if (7..=15).contains(&digits.len()) {
                    let found = self.client()?.contacts().is_on_whatsapp(&[Jid::pn(digits.as_str())]).await;
                    let found = found.say("The number could not be looked up. Try again in a moment.")?;
                    found.into_iter().find(|f| f.is_registered).map(|f| {
                        let pn = f.pn_jid.unwrap_or(f.jid);
                        self.learn(&pn, f.lid.as_ref());
                        self.canonical(&pn)
                    })
                } else {
                    None
                };
                self.emit(Out::Number { query, jid });
            }
            Command::SetName(name) => {
                let name = name.trim().to_owned();
                if name.is_empty() {
                    return Err(anyhow!("Your name cannot be empty."));
                }
                let _ = self.client()?.profile().set_push_name(&name).await.say("Your name could not be changed. Try again in a moment.")?;
                self.renamed(name);
            }
            Command::SetAbout(about) => {
                self.client()?.profile().set_status_text(&about).await.say("Your about text could not be changed. Try again in a moment.")?;
                self.keep(self.store.set_about(&self.me(), &about));
                self.emit(Out::Me(self.me.read().clone()));
            }
            Command::SetPhoto(path) => {
                const REFUSED: &str = "Your photo could not be changed. Try again in a moment.";
                let client = self.client()?;
                match path {
                    Some(path) => {
                        let jpeg = tokio::task::spawn_blocking(move || media::square(&path)).await.say(REFUSED)??;
                        client.profile().set_profile_picture(jpeg).await.say(REFUSED)?;
                    }
                    None => {
                        client.profile().remove_profile_picture().await.say(REFUSED)?;
                    }
                }
                let me = self.me();
                self.renew_face(&client, &me).await;
                self.open_face(&client, &me).await;
                self.emit(Out::Me(self.me.read().clone()));
            }
            Command::LoadPrivacy => {
                let answer = self.client()?.fetch_privacy_settings().await.say("Your privacy settings could not be loaded. Try again in a moment.")?;
                let list = answer.settings.iter().map(|s| (s.category.as_str().to_owned(), s.value.as_str().to_owned())).collect();
                self.emit(Out::Privacy(list));
            }
            Command::SetPrivacy { category, value } => {
                self.client()?
                    .set_privacy_setting(PrivacyCategory::from(category.as_str()), PrivacyValue::from(value.as_str()))
                    .await
                    .say("The privacy setting could not be changed. Try again in a moment.")?;
                Box::pin(self.act(Command::LoadPrivacy)).await?;
            }
            Command::Call { chat, video } => self.place_call(chat, video).await?,
            Command::AnswerCall { id, video } => self.answer_call(id, video).await?,
            Command::RejectCall(id) | Command::HangUp(id) => self.end_call(id).await?,
            Command::MuteCall { id, on } => self.mute_call(id, on).await?,
            Command::CameraCall { id, on } => self.camera_call(id, on).await?,
        }
        Ok(())
    }

    /// For changes that are already made here and only need to reach the phone: nothing to do
    /// while offline.
    fn phone(&self, chat: &str) -> Option<(Arc<Client>, Jid)> {
        self.client().ok().zip(parse_jid(chat).ok())
    }

    pub fn renamed(&self, name: String) {
        self.keep(self.store.set("me_name", &name));
        let me = {
            let mut me = self.me.write();
            me.name = name;
            me.clone()
        };
        self.emit(Out::Me(me));
    }

    // ---- reading --------------------------------------------------------------------------

    async fn open(self: &Arc<Self>, chat: String) -> Result<()> {
        self.state.lock().open = Some(chat.clone());
        let Ok(client) = self.client() else { return Ok(()) };
        let jid = parse_jid(&chat)?;
        let (app, asks, who) = (self.clone(), client.clone(), chat.clone());
        tokio::spawn(async move { app.open_face(&asks, &who).await });
        match ChatKind::of(&chat) {
            ChatKind::Direct if chat != self.me() => {
                follow(&client, &jid).await;
                let known = self.state.lock().abouts.contains(&chat);
                if !known && let Ok(found) = client.contacts().get_user_info(std::slice::from_ref(&jid)).await {
                    for about in found.into_values().filter_map(|i| i.status) {
                        self.keep(self.store.set_about(&chat, &about));
                    }
                    self.state.lock().abouts.insert(chat);
                    self.emit(Out::Chats);
                }
            }
            ChatKind::Group => {
                // A group that was left can still be read; its members cannot.
                if let Err(error) = self.group(&chat).await {
                    log::debug!("{error}");
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn visibility(&self) -> ReceiptVisibility {
        if self.policy.read().send_read { ReceiptVisibility::AccountPrivacy } else { ReceiptVisibility::SelfOnly }
    }

    async fn mark_read(&self, chat: String) -> Result<()> {
        let by_hand = self.keep(self.store.chat(&self.me(), &chat)).flatten().is_some_and(|c| c.marked_unread);
        let unread = self.keep(self.store.mark_read(&chat)).unwrap_or_default();
        if unread.is_empty() && !by_hand {
            return Ok(());
        }
        self.emit(Out::Chats);
        let reads: Vec<_> = unread.into_iter().filter(|(id, _)| !channels::is_nameless(id)).map(|(id, sender)| (chat.clone(), id, sender)).collect();
        let Ok(client) = self.client() else {
            self.state.lock().reads.extend(reads);
            return Ok(());
        };
        self.send_reads(&client, reads).await;
        if by_hand {
            synced(client.chat_actions().mark_chat_as_read(&parse_jid(&chat)?, true, None).await);
        }
        Ok(())
    }

    /// One receipt per chat and sender, because the server wants each person's messages apart.
    pub async fn send_reads(&self, client: &Client, reads: Vec<(String, String, String)>) {
        let mut groups: Vec<((String, Option<String>), Vec<String>)> = Vec::new();
        for (chat, id, sender) in reads {
            let person = (ChatKind::of(&chat) == ChatKind::Group || chat == STATUS_CHAT).then_some(sender);
            let key = (chat, person);
            match groups.iter_mut().find(|(k, _)| *k == key) {
                Some((_, ids)) => ids.push(id),
                None => groups.push((key, vec![id])),
            }
        }
        let seen = self.visibility();
        for ((chat, person), ids) in groups {
            let Ok(jid) = parse_jid(&chat) else { continue };
            let sender = match &person {
                Some(person) => match self.wire_person(client, &jid, person).await {
                    Ok(sender) => Some(sender),
                    Err(_) => continue,
                },
                None => None,
            };
            let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
            if let Err(error) = client.mark_as_read_with_visibility(&jid, sender.as_ref(), &ids, seen).await {
                log::debug!("a read receipt was not sent: {error}");
            }
        }
    }

    async fn older(self: &Arc<Self>, chat: String) {
        let nothing = Out::Older { chat: chat.clone(), found: false };
        let Some((id, from_me, ts)) = self.keep(self.store.oldest(&chat)).flatten() else { return self.emit(nothing) };
        // A chat opened right after the start asks before there is a connection.
        for _ in 0..30 {
            if self.is_online() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let (Ok(client), Ok(jid)) = (self.client(), parse_jid(&chat)) else { return self.emit(nothing) };
        let serial = {
            let mut state = self.state.lock();
            state.serial += 1;
            let serial = state.serial;
            state.older.insert(chat.clone(), serial);
            serial
        };
        // The argument is named for milliseconds, but the phone reads it as seconds.
        let asked = client.fetch_message_history(&jid, &id, from_me, ts, OLDER).await;
        // Whoever holds on to it keeps the session open, which then cannot be deleted by logging out.
        drop(client);
        if let Err(error) = asked {
            log::debug!("older messages were not requested: {error}");
        } else {
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
        let mut state = self.state.lock();
        if state.older.get(&chat) == Some(&serial) {
            state.older.remove(&chat);
            self.emit(nothing);
        }
    }

    // ---- messages -------------------------------------------------------------------------

    async fn react(&self, chat: &str, id: &str, emoji: &str) -> Result<()> {
        let client = self.client()?;
        let (place, _) = self.locate(&client, chat, id).await?;
        client.send_reaction(&place.reference()?, emoji).await.say("Your reaction could not be sent. Try again in a moment.")?;
        Ok(())
    }

    async fn edit(&self, chat: &str, id: &str, text: &str, mentions: &[String]) -> Result<()> {
        let client = self.client()?;
        let (place, message) = self.locate(&client, chat, id).await?;
        let raw = self.keep(self.store.raw(chat, id)).flatten().and_then(|r| convert::decode(&r));
        // People who were named before keep the id the message gave them, which may be a hidden one.
        let before = raw.as_ref().and_then(|r| r.context_info()).map(|c| c.mentioned_jid.clone()).unwrap_or_default();
        let mentioned: Vec<String> = mentions.iter().map(|m| before.iter().find(|b| user_of(b) == user_of(m)).unwrap_or(m).clone()).collect();
        let mut content = if message.kind == Kind::Text {
            wa::Message::text(text.to_owned())
        } else {
            raw.and_then(|r| r.media_with_caption(text)).ok_or_else(|| anyhow!("Only text and captions can be edited."))?
        };
        if !mentioned.is_empty() {
            let mut context = wa::ContextInfo::default();
            convert::name_people(&mut context, &mentioned);
            if message.kind == Kind::Text {
                content = wa::Message::text_with_context(text.to_owned(), context);
            } else {
                content.set_context_info(context);
            }
        }
        client
            .edit_message(EditRequest::new(place.reference()?, content))
            .await
            .say("The message could not be edited. This is only possible for 15 minutes after sending.")?;
        self.keep(self.store.edit(chat, id, text, now()));
        let known = message.detail.mentions;
        let name = |jid: &String| known.iter().find(|(user, name)| user == user_of(jid) && !name.is_empty()).map_or_else(|| self.store.name_of(jid), |(_, name)| name.clone());
        let named = mentions.iter().map(|jid| (user_of(jid).to_owned(), name(jid))).collect();
        self.keep(self.store.update_detail(chat, id, |d| d.mentions = named));
        self.changed(chat);
        Ok(())
    }

    async fn forward(self: &Arc<Self>, from: String, ids: Vec<String>, to: Vec<String>) {
        let mut skipped = 0;
        for id in &ids {
            let Some(source) = self.keep(self.store.message(&from, id)).flatten().filter(|m| !m.deleted) else { continue };
            let raw = self.keep(self.store.raw(&from, id)).flatten().and_then(|r| convert::decode(&r));
            let message = match (source.kind, raw) {
                (Kind::Poll | Kind::Event | Kind::Call | Kind::Notice | Kind::ViewOnce | Kind::Unsupported, _) => None,
                // Only businesses may send buttons. What was said goes on without them.
                (Kind::Text, Some(_)) if source.detail.card.is_some() => Some(wa::Message::text(source.text.clone())),
                (_, Some(raw)) if source.detail.card.is_some() => card::with_file(raw.into_base_message()).media_with_caption(&source.text),
                // The stored text is the edited one, the raw message is not.
                (Kind::Text, None) => Some(wa::Message::text(source.text.clone())),
                (Kind::Text, Some(_)) if source.edited => Some(wa::Message::text(source.text.clone())),
                (_, Some(raw)) if source.edited => raw.media_with_caption(&source.text),
                (_, raw) => raw,
            };
            let Some(message) = message else {
                skipped += 1;
                continue;
            };
            let (source, message) = if source.is_post() {
                match self.take_along(source, message).await {
                    Ok(ready) => ready,
                    Err(error) => {
                        self.emit(Out::Error(error.to_string()));
                        continue;
                    }
                }
            } else {
                (source, message)
            };
            for chat in &to {
                let (app, chat, message, source) = (self.clone(), chat.clone(), message.prepare_for_forward(), source.clone());
                app.send_ready(chat, message, Some(&source)).await;
            }
        }
        if skipped > 0 {
            self.emit(Out::Notice("Some messages, such as polls and calls, cannot be forwarded and were left out.".into()));
        }
    }

    /// The secret that locks a poll's votes, from the message that created it.
    pub(super) fn poll_secret(&self, chat: &str, id: &str) -> Option<MessageSecret> {
        let message = convert::decode(&self.keep(self.store.raw(chat, id)).flatten()?)?;
        let own = |m: &wa::Message| m.message_context_info.as_option().and_then(|c| c.message_secret.clone());
        MessageSecret::try_from(own(&message).or_else(|| own(message.get_base_message()))?).ok()
    }

    async fn vote(&self, chat: String, id: String, options: Vec<String>) -> Result<()> {
        const REFUSED: &str = "Your vote could not be sent. Try again in a moment.";
        let client = self.client()?;
        let (place, message) = self.locate(&client, &chat, &id).await?;
        let secret = self.poll_secret(&chat, &id).ok_or_else(|| anyhow!("This poll arrived without its key. Vote on your phone instead."))?;
        let creator = self.wire_person(&client, &place.chat, &message.sender).await?;
        let poll = PollRef::new(place.reference()?, &creator, &secret).say(REFUSED)?;
        client.polls().vote(&poll, &options).await.say(REFUSED)?;
        self.keep(self.store.vote(&chat, &id, &self.me(), &options, now()));
        self.emit(Out::Messages(chat));
        Ok(())
    }

    /// Opens somebody's vote. The creator and voter may be known to the poll by their number or
    /// by their hidden id, and the lock only opens with the right one.
    pub async fn count_vote(&self, client: &Client, chat: String, id: String, creators: Vec<Jid>, voters: Vec<Jid>, payload: Vec<u8>, iv: Vec<u8>, ts: i64) {
        let Some((secret, poll)) = self
            .poll_secret(&chat, &id)
            .zip(self.keep(self.store.message(&chat, &id)).flatten().and_then(|m| m.detail.poll))
        else {
            return;
        };
        let (Ok(jid), Ok(message)) = (parse_jid(&chat), MessageId::new(&id)) else { return };
        for creator in &creators {
            for voter in &voters {
                let Ok(target) = MessageRef::new(&jid, message.clone(), Some(creator), false) else { continue };
                let Ok(target) = PollRef::new(target, creator, &secret) else { continue };
                let vote = PollVoteCiphertext { enc_payload: &payload, enc_iv: &iv };
                if let Ok(hashes) = client.polls().decrypt_vote(vote, &target, voter).await {
                    let options = picked(&poll.options, &hashes);
                    self.keep(self.store.vote(&chat, &id, &self.canonical(voter), &options, ts));
                    return self.emit(Out::Messages(chat));
                }
            }
        }
        log::debug!("a poll vote could not be opened");
    }

    // ---- groups ---------------------------------------------------------------------------

    pub async fn group(&self, group: &str) -> Result<()> {
        let (client, jid) = (self.client()?, parse_jid(group)?);
        let answer = client.groups().fetch_metadata(&jid).await;
        // The server tells members only.
        if matches!(answer, Err(GroupError::Iq(IqError::ServerError { code: 403 | 404, .. }))) {
            self.emit(Out::Group(GroupInfo { jid: group.to_owned(), subject: self.store.name_of(group), left: true, ..Default::default() }));
        }
        self.show_group(group, answer.say("The group's details could not be loaded. You may no longer be a member.")?);
        Ok(())
    }

    fn show_group(&self, group: &str, meta: GroupMetadata) {
        let me = self.me();
        let mut members: Vec<Member> = meta
            .participants
            .iter()
            .map(|p| {
                self.learn(&p.jid, p.phone_number.as_ref());
                self.learn(&p.jid, p.lid.as_ref());
                let jid = self.canonical(&p.jid);
                Member { name: self.name(&jid), admin: p.is_admin(), owner: p.is_super_admin(), me: jid == me, jid }
            })
            .collect();
        members.sort_by_cached_key(|m| (!m.me, !m.owner, !m.admin, m.name.to_lowercase()));
        let info = GroupInfo {
            jid: group.to_owned(),
            subject: meta.subject.unwrap_or_default(),
            description: meta.description.unwrap_or_default(),
            created: meta.creation_time.unwrap_or(0) as i64,
            i_am_admin: members.iter().any(|m| m.me && (m.admin || m.owner)),
            members,
            announce: meta.is_announcement,
            locked: meta.is_locked,
            ephemeral: meta.ephemeral.and_then(|e| e.expiration).unwrap_or(0),
            left: false,
        };
        if !info.subject.is_empty() {
            self.keep(self.store.set_chat_name(group, &info.subject));
        }
        self.keep(self.store.set_ephemeral(group, info.ephemeral));
        self.emit(Out::Group(info));
        self.emit(Out::Chats);
    }

    async fn change_group(self: &Arc<Self>, group: &str, change: GroupChange) -> Result<()> {
        const REFUSED: &str = "The group could not be changed. Check that you are still an admin and try again.";
        let (client, jid) = (self.client()?, parse_jid(group)?);
        let groups = client.groups();
        match change {
            GroupChange::Subject(subject) => {
                let subject = GroupSubject::new(subject.trim()).say("That group name is too long. Use at most 100 characters.")?;
                groups.set_subject(&jid, subject).await.say(REFUSED)?;
            }
            GroupChange::Description(text) => {
                let text = text.trim();
                let new = if text.is_empty() {
                    None
                } else {
                    Some(GroupDescription::new(text).say("That description is too long. Shorten it and try again.")?)
                };
                groups.set_description(&jid, new, PreviousDescription::Resolve).await.say(REFUSED)?;
            }
            GroupChange::Announce(on) => groups.set_announce(&jid, on).await.say(REFUSED)?,
            GroupChange::Locked(on) => groups.set_locked(&jid, on).await.say(REFUSED)?,
            GroupChange::Members(change, people) => {
                let mut wire = Vec::new();
                for person in &people {
                    wire.push(match change {
                        // Newcomers are not in the group yet, so their number is what counts.
                        MemberChange::Add => parse_jid(person)?,
                        _ => self.wire_person(&client, &jid, person).await?,
                    });
                }
                let answers = match change {
                    MemberChange::Add => groups.add_participants(&jid, &wire).await,
                    MemberChange::Remove => groups.remove_participants(&jid, &wire).await,
                    MemberChange::Promote => groups.promote_participants(&jid, &wire).await,
                    MemberChange::Demote => groups.demote_participants(&jid, &wire).await,
                }
                .say(REFUSED)?;
                let failed: Vec<String> = answers
                    .iter()
                    .filter(|a| a.error.is_some())
                    .map(|a| self.name(&self.canonical(a.phone_number.as_ref().unwrap_or(&a.jid))))
                    .collect();
                if !failed.is_empty() {
                    let what = if change == MemberChange::Add {
                        "could not be added. Their privacy settings may only allow an invite link"
                    } else {
                        "could not be changed"
                    };
                    self.emit(Out::Error(format!("{} {what}.", failed.join(", "))));
                }
            }
            GroupChange::Photo(path) => {
                let jpeg = tokio::task::spawn_blocking(move || media::square(&path)).await.say(REFUSED)??;
                groups.set_profile_picture(&jid, jpeg).await.say(REFUSED)?;
                self.renew_face(&client, group).await;
                self.open_face(&client, group).await;
            }
        }
        self.group(group).await
    }

    async fn create_group(&self, subject: String, members: Vec<String>) -> Result<()> {
        let client = self.client()?;
        let name = GroupSubject::new(subject.trim()).say("That group name is too long. Use at most 100 characters.")?;
        if name.as_str().is_empty() {
            return Err(anyhow!("Give the group a name first."));
        }
        let people = members.iter().filter_map(|m| parse_jid(m).ok()).map(GroupParticipantOptions::new).collect::<Vec<_>>();
        let options: GroupCreateOptions = GroupCreateOptions::builder().subject(name.as_str().to_owned()).participants(people).build();
        let made = client.groups().create_group(options).await.say("The group could not be created. Try again in a moment.")?;
        let jid = bare(&made.metadata.id.to_string());
        self.keep(self.store.batch(|tx| tx.ensure_chat(&jid, now())));
        self.show_group(&jid, made.metadata);
        self.emit(Out::OpenChat(jid));
        Ok(())
    }

    pub async fn load_blocked(&self, client: &Client) {
        match client.blocking().get_blocklist().await {
            Ok(list) => {
                let list: Vec<String> = list.iter().map(|b| self.canonical(&b.jid)).collect();
                self.keep(self.store.set_blocked(&list));
            }
            Err(error) => log::debug!("the block list could not be loaded: {error}"),
        }
    }
}

/// The options a vote names by the hash of their text.
pub fn picked(options: &[String], hashes: &[Vec<u8>]) -> Vec<String> {
    use sha2::{Digest, Sha256};
    options.iter().filter(|o| hashes.iter().any(|h| h.as_slice() == &Sha256::digest(o.as_bytes())[..])).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_are_read_from_links_and_codes() {
        let code = "AbCdEfGhIjKlMnOpQrStUv";
        for input in [
            code.to_owned(),
            format!("https://chat.whatsapp.com/{code}"),
            format!("  chat.whatsapp.com/invite/{code}?mode=x "),
            format!("https://chat.whatsapp.com/{code}/"),
        ] {
            assert_eq!(invite_code(&input).as_deref(), Some(code), "{input}");
        }
        for input in ["", "hello", "https://example.com/AbCdEfGhIjKlMnOpQrStUv", "https://chat.whatsapp.com/"] {
            assert_eq!(invite_code(input), None, "{input}");
        }
    }

    #[test]
    fn votes_are_matched_by_hash() {
        use sha2::{Digest, Sha256};
        let options = ["Yes".to_owned(), "No".to_owned()];
        assert_eq!(picked(&options, &[Sha256::digest(b"No").to_vec(), vec![1]]), ["No"]);
        assert!(picked(&options, &[]).is_empty());
    }
}
