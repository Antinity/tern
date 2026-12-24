//! Where messages are written: text, attachments, voice notes, replies and edits.

mod popup;
pub(crate) mod text;
mod tray;
mod voice;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, Div, Element, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, ObjectFit, ParentElement, PathPromptOptions, Pixels, Point,
    Render, Role, Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, div, img,
    prelude::FluentBuilder, px,
};
use gpui_base::input::InputEditorStyle;
use gpui_component::input::{
    Delete, Enter, Escape, IndentInline, InlineToken, InputContent, InputEvent, MoveDown, MoveUp, OutdentInline, Textarea,
    TextareaState,
};

use self::popup::Popup;
use self::tray::Item;
use self::voice::Voice;
use crate::hub::{ActiveHub, HubEvent};
use crate::model::{Activity, ChatKind, EVERYONE, Message, Written, user_of};
use crate::motion::enter;
use crate::settings::ActiveSettings;
use crate::store::name_mentions;
use crate::theme::{ActiveLook, ComposerStyle, Effect, Look};
use crate::ui::kit::*;
use crate::ui::picker::{self, Picked, Picker};
use crate::ui::glass::{self, Part};
use crate::ui::{Bold, Code, Italic, Strike, dialogs, fmt, keys, nav};
use crate::wa::{Command, Upload};

/// Height of the field with one line, and of the round buttons beside it.
const TALL: f32 = 40.;

/// Marks the tokens that are emoji rather than people.
const EMOJI_TOKEN: &str = "emoji";

/// Typing is announced again only this often, and over after this much silence.
const TYPING_EVERY: Duration = Duration::from_secs(4);
const TYPING_ENDS: Duration = Duration::from_secs(3);
const SAVE_AFTER: Duration = Duration::from_millis(600);
const HOLD: Duration = Duration::from_millis(450);

#[derive(Clone, Debug, PartialEq)]
pub enum ComposerEvent {
    /// Something was sent: the conversation scrolls to the end.
    Sent,
    /// Up was pressed in an empty composer: edit my last message.
    EditLast,
}

struct Reply {
    message: Message,
    thumb: Option<Arc<gpui::Image>>,
}

/// Why nothing can be written here.
struct Closed {
    glyph: &'static str,
    text: String,
    /// Unblocking would change that.
    blocked: bool,
}

struct Edit {
    message: Message,
    /// What the field held when editing began, to tell whether anything changed.
    before: String,
    /// What was being written before; it comes back afterwards.
    aside: InputContent,
}

