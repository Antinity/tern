//! Sending. Every outgoing message is first a pending row in the store, complete with the
//! message as it will go out; [`Live::deliver`] is the only way from there to the server. The
//! same path therefore serves first attempts, retries, and what was written while offline.

use whatsapp_rust::UploadOptions;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::types::message::AddressingMode;
use whatsapp_rust::StatusSendOptions;

use super::*;
use crate::store::NewMessage;
use crate::wa::{Unfiled, Upload, card, convert};

/// Messages that could not be sent for this long are left for the person to send again.
pub const FRESH: i64 = 86_400;

/// Where a stored message lives, in the form the server knows it by.
pub struct Place {
    pub chat: Jid,
    pub sender: Option<Jid>,
    id: MessageId,
    mine: bool,
}

impl Place {
    pub fn reference(&self) -> Result<MessageRef<'_>> {
        MessageRef::new(&self.chat, self.id.clone(), self.sender.as_ref(), self.mine)
            .say("This message cannot be changed because its sender is unknown.")
    }
}

impl Live {
    /// The JID to name a person by in `chat`: groups that hide phone numbers only know people by
    /// their hidden id.
    pub async fn wire_person(&self, client: &Client, chat: &Jid, person: &str) -> Result<Jid> {
        let jid = parse_jid(person)?;
        if !chat.is_group() || !jid.is_pn() {
            return Ok(jid);
        }
        let hidden = client.groups().routing_info(chat).await.is_ok_and(|g| g.addressing_mode == AddressingMode::Lid);
        if hidden {
            if person == self.me() && let Some(lid) = client.lid() {
                return Ok(lid.to_non_ad());
            }
            if let Ok(Some(entry)) = client.get_lid_pn_entry(&jid).await {
                return Ok(Jid::lid(&*entry.lid));
            }
        }
        Ok(jid)
    }

    pub async fn locate(&self, client: &Client, chat: &str, id: &str) -> Result<(Place, Message)> {
        let message = self
            .keep(self.store.message(chat, id))
            .flatten()
            .ok_or_else(|| anyhow!("This message is no longer here."))?;
        let jid = parse_jid(chat)?;
        let sender = if jid.is_group() || chat == STATUS_CHAT {
            Some(self.wire_person(client, &jid, &message.sender).await?)
        } else {
            None
        };
        let id = MessageId::new(id).say("This message cannot be changed from this computer. Try it on your phone.")?;
        Ok((Place { chat: jid, sender, id, mine: message.from_me }, message))
    }

    /// A message id the server accepts, also without a connection.
    pub fn new_id(&self) -> String {
        match self.client.read().as_ref() {
            Some(client) => client.generate_message_id().as_str().to_owned(),
            None => format!("3EB0{}", crate::settings::hex(&rand::random::<[u8; 9]>()).to_uppercase()),
        }
    }

    fn ephemeral(&self, chat: &str) -> u32 {
        self.keep(self.store.chat(&self.me(), chat)).flatten().map_or(0, |c| c.ephemeral)
    }

    /// The reply part of a row and of the message that goes out.
    fn context(&self, chat: &str, quote: Option<&str>, mentions: &[String], ephemeral: u32) -> (Option<Quote>, Option<wa::ContextInfo>) {
        // An answer to a status update goes to its author, but quotes a message of the status chat.
        let find = |chat: &str| quote.and_then(|id| self.keep(self.store.message(chat, id)).flatten());
        let quoted = find(chat).or_else(|| find(STATUS_CHAT));
        let raw = quoted.as_ref().and_then(|m| self.keep(self.store.raw(&m.chat, &m.id)).flatten()).and_then(|r| convert::decode(&r));
        let row = quoted.as_ref().map(|m| Quote {
            id: m.id.clone(),
            sender: m.sender.clone(),
            sender_name: m.sender_name.clone(),
            from_me: m.from_me,
            kind: m.kind,
            text: m.text.clone(),
        });
        (row, convert::outgoing_context(quoted.as_ref().map(|m| (m, raw)), mentions, ephemeral))
    }

    /// Files a row as pending and shows it.
    fn file(&self, chat: &str, id: &str, kind: Kind, text: String, detail: Detail, thumb: Option<Vec<u8>>, raw: Option<&wa::Message>) {
        let row = NewMessage {
            id: id.to_owned(),
            chat: chat.to_owned(),
            sender: self.me(),
            from_me: true,
            ts: now(),
            kind,
            text,
            status: Delivery::Pending,
            starred: false,
            detail,
            thumb,
            raw: raw.map(convert::encode),
        };
        self.keep(self.store.insert(&row, false, false));
        self.changed(chat);
    }

