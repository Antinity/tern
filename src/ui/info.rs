//! The panel at the right: a chat's details, media, starred messages, one message's receipts.

mod about;
mod channel;
mod details;
mod shared;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, DismissEvent, Div, Entity, EventEmitter, FontWeight, Image, ImageFormat,
    InteractiveElement, IntoElement, ListAlignment, ListState, ObjectFit, ParentElement, Render, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, div, img, prelude::FluentBuilder, px,
};
use gpui_component::input::{Escape, InputEvent, InputState, TextareaState};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::store::Store;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::{Close, popout, shell};
use crate::wa::Command;

#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    /// A chat, group or person.
    Chat(String),
    /// Photos, documents and links of a chat.
    Media(String),
    Starred(String),
    /// Who received and read one message, and its earlier versions.
    Message { chat: String, id: String },
}

impl Page {
    fn chat(&self) -> &str {
        match self {
            Page::Chat(c) | Page::Media(c) | Page::Starred(c) | Page::Message { chat: c, .. } => c,
        }
    }
}

/// What a group's inline editor is changing.
#[derive(Clone, Copy, PartialEq)]
enum Editing {
    Subject,
    Description,
}

pub struct Info {
    page: Page,
    /// The pages this one was opened from, inside the panel.
    back: Vec<Page>,
    /// The full member list, over the chat page.
    members: bool,
    /// How wide the panel is; in a narrow window it takes the place of the conversation. `measured` is what
    /// it was when it was last drawn, and `width` what the pictures are laid out for.
    width: f32,
    measured: Rc<Cell<f32>>,
    scroll: ScrollHandle,
    chat: Option<Arc<Chat>>,
    contact: Option<Contact>,

    note: Entity<TextareaState>,
    /// The note as it was last saved or read.
    noted: String,
    note_timer: Option<Task<()>>,
    editing: Option<Editing>,
    editor: Entity<TextareaState>,
    find: Entity<InputState>,

    strip: Vec<Message>,
    media_count: usize,
    starred: usize,
    tab: usize,
    shelf: Vec<Message>,
    rows: Vec<shared::Row>,
    list: ListState,
    message: Option<Box<details::Facts>>,
    failed: HashMap<String, String>,
    thumbs: RefCell<HashMap<String, Option<Arc<Image>>>>,
    _subs: Vec<Subscription>,
}
impl EventEmitter<DismissEvent> for Info {}