pub struct Composer {
    chat: String,
    is_group: bool,
    input: Entity<TextareaState>,
    /// Holds the keyboard while recording, when there is no text field.
    bar: FocusHandle,
    reply: Option<Reply>,
    edit: Option<Edit>,
    tray: Vec<Item>,
    selected: usize,
    /// What the photos in the tray will weigh, and the work of finding out.
    weights: tray::Weights,
    weighing: Option<Task<()>>,
    /// The photo, the video or the recording can be opened once only, if there is just that one.
    once: bool,
    popup: Option<Popup>,
    /// Where a popup was closed by hand, so that it stays closed for that word.
    dismissed: Option<usize>,
    voice: Option<Voice>,
    typing: Option<Instant>,
    typing_ends: Option<Task<()>>,
    save: Option<Task<()>>,
    hold: Option<Task<()>>,
    /// The send menu opened from a long press; the click that ends the press is not a send.
    held: bool,
    /// The emoji popover that is open, if any.
    picking: Option<Subscription>,
    /// The draft belongs to another window from now on.
    handed_over: bool,
    _subs: Vec<Subscription>,
}
impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    /// Starts with the chat's saved draft and keeps it saved while typing.
    pub fn new(chat: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        let (draft, answers) = hub.read(cx).chat(&chat).map(|c| (c.draft.clone(), c.draft_quote.clone())).unwrap_or_default();
        let is_group = ChatKind::of(&chat) == ChatKind::Group;
        if is_group && !hub.read(cx).groups.contains_key(&chat) {
            hub.read(cx).send(Command::Group(chat.clone()));
        }
        let input = cx.new(|cx| {
            let mut s = TextareaState::new(window, cx).placeholder("Message");
            s.set_auto_grow(1, 8, cx);
            s
        });
        let subs = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.changed(window, cx),
                InputEvent::Focus => cx.notify(),
                InputEvent::Blur => {
                    this.popup = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {}
            }),
            cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, window, cx| match event {
                HubEvent::Group(jid) if *jid == this.chat => {
                    this.link_people(cx);
                    cx.notify();
                }
                HubEvent::EditFailed(chat) if *chat == this.chat => this.refused(window, cx),
                HubEvent::Chats => cx.notify(),
                _ => {}
            }),
            cx.on_release(|this, cx| {
                if !this.handed_over {
                    this.save_draft(cx);
                }
                tray::discard(std::mem::take(&mut this.tray), cx);
                if this.typing.is_some() {
                    this.tell(Activity::Idle, cx);
                }
            }),
        ];
        let mut this = Self {
            chat,
            is_group,
            input,
            bar: cx.focus_handle(),
            reply: None,
            edit: None,
            tray: vec![],
            selected: 0,
            weights: Default::default(),
            weighing: None,
            once: false,
            popup: None,
            dismissed: None,
            voice: None,
            typing: None,
            typing_ends: None,
            save: None,
            hold: None,
            held: false,
            picking: None,
            handed_over: false,
            _subs: subs,
        };
        if !draft.is_empty() {
            this.set_text(draft, window, cx);
            this.link_people(cx);
        }
        this.answer(answers.as_deref(), cx);
        this.reopen(window, cx);
        this
    }

    /// A change to a message was refused. Its words come back at once if nothing else is being written.
    fn refused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_blank(cx) && !self.is_busy() {
            return self.reopen(window, cx);
        }
        let this = cx.weak_entity();
        let again = move |window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| this.reopen(window, cx)).ok();
        };
        let kept = nav::Toast::new("What you changed is still here").icon("pencil-simple").lasts(Duration::from_secs(12));
        nav::toast(kept.action("Edit again", again), window, cx);
    }

    /// Goes on with a change that did not go through.
    fn reopen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = cx.hub();
        if self.is_busy() || !hub.read(cx).refused.contains_key(&self.chat) {
            return;
        }
        let Some(refused) = hub.update(cx, |h, _| h.refused.remove(&self.chat)) else { return };
        let Some(message) = hub.read(cx).store.message(&self.chat, &refused.id).ok().flatten() else { return };
        let named: Vec<_> = refused.mentions.iter().map(|jid| (user_of(jid).to_owned(), hub.read(cx).name(jid))).collect();
        self.edit(message, window, cx);
        self.set_text(with_people(text::incoming(&refused.text, &named)), window, cx);
    }

    /// Something is here that a draft does not keep: files, a recording or a change to a message.
    pub fn is_busy(&self) -> bool {
        self.voice.is_some() || self.edit.is_some() || !self.tray.is_empty()
    }

    /// Puts back what Undo took back: the text with the people in it, and the message it answered.
    pub fn restore(&mut self, written: Written, window: &mut Window, cx: &mut Context<Self>) {
        // Something new may have been started since; it is not overwritten.
        if self.is_busy() || !self.is_blank(cx) {
            return self.insert(&written.text, window, cx);
        }
        let mut content = InputContent::new(written.text.clone());
        for (range, jid) in text::relink(&written.text, &written.people) {
            let token = InlineToken::new(jid, written.text[range.clone()].to_owned());
            content = content.clone().with_token(range, token).unwrap_or(content);
        }
        self.set_text(content, window, cx);
        self.answer(written.quote.as_deref(), cx);
        self.focus(window, cx);
        cx.notify();
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.is_some() {
            self.bar.focus(window, cx)
        } else {
            self.input.read(cx).focus_handle(cx).focus(window, cx)
        }
    }

    /// Puts text in at the cursor.
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.replace(text.to_owned(), window, cx));
        self.changed(window, cx);
    }

    /// Offers files for sending in a tray above the text, each with a preview.
    pub fn attach(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.offer(paths, false, false, window, cx);
    }

    /// The same for a picture Tern has just made, which goes again when it is not sent.
    pub fn attach_own(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.offer(vec![path], false, true, window, cx);
    }

    /// The next message answers this one.
    pub fn reply_to(&mut self, message: Message, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_edit(window, cx);
        self.quote(message, cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// [`Self::reply_to`] for a message known by its id, if it is still there.
    fn answer(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        let store = cx.hub().read(cx).store.clone();
        if let Some(message) = id.and_then(|id| store.message(&self.chat, id).ok().flatten()) {
            self.quote(message, cx);
        }
    }

    fn quote(&mut self, message: Message, cx: &mut Context<Self>) {
        if message.has_thumb {
            let store = cx.hub().read(cx).store.clone();
            let (chat, id) = (message.chat.clone(), message.id.clone());
            let read = cx.background_spawn({
                let id = id.clone();
                async move { store.thumb(&chat, &id).ok().flatten() }
            });
            cx.spawn(async move |this, cx| {
                let Some(bytes) = read.await else { return };
                this.update(cx, |this, cx| {
                    if let Some(r) = this.reply.as_mut().filter(|r| r.message.id == id) {
                        r.thumb = Some(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, bytes)));
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        self.reply = Some(Reply { message, thumb: None });
    }

    /// Edits a message I sent instead of writing a new one.
    pub fn edit(&mut self, message: Message, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_edit(window, cx);
        let first = match () {
            _ if self.voice.is_some() => "Send or discard your recording first",
            _ if !self.tray.is_empty() => "Send or remove the files first",
            _ => "",
        };
        if !first.is_empty() {
            return nav::toast(nav::Toast::new(first).icon("info").slot("edit"), window, cx);
        }
        let aside = self.input.read(cx).content();
        let (text, spans) = text::incoming(&message.text, &message.detail.mentions);
        self.set_text(with_people((text.clone(), spans)), window, cx);
        self.reply = None;
        self.edit = Some(Edit { message, before: text, aside });
        self.update_placeholder(window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// Leaves the innermost mode (popup, recording, edit, reply, attachments). False when there was none.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.dismiss_popup(cx) {
            return true;
        }
        if self.voice.is_some() {
            self.discard_voice(window, cx);
        } else if self.edit.is_some() {
            self.leave_edit(window, cx);
        } else if self.reply.take().is_some() {
            cx.notify();
        } else if !self.tray.is_empty() {
            self.clear_tray(window, cx);
        } else {
            return false;
        }
        true
    }

    // ---- the text ---------------------------------------------------------------------------

    /// Replaces the text and puts the cursor at its end.
    fn set_text(&mut self, content: impl Into<InputContent>, window: &mut Window, cx: &mut Context<Self>) {
        self.popup = None;
        self.dismissed = None;
        self.input.update(cx, |s, cx| {
            s.set_value(content, window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        self.mark_emoji(cx);
    }

    fn leave_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = self.edit.take() {
            self.set_text(edit.aside, window, cx);
            self.update_placeholder(window, cx);
            cx.notify();
        }
    }

    fn update_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = match () {
            _ if !self.tray.is_empty() => "Add a caption",
            _ if self.edit.is_some() => "Edit message",
            _ => "Message",
        };
        self.input.update(cx, |s, cx| s.set_placeholder(text, window, cx));
    }

    /// Drafts are plain text; the people named in them are found again once the group is known.
    fn link_people(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let people: Vec<(String, String)> = match hub.read(cx).groups.get(&self.chat) {
            Some(g) => {
                let all = popup::may_name_all(g).then(|| (user_of(EVERYONE).to_owned(), EVERYONE.to_owned()));
                g.members.iter().filter(|m| !m.me).map(|m| (m.name.clone(), m.jid.clone())).chain(all).collect()
            }
            None => return,
        };
        self.input.update(cx, |s, cx| {
            if s.tokens().iter().any(|t| t.token().id().as_ref() != EMOJI_TOKEN) {
                return;
            }
            let text = s.value();
            let mut content = InputContent::new(text.clone());
            for (range, jid) in text::relink(&text, &people) {
                let token = InlineToken::new(jid, text[range.clone()].to_owned());
                content = content.clone().with_token(range, token).unwrap_or(content);
            }
            // Refused while a word is being composed or the cursor is inside a name; the text stays plain.
            let _ = s.set_tokens(content, cx);
        });
        self.mark_emoji(cx);
    }

    /// Makes a token of every emoji. A text field draws with one font and leaves emoji to whatever
    /// Windows has, which may lack them or be a font the toolkit cannot draw; tokens we draw ourselves.
    fn mark_emoji(&mut self, cx: &mut Context<Self>) {
        mark_emoji(&self.input, cx);
    }

    fn changed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.mark_emoji(cx);
        self.refresh_popup(cx);
        if self.edit.is_none() {
            if self.tray.is_empty() {
                self.save = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SAVE_AFTER).await;
                    this.update(cx, |this, cx| this.save_draft(cx)).ok();
                }));
            }
            if !self.input.read(cx).value().is_empty() {
                self.typed(cx);
            }
        }
        cx.notify();
    }

    /// Saves the draft for the same chat in another window, and leaves it alone afterwards: this one may live a
    /// little longer than the other has been there.
    pub fn hand_over(&mut self, cx: &mut Context<Self>) {
        self.save_draft(cx);
        self.handed_over = true;
    }

    fn save_draft(&mut self, cx: &mut App) {
        self.save = None;
        // While editing, the draft is what was set aside; in the tray the text is a caption.
        let text = match &self.edit {
            Some(edit) => edit.aside.text().to_string(),
            None if !self.tray.is_empty() => return,
            None => self.input.read(cx).value().to_string(),
        };
        let text = if text.trim().is_empty() { String::new() } else { text };
        let chat = self.chat.clone();
        let quote = self.reply.as_ref().map(|r| r.message.id.clone());
        cx.hub().update(cx, |hub, cx| hub.set_draft(&chat, &text, quote.as_deref(), cx));
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        if self.typing.is_none_or(|t| t.elapsed() >= TYPING_EVERY) {
            self.tell(Activity::Typing, cx);
        }
        self.typing_ends = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_ENDS).await;
            this.update(cx, |this, cx| this.tell(Activity::Idle, cx)).ok();
        }));
    }

    fn tell(&mut self, activity: Activity, cx: &mut App) {
        if activity == Activity::Idle {
            self.typing_ends = None;
            if self.typing.take().is_none() {
                return;
            }
        } else {
            self.typing = Some(Instant::now());
        }
        cx.hub().read(cx).send(Command::Typing { chat: self.chat.clone(), activity });
    }

    fn change_text(&mut self, change: impl FnOnce(&str, std::ops::Range<usize>) -> (text::Edits, std::ops::Range<usize>), window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| {
            let (edits, sel) = change(&s.value(), s.selected_range());
            s.begin_undo_group();
            for (range, with) in edits {
                s.set_selected_range(range, cx);
                s.replace(with, window, cx);
            }
            s.end_undo_group();
            s.set_selected_range(sel, cx);
        });
        self.changed(window, cx);
        self.focus(window, cx);
    }

    fn mark(&mut self, mark: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.change_text(|text, sel| text::toggle(text, sel, mark), window, cx);
    }

    pub fn is_blank(&self, cx: &App) -> bool {
        self.input.read(cx).value().trim().is_empty()
    }

    // ---- sending ----------------------------------------------------------------------------

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed(cx).is_some() {
            return;
        }
        if self.voice.is_some() {
            return self.send_voice(window, cx);
        }
        let input = self.input.read(cx);
        let shown = input.value();
        let people = input.tokens().iter().filter(|s| s.token().id().as_ref() != EMOJI_TOKEN);
        let spans: Vec<_> = people.map(|s| (s.range(), s.token().id().to_string())).collect();
        let length = shown.chars().count();
        if length > text::LIMIT {
            let over = fmt::thousands(length - text::LIMIT);
            nav::toast(nav::Toast::error(format!("This message is {over} characters too long. Shorten it or send it as a file.")), window, cx);
            return;
        }
        let (out, mentions) = text::outgoing(&shown, &spans);
        let hub = cx.hub();
        if let Some(edit) = &self.edit {
            if out.is_empty() {
                nav::toast(nav::Toast::new("An edited message needs some text. Delete the message to remove it.").icon("info"), window, cx);
                return;
            }
            if shown.as_ref() != edit.before {
                let h = hub.read(cx);
                // Who was named before is only known by the user part of a JID.
                let members = h.groups.get(&self.chat).map(|g| g.members.as_slice()).unwrap_or_default();
                let whole = |id: String| match members.iter().find(|m| user_of(&m.jid) == id) {
                    _ if id.contains('@') => id,
                    Some(member) => member.jid.clone(),
                    None => format!("{id}@s.whatsapp.net"),
                };
                let mentions = mentions.into_iter().map(whole).collect();
                h.send(Command::Edit { chat: self.chat.clone(), id: edit.message.id.clone(), text: out, mentions });
            }
            self.leave_edit(window, cx);
            self.tell(Activity::Idle, cx);
            return;
        }
        if !self.tray.is_empty() {
            self.keep_caption(cx);
            let mut quote = self.reply.take().map(|r| r.message.id);
            let (once, hd) = (self.is_once(), cx.settings().hd_photos);
            for item in std::mem::take(&mut self.tray) {
                let upload = Upload::File { path: item.path, caption: item.caption.trim().to_owned(), as_document: item.as_document, hd };
                let upload = if once { Upload::Once(Box::new(upload)) } else { upload };
                hub.read(cx).send_media(&self.chat, upload, quote.take());
            }
            (self.selected, self.once) = (0, false);
            self.weights.clear();
        } else if out.is_empty() {
            return;
        } else {
            let quote = self.reply.take().map(|r| r.message.id);
            let chat = self.chat.clone();
            hub.update(cx, |hub, cx| hub.send_text(&chat, out, quote, mentions, cx));
        }
        self.empty(window, cx);
        cx.emit(ComposerEvent::Sent);
    }

    /// Back to nothing written.
    fn empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text("", window, cx);
        self.save_draft(cx);
        self.tell(Activity::Idle, cx);
        self.update_placeholder(window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    fn send_sticker(&mut self, path: String, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        if let Err(error) = hub.store.use_sticker(&path) {
            log::warn!("remembering a sticker: {error:#}");
        }
        hub.send_media(&self.chat, Upload::Sticker { path: path.into() }, self.reply.take().map(|r| r.message.id));
        cx.emit(ComposerEvent::Sent);
        cx.notify();
    }

    fn send_gif(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        cx.hub().read(cx).send_media(&self.chat, Upload::Gif { path }, self.reply.take().map(|r| r.message.id));
        cx.emit(ComposerEvent::Sent);
        cx.notify();
    }

    fn schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let shown = input.value();
        let people = input.tokens().iter().filter(|s| s.token().id().as_ref() != EMOJI_TOKEN);
        let people = people.map(|s| (shown[s.range()].trim_start_matches('@').to_owned(), s.token().id().to_string())).collect();
        let text = shown.trim().to_owned();
        let quote = self.reply.as_ref().map(|r| r.message.id.clone());
        // The text may be changed in the dialog; once it is scheduled, what was written here is done with.
        let this = cx.weak_entity();
        let done = move |window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| {
                this.reply = None;
                this.empty(window, cx)
            })
            .ok();
        };
        dialogs::schedule(Written { chat: self.chat.clone(), text, people, quote }, done, window, cx);
    }

    // ---- menus --------------------------------------------------------------------------------

    fn choose(&mut self, as_document: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = chosen.await else { return };
            this.update_in(cx, |this, window, cx| match answer {
                Ok(Some(paths)) => this.offer(paths, as_document, false, window, cx),
                Ok(None) => this.focus(window, cx),
                Err(error) => nav::toast(nav::Toast::error(format!("Windows could not show the file window: {error}")), window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn choose_sticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| {
                if tray::shape_of(&path) == tray::Shape::Picture {
                    this.send_sticker(path.to_string_lossy().into_owned(), cx)
                } else {
                    nav::toast(nav::Toast::error("Stickers are WebP, PNG, JPEG or GIF pictures"), window, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    fn attach_menu(&mut self, at: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let run = |f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| f(this, window, cx)).ok();
            }
        };
        let menu = nav::Menu::new()
            .item("image", "Photos and videos", run(|this, w, cx| this.choose(false, w, cx)))
            .item("file", "Document", run(|this, w, cx| this.choose(true, w, cx)))
            .item("sticker", "Sticker from a file", run(|this, w, cx| this.choose_sticker(w, cx)))
            .line()
            .item("user", "Contact", run(|this, w, cx| dialogs::contact(this.chat.clone(), w, cx)))
            .item("chart-bar-horizontal", "Poll", run(|this, w, cx| dialogs::poll(this.chat.clone(), w, cx)))
            .item("map-pin", "Location", run(|this, w, cx| dialogs::location(this.chat.clone(), w, cx)))
            .line()
            .item("clock", "Schedule", run(|this, w, cx| this.schedule(w, cx)))
            .disabled(!self.tray.is_empty());
        nav::menu(menu, at, window, cx);
    }

    fn send_menu(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_blank(cx) || self.edit.is_some() || !self.tray.is_empty() || self.voice.is_some() {
            return;
        }
        let (now, later) = (cx.weak_entity(), cx.weak_entity());
        let menu = nav::Menu::new()
            .item("paper-plane-right-fill", "Send now", move |window, cx| {
                now.update(cx, |this, cx| this.send(window, cx)).ok();
            })
            .item("clock", "Schedule", move |window, cx| {
                later.update(cx, |this, cx| this.schedule(window, cx)).ok();
            });
        nav::menu(menu, at, window, cx);
    }

    fn pick(&mut self, at: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let picker = cx.new(|cx| Picker::new(self.edit.is_none(), window, cx));
        self.picking = Some(cx.subscribe_in(&picker, window, |this, _, picked: &Picked, window, cx| match picked {
            Picked::Emoji(e) => this.insert(e, window, cx),
            Picked::Sticker(path) => this.send_sticker(path.clone(), cx),
            Picked::Gif(path) => this.send_gif(path.clone(), cx),
        }));
        picker::open(picker, at, window, cx);
    }

    // ---- drawing --------------------------------------------------------------------------------

    pub fn is_closed(&self, cx: &App) -> bool {
        self.closed(cx).is_some()
    }
    /// Why nothing can be sent here, in the words that stand in the place of the field.
    pub fn why_closed(&self, cx: &App) -> Option<String> {
        self.closed(cx).map(|c| c.text)
    }

    fn closed(&self, cx: &App) -> Option<Closed> {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let closed = |glyph, text: &str| Some(Closed { glyph, text: text.to_owned(), blocked: false });
        match ChatKind::of(&self.chat) {
            ChatKind::Channel => {
                let admin = hub.channel(&self.chat).is_some_and(|c| c.facts.admin);
                return closed("megaphone", if admin { "Post to your channel from your phone" } else { "Only admins can post here" });
            }
            ChatKind::Group => {
                let g = hub.groups.get(&self.chat)?;
                // A list without me says so; an empty one only that it is not known.
                if g.left || (!g.members.is_empty() && !g.members.iter().any(|m| m.me || hub.is_me(&m.jid))) {
                    return closed("sign-out", "You left this group");
                }
                if g.announce && !g.i_am_admin {
                    return closed("megaphone", "Only admins can send messages to this group");
                }
            }
            _ => {}
        }
        let blocked = hub.blocked.contains(&self.chat);
        blocked.then(|| Closed { glyph: "prohibit", text: format!("You blocked {}", private(&hub.name(&self.chat), cx)), blocked })
    }

    fn render_closed(&self, closed: Closed, look: &Look, cx: &App) -> Div {
        let chat = self.chat.clone();
        let t = &look.t;
        row()
            .w_full()
            // As high as the composer it stands for, on the line of my picture beside it.
            .min_h(px(FOOT))
            .px(px(GUTTER))
            .py(px(10.))
            .gap(px(12.))
            .justify_center()
            .bg(t.panel)
            .border_t_1()
            .border_color(t.line)
            .child(icon(closed.glyph, 17., t.text2))
            .child(div().min_w_0().text_size(px(13.)).line_height(px(18.)).text_color(t.text2).child(words(closed.text)))
            .when(closed.blocked, |el| {
                el.child(button("unblock", "Unblock").small().on_click(move |_, _, cx| {
                    cx.hub().read(cx).send(Command::Block { jid: chat.clone(), on: false });
                }))
            })
            .children((ChatKind::of(&self.chat) == ChatKind::Channel).then(|| row().flex_none().gap(px(8.)).children(crate::ui::lists::bar_buttons(&self.chat, cx))))
    }

    /// The message being answered or changed, over the field.
    fn render_context(&self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = &look.t;
        let (message, thumb) = match (&self.edit, &self.reply) {
            (Some(e), _) => (&e.message, None),
            (_, Some(r)) => (&r.message, r.thumb.clone()),
            _ => return None,
        };
        let editing = self.edit.is_some();
        let ink = if editing || message.from_me { t.accent_ink } else { look.person(&message.sender, t.panel) };
        let name = match () {
            _ if editing => "Edit message".to_owned(),
            _ if message.from_me => "You".to_owned(),
            _ if message.sender_name.is_empty() => cx.hub().read(cx).name(&message.sender),
            _ => message.sender_name.clone(),
        };
        let text = if message.text.trim().is_empty() {
            message.kind.label().to_owned()
        } else {
            name_mentions(&message.text, &message.detail.mentions).split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let bar = row()
            .gap(px(10.))
            .mx(px(8.))
            .mt(px(8.))
            .pr(px(6.))
            .h(px(46.))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(t.field)
            .child(div().w(px(4.)).h_full().flex_none().bg(ink))
            .when(editing, |el| el.child(icon("pencil-simple", 17., ink)))
            .child(
                grow()
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(13.))
                            .line_height(px(17.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child(words(if editing { name } else { private(&name, cx) })),
                    )
                    .child(
                        row()
                            .gap(px(4.))
                            .text_size(px(13.))
                            .line_height(px(17.))
                            .text_color(t.text2)
                            .children(message.kind.icon().map(|i| icon(i, 13., t.text2)))
                            .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(&text, cx))),
                    ),
            )
            .when_some(thumb.filter(|_| !cx.settings().discreet), |el, image| {
                el.child(img(image).size(px(34.)).rounded(px(6.)).object_fit(ObjectFit::Cover))
            })
            .child(
                icon_button("leave-context", "x", if editing { "Stop editing" } else { "Cancel reply" })
                    .keys("Esc")
                    .size(28., 16.)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if this.edit.is_some() {
                            this.leave_edit(window, cx)
                        } else {
                            this.reply = None;
                            cx.notify();
                        }
                        this.focus(window, cx);
                    })),
            );
        let id = gpui::SharedString::from(format!("context-{}", message.id));
        Some(enter(bar, id, Effect::Rise, 0., 160, look))
    }

    fn render_field(&self, look: &Look, cx: &mut Context<Self>) -> Div {
        let (ink, tint) = (look.t.accent_ink, look.t.accent);
        let this = cx.weak_entity();
        let size = look.a.text_size;
        let style = InputEditorStyle {
            foreground: look.t.text,
            muted_foreground: look.t.text3,
            caret: look.t.accent_ink,
            selection: tint.opacity(if look.dark { 0.42 } else { 0.28 }),
            ..Default::default()
        };
        grow().text_size(px(size)).line_height(px((size * 1.42).round())).text_color(look.t.text).child(Tinted {
            input: self.input.clone(),
            style,
            field: Textarea::new(&self.input)
                .appearance(false)
                .bordered(false)
                .text_size(px(size))
                .line_height(px((size * 1.42).round()))
                .aria_label("Message")
                .token(move |token, _, _| {
                    let piece = div().h(token.line_height()).whitespace_nowrap().child(words(token.token().label().clone()));
                    if token.token().id().as_ref() == EMOJI_TOKEN {
                        return div().h(token.line_height()).flex().items_center().px(px(size * 0.04)).child(crate::ui::kit::emoji(token.token().label().clone(), size * crate::emoji::SIDE)).when(token.is_selected(), |el| el.bg(tint.opacity(0.3)));
                    }
                    piece.rounded(px(4.)).px(px(2.)).bg(tint.opacity(if token.is_selected() { 0.3 } else { 0.12 })).text_color(ink)
                })
                .on_paste(move |item, window, cx| this.update(cx, |this, cx| this.paste(item, window, cx)).unwrap_or(false))
                .into_any_element(),
        })
    }

    fn plus(&self, look: &Look, cx: &mut Context<Self>) -> IconButton {
        let this = cx.weak_entity();
        icon_button("attach", "plus", "Attach").round().size(TALL, 21.).color(look.t.text2).on_open(move |at, window, cx| {
            this.update(cx, |this, cx| this.attach_menu(at, window, cx)).ok();
        })
    }

    fn smiley(&self, size: f32, cx: &mut Context<Self>) -> IconButton {
        let this = cx.weak_entity();
        icon_button("emoji", "smiley", "Emoji, stickers and GIFs").round().size(size, 20.).on_open(move |at, window, cx| {
            this.update(cx, |this, cx| this.pick(at, window, cx)).ok();
        })
    }

    /// A microphone while there is nothing to send, and the way to send everything else. `disc` puts the
    /// plane on a round accent-coloured ground.
    fn send_button(&self, size: f32, disc: bool, look: &Look, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = look.t.clone();
        let something = !self.is_blank(cx) || !self.tray.is_empty() || self.voice.is_some() || self.edit.is_some();
        let p = gpui_base::transition(
            "send-morph",
            if something { 1f32 } else { 0. },
            look.transition(160),
            window,
            cx,
        );
        let label = match () {
            _ if self.edit.is_some() => "Save",
            _ if something => "Send",
            _ => "Record a voice message",
        };
        let glyph = if self.edit.is_some() { "check-bold" } else { "paper-plane-right-fill" };
        let layer = |el: gpui::Svg, o: f32| {
            div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().opacity(o).child(
                el.with_transformation(gpui::Transformation::scale(gpui::size(0.6 + 0.4 * o, 0.6 + 0.4 * o))),
            )
        };
        let (handle, seen) = stop(&ElementId::from(label), window, cx);
        let hover = t.hover;
        div()
            // To GPUI it is another button when it does something else. As the same one it would go on showing the
            // tooltip of what it was before the click.
            .id(label)
            .relative()
            .flex_none()
            .size(px(size))
            .rounded(px(size / 2.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(t.accent.opacity(if disc { p } else { 0. }))
            .cursor_pointer()
            .track_focus(&handle)
            .when(seen, |el| el.child(around(size / 2. - 1., 3., t.accent_ink)))
            .role(Role::Button)
            .aria_label(label)
            .when(something && disc, |el| el.hover(|s| s.opacity(0.9)))
            .when(!something || !disc, |el| el.hover(move |s| s.bg(hover)))
            .active(|s| s.opacity(0.75))
            .tooltip(tip(label, something.then_some(if cx.settings().enter_sends || self.voice.is_some() { "Enter" } else { "Ctrl+Enter" })))
            .child(layer(icon("microphone", size * 0.56, t.text2), 1. - p))
            .child(layer(icon(glyph, size * if disc { 0.5 } else { 0.56 }, if disc { t.accent_text } else { t.accent }), p))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                window.prevent_default();
                this.held = false;
                let at = e.position;
                this.hold = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(HOLD).await;
                    this.update_in(cx, |this, window, cx| {
                        this.held = !this.is_blank(cx);
                        this.send_menu(at, window, cx);
                    })
                    .ok();
                }));
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.send_menu(e.position, window, cx)
            }))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.hold = None;
                if std::mem::take(&mut this.held) {
                    return;
                }
                if something { this.send(window, cx) } else { this.record(window, cx) }
            }))
    }

    /// How long the message is, once that starts to matter.
    fn render_count(&self, look: &Look, cx: &App) -> Option<Div> {
        let n = self.input.read(cx).value().chars().count();
        (n > text::COUNT_FROM && self.voice.is_none()).then(|| {
            div()
                .px(px(14.))
                .pb(px(5.))
                .text_size(px(11.))
                .text_right()
                .text_color(if n > text::LIMIT { look.t.danger } else { look.t.text3 })
                .child(format!("{} of {}", fmt::thousands(n), fmt::thousands(text::LIMIT)))
        })
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        type Run = fn(&mut Composer, &mut Window, &mut Context<Composer>);
        let tools: [(&str, &str, gpui::SharedString, Run); 5] = [
            ("text-b", "Bold", keys::of::<Bold>(cx), |this, w, cx| this.mark("*", w, cx)),
            ("text-italic", "Italic", keys::of::<Italic>(cx), |this, w, cx| this.mark("_", w, cx)),
            ("text-strikethrough", "Strikethrough", keys::of::<Strike>(cx), |this, w, cx| this.mark("~", w, cx)),
            ("code", "Code", keys::of::<Code>(cx), |this, w, cx| this.mark("`", w, cx)),
            ("list-bullets", "List", "".into(), |this, w, cx| this.change_text(text::toggle_list, w, cx)),
        ];
        row().gap(px(2.)).children(tools.into_iter().map(|(glyph, label, keys, run)| {
            icon_button(glyph, glyph, label).keys(&keys).size(28., 17.).on_click(cx.listener(move |this, _: &ClickEvent, w, cx| run(this, w, cx)))
        }))
    }
}