    pub async fn send_text(self: &Arc<Self>, chat: String, text: String, quote: Option<String>, mentions: Vec<String>, preview: bool) -> Result<()> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let link = preview.then(|| convert::first_url(&text)).flatten();
        let (chat, id) = self.file_text(chat, text, quote, mentions);
        self.deliver(chat, id, link).await;
        Ok(())
    }

    /// Puts a text into the archive as it will go out, and says where it is there.
    fn file_text(&self, chat: String, text: String, quote: Option<String>, mentions: Vec<String>) -> (String, String) {
        // The number behind a hidden id may have been learned since the chat was opened.
        let chat = self.store.canonical(&chat);
        let ephemeral = self.ephemeral(&chat);
        let (quote, context) = self.context(&chat, quote.as_deref(), &mentions, ephemeral);
        let detail = Detail {
            quote,
            ephemeral,
            mentions: mentions.iter().map(|j| (user_of(j).to_owned(), self.store.name_of(j))).collect(),
            ..Default::default()
        };
        let message = match context {
            Some(context) => wa::Message::text_with_context(text.clone(), context),
            None => wa::Message::text(text.clone()),
        };
        let id = self.new_id();
        self.file(&chat, &id, Kind::Text, text, detail, None, Some(&message));
        (chat, id)
    }

    /// A message that was planned for a time long ago, because Tern was not running then. It is not sent out of the
    /// blue either, and stands in the chat beside its button to send it again.
    pub fn came_too_late(&self, due: Scheduled) {
        let why = "This was planned for a time when Tern was not running. Send it again if it still matters.".to_owned();
        let (chat, id) = self.file_text(due.chat, due.text, due.quote, due.mentions);
        self.keep(self.store.set_status(&chat, &id, Delivery::Failed));
        self.keep(self.store.update_detail(&chat, &id, |d| d.error = Some(why)));
        self.changed(&chat);
    }

    /// Presses a button of a business message: what is sent for it is made from the original.
    pub async fn answer(self: &Arc<Self>, chat: String, to: String, answer: usize) -> Result<()> {
        let raw = self.keep(self.store.raw(&chat, &to)).flatten().and_then(|r| convert::decode(&r));
        let known = raw.and_then(|m| card::answers(&m).into_iter().nth(answer));
        let (label, mut message) = known.ok_or_else(|| anyhow!("This button cannot be used here any more. Press it on your phone."))?;
        let chat = self.store.canonical(&chat);
        let ephemeral = self.ephemeral(&chat);
        let (quote, context) = self.context(&chat, Some(&to), &[], ephemeral);
        if let Some(context) = context {
            message.set_context_info(context);
        }
        let id = self.new_id();
        self.file(&chat, &id, Kind::Text, label, Detail { quote, ephemeral, ..Default::default() }, None, Some(&message));
        self.deliver(chat, id, None).await;
        Ok(())
    }

    pub async fn send_media(self: &Arc<Self>, chat: String, upload: Upload, quote: Option<String>) -> Result<()> {
        // From here on it is nowhere but in this task, until it has its row.
        let unfiled = Unfiled::new();
        let chat = self.store.canonical(&chat);
        let id = self.new_id();
        let source = upload.source().map(|p| p.to_string_lossy().into_owned());
        let prepared = {
            let _turn = self.prepare.lock().await;
            let (dir, name) = (self.paths.media(), id.clone());
            tokio::task::spawn_blocking(move || media::prepare(upload, &dir, &name))
                .await
                .say("The file could not be read.")??
        };
        if chat == STATUS_CHAT && !matches!(prepared.kind, Kind::Image | Kind::Video) {
            self.discard(Ok(prepared.media.path.into_iter().collect()));
            return Err(anyhow!("Only photos and MP4 videos can be a status."));
        }
        let ephemeral = self.ephemeral(&chat);
        let (quote, context) = self.context(&chat, quote.as_deref(), &[], ephemeral);
        let message = file_message(&prepared, context);
        if prepared.kind == Kind::Sticker && let Some(path) = &prepared.media.path {
            self.keep(self.store.use_sticker(path));
        }
        // What can be opened once is not told here either, only what kind of thing it was.
        let (kind, text) = if prepared.once { (Kind::ViewOnce, String::new()) } else { (prepared.kind, prepared.caption) };
        let detail = Detail { media: Some(prepared.media), quote, ephemeral, ..Default::default() };
        self.file(&chat, &id, kind, text, detail, prepared.thumb, Some(&message));
        drop(unfiled);
        // A picture from the clipboard or a GIF was written to a file to get here, and that one is done with.
        self.discard(Ok(source.into_iter().collect()));
        self.deliver(chat, id, None).await;
        Ok(())
    }

    pub async fn send_poll(self: &Arc<Self>, chat: String, question: String, options: Vec<String>, multiple: bool) -> Result<()> {
        let mut seen = HashSet::new();
        let options: Vec<String> =
            options.into_iter().map(|o| o.trim().to_owned()).filter(|o| !o.is_empty() && seen.insert(o.clone())).take(12).collect();
        if question.trim().is_empty() || options.len() < 2 {
            return Err(anyhow!("A poll needs a question and at least two different options."));
        }
        let selectable = if multiple { options.len() as u32 } else { 1 };
        self.send_ready(chat, poll_message(&question, &options, selectable), None).await;
        Ok(())
    }

    /// A message that needs no upload: contact cards, places, forwards and status posts.
    pub async fn send_ready(self: &Arc<Self>, chat: String, mut message: wa::Message, source: Option<&Message>) {
        let chat = self.store.canonical(&chat);
        let ephemeral = self.ephemeral(&chat);
        if ephemeral > 0 {
            message.set_ephemeral_expiration(ephemeral);
        }
        let convert::Parsed::Message(mut body) = convert::parse(&message) else { return };
        body.detail.ephemeral = ephemeral;
        let id = self.new_id();
        let mut thumb = body.thumb;
        if let Some(source) = source {
            // Keeps what only this computer knows: the downloaded file, names and the thumbnail.
            body.detail.media = source.detail.media.clone();
            body.detail.mentions = source.detail.mentions.clone();
            body.detail.forwarded = true;
            thumb = self.keep(self.store.thumb(&source.chat, &source.id)).flatten().or(thumb);
        }
        self.file(&chat, &id, body.kind, body.text, body.detail, thumb, Some(&message));
        self.deliver(chat, id, None).await;
    }

    pub async fn retry(self: &Arc<Self>, chat: String, id: String) {
        self.keep(self.store.set_status(&chat, &id, Delivery::Pending));
        self.keep(self.store.update_detail(&chat, &id, |d| d.error = None));
        self.changed(&chat);
        self.deliver(chat, id, None).await;
    }

    /// Sends what was written while offline, also before the last restart.
    pub fn deliver_waiting(self: &Arc<Self>) {
        let since = now() - FRESH;
        let mut chats: HashMap<String, Vec<String>> = HashMap::new();
        for (chat, id, ts) in self.keep(self.store.pending()).unwrap_or_default() {
            if ts >= since {
                chats.entry(chat).or_default().push(id);
                continue;
            }
            // Out of the blue days later it would only confuse; the person may still send it.
            let why = "This message could not be sent for a day. Send it again if it still matters.".to_owned();
            self.keep(self.store.set_status(&chat, &id, Delivery::Failed));
            self.keep(self.store.update_detail(&chat, &id, |d| d.error = Some(why)));
            self.emit(Out::Messages(chat));
        }
        for (chat, waiting) in chats {
            let app = self.clone();
            tokio::spawn(async move {
                // One turn for all of them, so that nothing written now gets in between.
                let turn = app.turn(&chat);
                let _turn = turn.lock().await;
                for id in waiting {
                    app.deliver_next(&chat, &id, None).await;
                }
            });
        }
    }

    fn turn(&self, chat: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.outbox.lock().entry(chat.to_owned()).or_default().clone()
    }

    /// Takes one pending message to the server. Does nothing while offline: the row stays
    /// pending and [`Self::deliver_waiting`] picks it up.
    pub async fn deliver(self: &Arc<Self>, chat: String, id: String, link: Option<String>) {
        let turn = self.turn(&chat);
        let _turn = turn.lock().await;
        self.deliver_next(&chat, &id, link).await;
    }

    /// The same for who has the turn of this chat.
    async fn deliver_next(self: &Arc<Self>, chat: &str, id: &str, link: Option<String>) {
        let Ok(client) = self.client() else { return };
        // It may have been sent, or deleted, while this waited for its turn.
        let Some(row) = self.keep(self.store.message(chat, id)).flatten().filter(|m| m.from_me && m.status == Delivery::Pending) else {
            return;
        };
        if let Some(link) = link {
            self.add_preview(&row, &link).await;
        }
        let failure = match self.transmit(&client, &row).await {
            Ok(()) => {
                self.keep(self.store.mark_sent(chat, id));
                if row.kind == Kind::ViewOnce {
                    self.let_go(&row);
                }
                None
            }
            // A dropped connection is not the message's fault; it goes out after reconnecting.
            Err(_) if !self.is_online() || !client.is_socket_connected() => None,
            Err(error) => Some(error.to_string()),
        };
        if let Some(error) = failure {
            // A status has no place on the screen where this could be read later.
            if chat == STATUS_CHAT {
                self.emit(Out::Error(format!("Your status was not posted. {error}")));
            }
            self.keep(self.store.set_status(chat, id, Delivery::Failed));
            self.keep(self.store.update_detail(chat, id, |d| d.error = Some(error)));
        }
        self.changed(chat);
    }

    /// What can be opened once is not kept by the one who sent it: neither the file, nor its caption, nor the
    /// key it could be fetched with again.
    pub(super) fn let_go(self: &Arc<Self>, row: &Message) {
        if let Some(raw) = self.keep(self.store.raw(&row.chat, &row.id)).flatten().and_then(|r| convert::decode(&r)) {
            self.keep(self.store.set_raw(&row.chat, &row.id, &convert::encode(&hollow(&raw))));
        }
        self.keep(self.store.update_detail(&row.chat, &row.id, |d| {
            if let Some(media) = &mut d.media {
                media.path = None;
            }
        }));
        self.discard(Ok(row.detail.media.as_ref().and_then(|m| m.path.clone()).into_iter().collect()));
    }

    async fn transmit(&self, client: &Client, row: &Message) -> Result<()> {
        const UNSENT: &str = "WhatsApp did not accept this message.";
        let to = parse_jid(&row.chat)?;
        let raw = self.keep(self.store.raw(&row.chat, &row.id)).flatten().and_then(|r| convert::decode(&r));
        let mut message = raw.ok_or_else(|| anyhow!("This message is damaged and cannot be sent. Write it again."))?;
        if self.upload(client, row, &mut message).await? {
            self.keep(self.store.set_raw(&row.chat, &row.id, &convert::encode(&message)));
        }
        let id = MessageId::new(&row.id).say(UNSENT)?;
        // Deleted while its file was on the way up: then it must not go out any more. The number of a hidden id may
        // have been learned meanwhile, which moves the row to another chat.
        let is_gone = || matches!(self.store.message(&self.store.canonical(&row.chat), &row.id), Ok(None));
        if row.chat == STATUS_CHAT {
            let (viewers, setting) = self.viewers(client).await?;
            if is_gone() {
                return Ok(());
            }
            self.keep(self.store.update_detail(&row.chat, &row.id, |d| d.shown_to = viewers.iter().map(Jid::to_string).collect()));
            let options = StatusSendOptions::default().with_privacy(setting).with_message_id(id);
            let status = client.status();
            // One viewer with a phone that is gone ends the whole post, and by the second time the library knows.
            if let Err(error) = status.send_raw(message.clone(), &viewers, options.clone()).await {
                log::debug!("a status is posted once more: {error}");
                status.send_raw(message, &viewers, options).await.say(UNSENT)?;
            }
            return Ok(());
        }
        if to.is_group() {
            self.hide_numbers(client, &to, &mut message).await;
        }
        if is_gone() {
            return Ok(());
        }
        let mut options = SendOptions::default().with_message_id(id);
        if row.detail.ephemeral > 0 {
            options = options.with_ephemeral_expiration(row.detail.ephemeral);
        }
        let sent = client.send(SendRequest::new(&to, message).with_options(options)).await.say(UNSENT)?;
        // The sent form carries the secret that later edits and replies need.
        self.keep(self.store.set_raw(&row.chat, &row.id, &convert::encode(&sent.message)));
        Ok(())
    }

    /// In groups that hide numbers, people are quoted and mentioned by their hidden id.
    async fn hide_numbers(&self, client: &Client, chat: &Jid, message: &mut wa::Message) {
        let Some(mut context) = message.context_info().cloned() else { return };
        let mut swaps = Vec::new();
        for jid in context.mentioned_jid.iter_mut().chain(context.participant.iter_mut()) {
            if let Ok(wire) = self.wire_person(client, chat, jid).await {
                let wire = bare(&wire.to_string());
                if wire != *jid {
                    swaps.push((format!("@{}", user_of(jid)), format!("@{}", user_of(&wire))));
                    *jid = wire;
                }
            }
        }
        if swaps.is_empty() {
            return;
        }
        message.set_context_info(context);
        if let Some(text) = message.extended_text_message.as_option_mut().and_then(|t| t.text.as_mut()) {
            for (from, to) in swaps {
                *text = text.replace(&from, &to);
            }
        }
    }

    /// Uploads the row's file unless the message already points at one. True when it did.
    async fn upload(&self, client: &Client, row: &Message, message: &mut wa::Message) -> Result<bool> {
        let Some(kind) = media_type(message).filter(|_| needs_upload(message)) else { return Ok(false) };
        const MISSING: &str = "The file is no longer on this computer. Attach it again.";
        let path = row.detail.media.as_ref().and_then(|m| m.path.clone()).ok_or_else(|| anyhow!("{MISSING}"))?;
        const SLOW: &str = "The file could not be uploaded. Check your connection.";
        let mut bytes = tokio::fs::read(path).await.say(MISSING)?;
        if kind == MediaType::Video {
            media::without_place(&mut bytes);
        }
        // The library waits for a server that went silent for as long as it takes, and so would the whole chat.
        let most = Duration::from_secs(60 + bytes.len() as u64 / 10_000);
        let up = tokio::time::timeout(most, client.upload(bytes, kind, UploadOptions::new())).await.say(SLOW)?.say(SLOW)?;
        fill_upload(message, &up);
        Ok(true)
    }

    async fn add_preview(&self, row: &Message, url: &str) {
        let Some((page, image)) = preview::fetch(url).await else { return };
        let Some(mut message) = self.keep(self.store.raw(&row.chat, &row.id)).flatten().and_then(|r| convert::decode(&r)) else { return };
        let thumb = match image {
            Some(bytes) => tokio::task::spawn_blocking(move || media::link_thumb(&bytes)).await.ok().flatten(),
            None => None,
        };
        let text = message.extended_text_message.get_or_insert_default();
        if text.text.is_none() {
            text.text = message.conversation.take();
        }
        text.matched_text = Some(url.to_owned());
        text.title = Some(page.title.clone());
        text.description = Some(page.description.clone());
        text.jpeg_thumbnail = thumb.clone();
        self.keep(self.store.set_raw(&row.chat, &row.id, &convert::encode(&message)));
        if let Some(thumb) = thumb {
            self.keep(self.store.set_thumb(&row.chat, &row.id, &thumb));
        }
        let link = Link { url: url.to_owned(), title: page.title, description: page.description };
        self.keep(self.store.update_detail(&row.chat, &row.id, |d| d.link = Some(link)));
        self.emit(Out::Messages(row.chat.clone()));
    }
}