impl Info {
    pub fn new(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        let note = cx.new(|cx| TextareaState::new(window, cx).placeholder("Birthday, how you met, what to ask next"));
        let editor = cx.new(|cx| TextareaState::new(window, cx));
        let find = cx.new(|cx| InputState::new(window, cx).placeholder("Search members"));
        let subs = vec![
            cx.subscribe_in(&hub, window, Self::on_hub),
            cx.subscribe_in(&note, window, |this, _, e: &InputEvent, _, cx| match e {
                InputEvent::Change => {
                    // Saved shortly after the typing stops, not on every key.
                    this.note_timer = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(700)).await;
                        this.update(cx, |this, cx| this.save_note(cx)).ok();
                    }));
                    cx.notify()
                }
                InputEvent::Blur => this.save_note(cx),
                _ => {}
            }),
            cx.subscribe_in(&editor, window, |this, _, e: &InputEvent, _, cx| match e {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { secondary: true, .. } => this.save_edit(cx),
                _ => {}
            }),
            cx.subscribe_in(&find, window, |_, _, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify()
                }
            }),
        ];
        cx.on_release(|this, cx| {
            let text = this.note.read(cx).value().to_string();
            if text != this.noted {
                let chat = this.page.chat().to_owned();
                cx.hub().update(cx, |h, cx| h.set_note(&chat, &text, cx));
            }
        })
        .detach();
        let mut this = Self {
            page,
            back: vec![],
            members: false,
            width: WIDTH,
            measured: Rc::new(Cell::new(WIDTH)),
            scroll: ScrollHandle::new(),
            chat: None,
            contact: None,
            note,
            noted: String::new(),
            note_timer: None,
            editing: None,
            editor,
            find,
            strip: vec![],
            media_count: 0,
            starred: 0,
            tab: 0,
            shelf: vec![],
            rows: vec![],
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            message: None,
            failed: HashMap::new(),
            thumbs: RefCell::default(),
            _subs: subs,
        };
        this.load(true, window, cx);
        this
    }

    pub fn page(&self) -> &Page {
        &self.page
    }

    fn store(&self, cx: &App) -> Arc<Store> {
        cx.hub().read(cx).store.clone()
    }

    /// Opens a page inside the panel; the arrow in the header leads back.
    fn go(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.back.push(std::mem::replace(&mut self.page, page));
        self.scroll = ScrollHandle::new();
        self.load(true, window, cx);
    }

    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.members {
            self.members = false;
            cx.notify();
        } else if let Some(page) = self.back.pop() {
            self.page = page;
            self.scroll = ScrollHandle::new();
            self.load(true, window, cx);
        }
    }

    /// Leaves the innermost thing that is open in the panel; false when that is the panel itself.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.editing.take().is_some() {
            cx.notify();
            return true;
        }
        let nested = self.members || !self.back.is_empty();
        if nested {
            self.leave(window, cx);
        }
        nested
    }

    /// Reads what the page shows. `fresh` is false when only the data behind it changed.
    fn load(&mut self, fresh: bool, window: &mut Window, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let h = hub.read(cx);
        let jid = self.page.chat().to_owned();
        let store = h.store.clone();
        self.chat = h.chat(&jid).or_else(|| store.chat(&h.me.jid, &jid).ok().flatten().map(Arc::new));
        match &self.page {
            Page::Chat(_) => {
                self.contact = store.contact(&jid).ok().flatten();
                let visual = store.gallery(&jid, &[Kind::Image, Kind::Video, Kind::Gif], 1000).unwrap_or_default();
                self.media_count = visual.len();
                self.strip = visual.into_iter().take(STRIP_MOST).collect();
                self.starred = store.starred_in(&jid).unwrap_or_default().len();
                if fresh {
                    if ChatKind::of(&jid) == ChatKind::Group {
                        h.send(Command::Group(jid));
                    }
                    self.noted = self.chat.as_ref().map(|c| c.note.clone()).unwrap_or_default();
                    let text = self.noted.clone();
                    self.note.update(cx, |n, cx| n.set_value(text, window, cx));
                }
            }
            Page::Media(_) | Page::Starred(_) => self.load_shelf(fresh, &store, cx),
            Page::Message { id, .. } => self.message = details::Facts::read(&store, &jid, id).map(Box::new),
        }
        cx.notify();
    }

    fn on_hub(&mut self, _: &Entity<crate::hub::Hub>, event: &HubEvent, window: &mut Window, cx: &mut Context<Self>) {
        let jid = self.page.chat();
        match event {
            HubEvent::Messages(chat) if chat == jid => self.load(false, window, cx),
            HubEvent::Chats => {
                self.chat = cx.hub().read(cx).chat(jid).or_else(|| self.chat.take());
                if matches!(self.page, Page::Chat(_)) {
                    self.contact = cx.hub().read(cx).store.contact(jid).ok().flatten();
                }
                cx.notify()
            }
            HubEvent::Group(group) if group == jid => cx.notify(),
            HubEvent::Presence(who) if who == jid => cx.notify(),
            HubEvent::Activity(_) => {}
            HubEvent::Voice if self.tab == shared::VOICE => cx.notify(),
            HubEvent::InviteLink { group, link } if group == jid => crate::ui::nav::copy(link.clone(), "Invite link", window, cx),
            HubEvent::DownloadFailed { chat, id, error } if chat == jid => {
                self.failed.insert(id.clone(), error.clone());
                cx.notify()
            }
            _ => {}
        }
    }

    fn save_note(&mut self, cx: &mut Context<Self>) {
        self.note_timer = None;
        let text = self.note.read(cx).value().to_string();
        if text != self.noted {
            self.noted = text.clone();
            let chat = self.page.chat().to_owned();
            cx.hub().update(cx, |h, cx| h.set_note(&chat, &text, cx));
        }
    }

    /// A message's small picture, read from the archive once.
    fn thumb(&self, m: &Message, cx: &App) -> Option<Arc<Image>> {
        if !m.has_thumb {
            return None;
        }
        let mut cache = self.thumbs.borrow_mut();
        cache
            .entry(m.id.clone())
            .or_insert_with(|| {
                let bytes = self.store(cx).thumb(&m.chat, &m.id).ok().flatten()?;
                Some(Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)))
            })
            .clone()
    }

    /// A square picture of a message in a grid, filling its parent.
    fn tile(&self, m: &Message, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = cx.look().t.clone();
        let media = m.detail.media.clone().unwrap_or_default();
        let discreet = crate::settings::ActiveSettings::settings(&**cx).discreet;
        // A small original is sharper than its thumbnail; a large one would cost too much memory here.
        let original = media.path.clone().filter(|_| m.kind == Kind::Image && media.size < 1_500_000);
        let source: Option<gpui::ImageSource> = match original {
            Some(p) => Some(std::path::PathBuf::from(p).into()),
            None => self.thumb(m, cx).map(Into::into),
        };
        let (chat, id, ring) = (m.chat.clone(), m.id.clone(), t.accent);
        let (at, track) = anchor();
        let moving = matches!(m.kind, Kind::Video | Kind::Gif);
        let glyph = m.kind.icon().unwrap_or("image");
        div()
            .id(SharedString::from(format!("tile-{}", m.id)))
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(6.))
            .bg(t.field)
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.border_2().border_color(ring))
            .hover(|s| s.opacity(0.88))
            .role(Role::Button)
            .aria_label(format!("{} from {}", m.kind.label(), if m.from_me { "you" } else { &m.sender_name }))
            .map(|el| match source.filter(|_| !discreet) {
                Some(source) => el.child(img(source).absolute().top_0().left_0().size_full().rounded(px(6.)).object_fit(ObjectFit::Cover)),
                // In a small tile the glyph and the label would lie on each other, and the label says enough.
                None if moving => el,
                None => el.flex().items_center().justify_center().child(icon(glyph, 20., t.text3)),
            })
            .when(moving, |el| {
                let label = if m.kind == Kind::Gif { "GIF".to_owned() } else { clock(media.seconds) };
                el.child(
                    div()
                        .absolute()
                        .left(px(4.))
                        .bottom(px(4.))
                        .px(px(5.))
                        .rounded(px(5.))
                        .bg(gpui::black().opacity(0.6))
                        .text_color(gpui::white())
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(label),
                )
            })
            .child(track)
            .on_click(move |_, window, cx| crate::ui::nav::viewer(chat.clone(), id.clone(), Some(at.get()), window, cx))
    }

    fn header(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let group = self.chat.as_ref().is_some_and(|c| c.is_group());
        let channel = ChatKind::of(self.page.chat()) == ChatKind::Channel;
        let title = match &self.page {
            Page::Chat(_) if self.members => "Members",
            Page::Chat(_) if group => "Group info",
            Page::Chat(_) if channel => "Channel info",
            Page::Chat(_) => "Contact info",
            Page::Media(_) => "Media and docs",
            Page::Starred(_) if channel => "Starred posts",
            Page::Starred(_) => "Starred messages",
            Page::Message { .. } if channel => "Post info",
            Page::Message { .. } => "Message info",
        };
        let nested = self.members || !self.back.is_empty();
        // In a window of its own there is nothing at the left of it, and the lights of macOS are above it.
        let lights = if popout::is_one(window, cx) { shell::lights_width(true, cx) } else { px(0.) };
        let strip_below = self.members || matches!(self.page, Page::Media(_));
        bar()
            .pl(px(EDGE) + lights)
            .pr(shell::captions_width(cx) + px(EDGE))
            .relative()
            // Drawn over the bar, so that it takes nothing from its height. A field or tabs right below are
            // a part of the header and need no line.
            .when(!strip_below, |el| el.child(div().absolute().left_0().right_0().bottom_0().child(hairline(cx))))
            .child(if nested {
                icon_button("info-back", "arrow-left", "Back")
                    .on_bar()
                    .on_click(cx.listener(|this, _, window, cx| this.leave(window, cx)))
                    .into_any_element()
            } else {
                icon_button("info-close", "x", "Close").on_bar().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))).into_any_element()
            })
            .child(
                grow().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).overflow_hidden().whitespace_nowrap().text_ellipsis().child(title),
            )
    }
}