/// What [`Composer::mark_emoji`] does, for any text field.
pub(crate) fn mark_emoji(input: &Entity<TextareaState>, cx: &mut App) {
    input.update(cx, |s, cx| {
        let text = s.value();
        let known: Vec<_> = s.tokens().iter().map(|t| (t.range(), t.token().clone())).collect();
        let new: Vec<_> = each_emoji(&text).into_iter().filter(|r| !known.iter().any(|(k, _)| k.start < r.end && r.start < k.end)).collect();
        if new.is_empty() {
            return;
        }
        let emoji = new.into_iter().map(|r| (r.clone(), InlineToken::new(EMOJI_TOKEN, text[r].to_owned())));
        let mut content = InputContent::new(text.clone());
        for (range, token) in known.into_iter().chain(emoji) {
            content = content.clone().with_token(range, token).unwrap_or(content);
        }
        let _ = s.set_tokens(content, cx);
    });
}

/// Text with the people in it as tokens, from what [`text::incoming`] found.
fn with_people((text, spans): (String, Vec<(std::ops::Range<usize>, String)>)) -> InputContent {
    let mut content = InputContent::new(text.clone());
    for (range, user) in spans {
        let token = InlineToken::new(user, text[range.clone()].to_owned());
        content = content.clone().with_token(range, token).unwrap_or(content);
    }
    content
}