/// A poll as WhatsApp's own clients write it. The library could make one too, but only under an id
/// of its own: a poll sent again after a lost connection would then be there twice.
fn poll_message(question: &str, options: &[String], selectable: u32) -> wa::Message {
    let mut poll = wa::message::PollCreationMessage::default();
    poll.name = Some(question.to_owned());
    poll.options = options
        .iter()
        .map(|name| {
            let mut option = wa::message::poll_creation_message::Option::default();
            option.option_name = Some(name.clone());
            option
        })
        .collect();
    poll.selectable_options_count = Some(selectable);
    poll.poll_content_type = Some(wa::message::PollContentType::TEXT);
    let mut message = wa::Message::default();
    if selectable == 1 {
        message.poll_creation_message_v3 = MessageField::some(poll);
    } else {
        message.poll_creation_message = MessageField::some(poll);
    }
    // Votes are locked with this.
    let mut context = wa::MessageContextInfo::default();
    context.message_secret = Some(rand::random::<[u8; 32]>().to_vec());
    message.message_context_info = MessageField::some(context);
    message
}

macro_rules! each_file {
    ($message:expr, $m:ident => $body:expr) => {
        if let Some($m) = $message.image_message.as_option_mut() {
            $body
        } else if let Some($m) = $message.video_message.as_option_mut() {
            $body
        } else if let Some($m) = $message.audio_message.as_option_mut() {
            $body
        } else if let Some($m) = $message.document_message.as_option_mut() {
            $body
        } else if let Some($m) = $message.sticker_message.as_option_mut() {
            $body
        }
    };
}