/// One row of the panel: what it is, its value, and where it leads.
fn line(id: impl Into<gpui::ElementId>, glyph: &str, label: impl Into<SharedString>, value: impl Into<SharedString>, danger: bool, cx: &App) -> Stateful<Div> {
    let t = &cx.look().t;
    let (label, value): (SharedString, SharedString) = (label.into(), value.into());
    let (hover, press, ring) = (t.hover, t.press, t.accent);
    row()
        .id(id)
        .min_h(px(40.))
        .mx(px(8.))
        .px(px(7.))
        .gap(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(px(13.))
        .text_color(if danger { t.danger } else { t.text })
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_color(ring))
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press))
        .role(Role::Button)
        .aria_label(if value.is_empty() { label.clone() } else { format!("{label}: {value}").into() })
        .child(icon(glyph, 18., if danger { t.danger } else { t.text2 }))
        .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(label)))
        .when(!value.is_empty(), |el| {
            el.child(
                div().relative().top(drop(13., 12.)).max_w(px(150.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(12.)).text_color(t.text2).child(words(value)),
            )
        })
}

/// How wide the shell draws the panel beside a conversation.
const WIDTH: f32 = 340.;
/// Between two pictures of a strip or grid.
const TILE_GAP: f32 = 4.;
/// Pictures in the strip of the widest panel.
const STRIP_MOST: usize = 16;