/// The text field takes the colour of its caret and selection from the app. In a chat with a look of its
/// own it is told those of the chat, after it has made its choice and before it is drawn.
pub(crate) struct Tinted {
    pub field: AnyElement,
    pub input: Entity<TextareaState>,
    pub style: InputEditorStyle,
}
impl Element for Tinted {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let id = self.field.request_layout(window, cx);
        let style = self.style.clone();
        self.input.update(cx, |input, _| input.set_editor_style(style));
        (id, ())
    }
    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        self.field.prepaint(window, cx);
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.field.paint(window, cx);
    }
}

impl Focusable for Composer {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.voice.is_some() { self.bar.clone() } else { self.input.read(cx).focus_handle(cx) }
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let over = cx.hub().read(cx).chat_look(&self.chat);
        let look = cx.look().with_chat(&over);
        let t = look.t.clone();
        if let Some(closed) = self.closed(cx) {
            return self.render_closed(closed, &look, cx).into_any_element();
        }
        self.weigh(cx);
        let recording = self.voice.is_some();
        let above = col()
            .children(self.render_context(&look, cx))
            .when(!self.tray.is_empty(), |el| el.child(self.render_tray(&look, cx)));
        let count = self.render_count(&look, cx);
        // These float over the messages; only what is on them is solid, or glass.
        let sheet = |radius: f32| glass::sheet(Part::Field, radius, &look);
        let button = || div().relative().flex_none().rounded_full().child(sheet(TALL / 2.));