fn needs_upload(message: &mut wa::Message) -> bool {
    let mut missing = false;
    each_file!(message, m => missing = m.direct_path.is_none());
    missing
}

/// How the file of a message is locked and where it goes.
fn media_type(m: &wa::Message) -> Option<MediaType> {
    let kinds = [
        (m.image_message.is_set(), MediaType::Image),
        (m.video_message.is_set(), MediaType::Video),
        (m.audio_message.is_set(), MediaType::Audio),
        (m.document_message.is_set(), MediaType::Document),
        (m.sticker_message.is_set(), MediaType::Sticker),
    ];
    kinds.into_iter().find(|(is, _)| *is).map(|(_, kind)| kind)
}

/// A message that can be opened once with nothing left in it but that. A reply still quotes it so.
fn hollow(m: &wa::Message) -> wa::Message {
    let mut out = wa::Message::default();
    if m.video_message.is_set() {
        let mut video = wa::message::VideoMessage::default();
        video.view_once = Some(true);
        out.video_message = MessageField::some(video);
    } else if let Some(sound) = m.audio_message.as_option() {
        let mut audio = wa::message::AudioMessage::default();
        (audio.view_once, audio.ptt) = (Some(true), sound.ptt);
        out.audio_message = MessageField::some(audio);
    } else {
        let mut image = wa::message::ImageMessage::default();
        image.view_once = Some(true);
        out.image_message = MessageField::some(image);
    }
    out
}