/// About how large a picture in the strip is. Six of 48 fill the usual panel exactly, and must do so too when it
/// is drawn a fraction of a pixel narrower.
const STRIP_TILE: f32 = 46.;

/// How many pictures of about `want` fill a panel from gutter to gutter, and how large each is then.
fn tiles(width: f32, want: f32) -> (usize, f32) {
    let room = width - 2. * GUTTER;
    let n = ((room + TILE_GAP) / (want + TILE_GAP)).floor().max(1.);
    (n as usize, (room - (n - 1.) * TILE_GAP) / n)
}

/// The thin gap between groups of rows.
fn gap(cx: &App) -> Div {
    div().flex_none().h(px(1.)).mx(px(GUTTER)).my(px(8.)).bg(cx.look().t.line)
}

fn at(e: &ClickEvent) -> gpui::Point<gpui::Pixels> {
    e.position()
}

impl Render for Info {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.width != self.measured.get() {
            self.width = self.measured.get();
            self.arrange();
        }
        let body: AnyElement = match &self.page {
            Page::Chat(_) if self.members => self.member_list(cx),
            Page::Chat(_) => self.about(cx),
            Page::Media(_) => self.media(cx),
            Page::Starred(_) => self.starred_list(cx),
            Page::Message { .. } => self.details(cx),
        };
        let (this, measured) = (cx.weak_entity(), self.measured.clone());
        col()
            .relative()
            .size_full()
            .min_h_0()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                // Escape in a field that only exists for an edit ends the edit.
                if this.editing.is_some() {
                    cx.stop_propagation();
                    this.escape(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                if !this.escape(window, cx) {
                    cx.propagate()
                }
            }))
            // The pictures are laid out from the width, so a new one needs another frame.
            .child(
                gpui::canvas(
                    move |b, window, _| {
                        let width = f32::from(b.size.width);
                        if measured.replace(width) != width {
                            window.on_next_frame(move |_, cx| {
                                this.update(cx, |_, cx| cx.notify()).ok();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(self.header(window, cx))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_fill_the_panel_from_gutter_to_gutter() {
        assert_eq!((tiles(340., STRIP_TILE), tiles(340., 98.)), ((6, 48.), (3, 100.)));
        assert_eq!((tiles(339.4, STRIP_TILE).0, tiles(339.4, 98.).0), (6, 3));
        for width in [340., 408., 628., 688.] {
            let (n, side) = tiles(width, 98.);
            assert!(side >= 98. && (n as f32 * (side + TILE_GAP) - TILE_GAP - (width - 2. * GUTTER)).abs() < 0.01, "{width}: {n} of {side}");
        }
        assert!(tiles(688., STRIP_TILE).0 <= STRIP_MOST);
    }
}