        let body = match look.a.composer {
            ComposerStyle::Capsule => row()
                .items_end()
                .gap(px(8.))
                .px(px(GUTTER))
                .py(px((FOOT - TALL) / 2.))
                .when(!recording, |el| el.child(button().child(self.plus(&look, cx))))
                .child(
                    grow()
                        .relative()
                        .rounded(px(TALL / 2.))
                        // The room of the line around it, which the surface draws.
                        .p(px(1.))
                        .child(sheet(TALL / 2.))
                        .child(above.relative())
                        .child(if recording {
                            self.render_voice(&look, cx)
                        } else {
                            row()
                                .items_end()
                                .min_h(px(TALL - 2.))
                                .pl(px(6.))
                                .pr(px(3.))
                                .child(self.render_field(&look, cx).py(px(1.)))
                                .children(self.once_button(32., cx).map(|b| div().py(px(3.)).child(b)))
                                .child(div().py(px(3.)).child(self.smiley(32., cx)))
                                .into_any_element()
                        })
                        .children(count),
                )
                .child(button().child(self.send_button(TALL, true, &look, window, cx))),
            ComposerStyle::Boxed => div().px(px(GUTTER)).pt(px(4.)).pb(px((FOOT - TALL) / 2.)).child(
                col()
                    .relative()
                    .w_full()
                    .rounded(px(10.))
                    .p(px(1.))
                    .child(sheet(10.))
                    .when(!recording, |el| {
                        el.child(row().px(px(6.)).py(px(4.)).border_b_1().border_color(t.line).child(self.toolbar(cx)))
                    })
                    .child(above.relative())
                    .map(|el| {
                        if recording {
                            return el.child(
                                row()
                                    .pr(px(8.))
                                    .py(px(4.))
                                    .child(grow().child(self.render_voice(&look, cx)))
                                    .child(self.send_button(32., true, &look, window, cx)),
                            );
                        }
                        el.child(row().px(px(4.)).child(self.render_field(&look, cx))).children(count).child(
                            row()
                                .gap(px(2.))
                                .px(px(6.))
                                .pb(px(6.))
                                .child(self.plus(&look, cx).size(32., 19.))
                                .child(self.smiley(32., cx))
                                .children(self.once_button(32., cx))
                                .child(div().flex_1())
                                .child(self.send_button(32., true, &look, window, cx)),
                        )
                    }),
            ),
            ComposerStyle::Flush => col().relative().border_t_1().border_color(t.line).map(|el| if look.on_glass { el.child(glass::sheet(Part::Strip, 0., &look)) } else { el.bg(t.panel) }).child(above.relative()).children(count).child(
                row()
                    .items_end()
                    // With the line above it as tall as the other strips at the bottom, glyphs on the gutter.
                    .gap(px(4.))
                    .px(px(GUTTER - (TALL - 21.) / 2.))
                    .pt(px((FOOT - TALL) / 2. - 1.))
                    .pb(px((FOOT - TALL) / 2.))
                    .map(|el| {
                        if recording {
                            return el.child(grow().child(self.render_voice(&look, cx)));
                        }
                        el.child(self.plus(&look, cx))
                            .child(self.render_field(&look, cx).py(px(2.)))
                            .children(self.once_button(TALL, cx))
                            .child(self.smiley(TALL, cx))
                    })
                    .child(self.send_button(TALL, false, &look, window, cx)),
            ),
        };