/// Makes a message point at no file any more, so that its own is uploaded anew.
pub(super) fn forget_upload(message: &mut wa::Message) {
    // A round video goes out as an ordinary one, like a new one would.
    if let Some(round) = message.ptv_message.take() {
        message.video_message = MessageField::some(round);
    }
    each_file!(message, m => {
        (m.url, m.direct_path, m.media_key, m.file_sha256, m.file_enc_sha256) = Default::default();
    });
}

fn fill_upload(message: &mut wa::Message, up: &whatsapp_rust::upload::UploadResponse) {
    each_file!(message, m => {
        m.url = Some(up.url.clone());
        m.direct_path = Some(up.direct_path.clone());
        m.media_key = Some(up.media_key.to_vec());
        m.file_sha256 = Some(up.file_sha256.to_vec());
        m.file_enc_sha256 = Some(up.file_enc_sha256.to_vec());
        m.file_length = Some(up.file_length);
        m.media_key_timestamp = Some(up.media_key_timestamp);
    });
    // With this a phone can begin a video before all of it is there.
    if let Some(video) = message.video_message.as_option_mut() {
        video.streaming_sidecar = up.streaming_sidecar.clone();
    }
}

/// The message for a prepared file, still without the place it will be uploaded to.
fn file_message(p: &media::Prepared, context: Option<wa::ContextInfo>) -> wa::Message {
    let media = &p.media;
    let caption = (!p.caption.is_empty()).then(|| p.caption.clone());
    let context = context.map(MessageField::some).unwrap_or_default();
    let known = |v: u32| (v > 0).then_some(v);
    let once = p.once.then_some(true);
    let mut out = wa::Message::default();
    match p.kind {
        Kind::Image => {
            let mut m = wa::message::ImageMessage::default();
            m.mimetype = Some(media.mime.clone());
            (m.width, m.height) = (known(media.width), known(media.height));
            m.caption = caption;
            m.jpeg_thumbnail = p.wire_thumb.clone();
            m.view_once = once;
            m.context_info = context;
            out.image_message = MessageField::some(m);
        }
        Kind::Video | Kind::Gif => {
            let mut m = wa::message::VideoMessage::default();
            m.mimetype = Some(media.mime.clone());
            (m.width, m.height, m.seconds) = (known(media.width), known(media.height), known(media.seconds));
            if p.kind == Kind::Gif {
                m.gif_playback = Some(true);
                m.gif_attribution = Some(wa::message::video_message::Attribution::GIPHY);
            }
            m.caption = caption;
            m.jpeg_thumbnail = p.wire_thumb.clone();
            m.view_once = once;
            m.context_info = context;
            out.video_message = MessageField::some(m);
        }
        Kind::Audio | Kind::Voice => {
            let mut m = wa::message::AudioMessage::default();
            m.mimetype = Some(media.mime.clone());
            m.seconds = Some(media.seconds);
            m.ptt = Some(p.kind == Kind::Voice);
            m.waveform = (!media.waveform.is_empty()).then(|| media.waveform.clone());
            m.view_once = once;
            m.context_info = context;
            out.audio_message = MessageField::some(m);
        }
        Kind::Sticker => {
            let mut m = wa::message::StickerMessage::default();
            m.mimetype = Some(media.mime.clone());
            (m.width, m.height) = (known(media.width), known(media.height));
            m.is_animated = Some(media.animated);
            m.context_info = context;
            out.sticker_message = MessageField::some(m);
        }
        _ => {
            let mut m = wa::message::DocumentMessage::default();
            m.mimetype = Some(media.mime.clone());
            m.file_name = Some(media.file_name.clone());
            m.title = Some(media.file_name.clone());
            m.caption = caption;
            m.jpeg_thumbnail = p.wire_thumb.clone();
            m.context_info = context;
            out.document_message = MessageField::some(m);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(kind: Kind, once: bool) -> media::Prepared {
        let media = Media { mime: "x/y".into(), size: 3, file_name: "a.pdf".into(), ..Default::default() };
        media::Prepared { kind, media, caption: "c".into(), thumb: None, wire_thumb: None, once }
    }

    #[test]
    fn file_messages_wait_for_their_upload() {
        for kind in [Kind::Image, Kind::Video, Kind::Gif, Kind::Audio, Kind::Voice, Kind::Document, Kind::Sticker] {
            let mut m = file_message(&prepared(kind, false), None);
            assert!(needs_upload(&mut m) && media_type(&m).is_some() && !m.is_view_once(), "{kind:?}");
            let convert::Parsed::Message(body) = convert::parse(&m) else { panic!("{kind:?}") };
            assert_eq!(body.kind, kind);
        }
        let mut text = wa::Message::text("hi");
        assert!(!needs_upload(&mut text) && media_type(&text).is_none());
        // A file that nobody else can open is sent again.
        let mut image = wa::message::ImageMessage::default();
        (image.direct_path, image.caption) = (Some("/v/open".into()), Some("c".into()));
        let mut m = wa::Message::default();
        m.image_message = MessageField::some(image);
        assert!(!needs_upload(&mut m));
        forget_upload(&mut m);
        assert!(needs_upload(&mut m) && m.image_message.as_option().is_some_and(|i| i.caption.is_some()));
    }

    #[test]
    fn view_once_is_a_mark_on_the_file_and_is_all_that_stays() {
        for kind in [Kind::Image, Kind::Video, Kind::Voice] {
            let mut m = file_message(&prepared(kind, true), None);
            assert!(m.is_view_once() && needs_upload(&mut m), "{kind:?}");
            // This is what makes the library say so on the outside of the message, where the server looks.
            let mark = whatsapp_rust::wacore::send::message_meta_from_message(&m).expect("a mark");
            assert_eq!(mark.attrs().optional_string("view_once").as_deref(), Some("true"));
            each_file!(m, f => (f.media_key, f.direct_path, f.url) = (Some(vec![1; 32]), Some("/v/t1".into()), Some("https://x/y".into())));
            let left = hollow(&m);
            assert!(left.is_view_once() && media_type(&left) == media_type(&m), "{kind:?}");
            assert!(convert::encode(&left).len() < 12, "{kind:?} keeps more than its mark");
        }
    }

    #[test]
    fn gifs_are_videos_that_play_over_and_over() {
        let m = file_message(&prepared(Kind::Gif, false), None);
        let video = m.video_message.as_option().unwrap();
        assert_eq!((video.gif_playback, video.view_once), (Some(true), None));
        assert_eq!(video.gif_attribution, Some(wa::message::video_message::Attribution::GIPHY));
        let film = file_message(&prepared(Kind::Video, false), None);
        assert_eq!(film.video_message.as_option().unwrap().gif_playback, None);
    }
}