        div()
            .id("composer")
            .key_context("Composer")
            .relative()
            .w_full()
            .flex_none()
            .capture_action(cx.listener(|this, e: &Enter, window, cx| {
                // Enter on a button of the composer belongs to that button.
                if !this.input.read(cx).focus_handle(cx).is_focused(window) || this.input.read(cx).is_composing() {
                    return;
                }
                if !e.secondary && !e.shift && this.accept(None, window, cx) {
                    return cx.stop_propagation();
                }
                if e.secondary || (cx.settings().enter_sends && !e.shift) {
                    cx.stop_propagation();
                    this.send(window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                if this.move_popup(-1, cx) {
                    cx.stop_propagation();
                } else if this.input.read(cx).value().is_empty() && this.tray.is_empty() && this.edit.is_none() {
                    cx.stop_propagation();
                    cx.emit(ComposerEvent::EditLast);
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                if this.move_popup(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.accept(None, window, cx) {
                    cx.stop_propagation();
                } else if this.tray.len() > 1 {
                    cx.stop_propagation();
                    this.select((this.selected + 1) % this.tray.len(), window, cx);
                } else {
                    // Tab leaves the field, as everywhere else; it never types a tab.
                    cx.stop_propagation();
                    window.focus_next(cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, window, cx| {
                cx.stop_propagation();
                if this.tray.len() > 1 {
                    this.select((this.selected + this.tray.len() - 1) % this.tray.len(), window, cx);
                } else {
                    window.focus_prev(cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &Delete, window, cx| {
                if !this.tray.is_empty() && this.input.read(cx).value().is_empty() {
                    cx.stop_propagation();
                    this.remove(this.selected, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                if this.dismiss_popup(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &Bold, window, cx| this.mark("*", window, cx)))
            .on_action(cx.listener(|this, _: &Italic, window, cx| this.mark("_", window, cx)))
            .on_action(cx.listener(|this, _: &Strike, window, cx| this.mark("~", window, cx)))
            .on_action(cx.listener(|this, _: &Code, window, cx| this.mark("`", window, cx)))
            .when(recording, |el| {
                let el = el.role(Role::Group).aria_label("Recording a voice message. Enter: Send. Escape: Discard.");
                el.track_focus(&self.bar).on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                    if e.keystroke.key == "enter" && this.bar.is_focused(window) {
                        cx.stop_propagation();
                        this.send_voice(window, cx);
                    }
                }))
            })
            .child(body)
            .children(self.render_popup(&look, cx))
            .into_any_element()
    }
}
