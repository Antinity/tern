//! Channels on the page of updates: the ones I follow, what can be done with one, and how to find another.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Image, ImageFormat,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Svg, Task, Window, div, img, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::ActiveLook;
use crate::ui::dialogs::problem;
use crate::ui::info::Page;
use crate::ui::kit::{self, *};
use crate::ui::nav::{self, Menu};
use crate::ui::sidebar::open_now;
use crate::ui::sidebar::row::{beside, frame, line, lines, when, words};
use crate::ui::{SearchChat, ToggleInfo, extras, fmt, keys};
use crate::wa::Command;
use crate::wa::live::channel_code;

/// The mark of a channel that WhatsApp has looked into.
pub fn seal(size: f32, cx: &App) -> Svg {
    icon("seal-check-fill", size, cx.look().t.accent_ink)
}

pub fn followers(facts: &ChannelFacts) -> String {
    fmt::plural(facts.followers as usize, "follower")
}

// ---- what can be done with one --------------------------------------------------------------------

/// A channel is silent until somebody wants to hear of it, so this is one step and not a question of how long.
pub fn mute(jid: &str, on: bool, cx: &App) {
    cx.hub().read(cx).send(Command::Mute { chat: jid.to_owned(), until: if on { i64::MAX } else { 0 } });
}

pub fn copy_link(facts: &ChannelFacts, window: &mut Window, cx: &mut App) {
    match facts.link() {
        Some(link) => nav::copy(link, "Link", window, cx),
        None => nav::toast(nav::Toast::error("The link of this channel is not known yet. Try again when Tern is connected."), window, cx),
    }
}

pub fn ask_unfollow(jid: String, window: &mut Window, cx: &mut App) {
    let title = format!("Unfollow {}?", private(&cx.hub().read(cx).name(&jid), cx));
    let text = "Its posts disappear from this computer, also the ones with a star. With its link you can follow it again.";
    nav::confirm(title, text, "Unfollow", move |_, cx| cx.hub().read(cx).send(Command::UnfollowChannel(jid.clone())), window, cx)
}

/// The menu of a channel. `inside` is set in the header of its conversation, and says whether there was no room
/// for the button that searches.
pub fn channel_menu(channel: &Channel, inside: Option<bool>, cx: &App) -> Menu {
    let jid = channel.chat.jid.clone();
    let id = || jid.clone();
    let muted = channel.chat.is_muted(now());
    let (open, read, quiet, gone, link) = (id(), id(), id(), id(), channel.facts.clone());
    let (about, media, stars, look) = (id(), id(), id(), id());
    Menu::new()
        .when(inside.is_none(), |m| m.item("chat-circle", "Open", move |window, cx| nav::open_chat(open.clone(), window, cx)))
        .when(inside == Some(true), |m| {
            m.item("magnifying-glass", "Search in this channel", |window, cx| window.dispatch_action(Box::new(SearchChat), cx)).keys(&keys::of::<SearchChat>(cx)).line()
        })
        .when(channel.chat.unread > 0, |m| m.item("envelope-open", "Mark as read", move |_, cx| cx.hub().read(cx).send(Command::MarkRead(read.clone()))))
        .item("info", "Channel info", move |window, cx| {
            if inside.is_none() {
                nav::open_chat(about.clone(), window, cx);
            }
            nav::info(Page::Chat(about.clone()), window, cx)
        })
        .keys(&if inside.is_some() { keys::of::<ToggleInfo>(cx) } else { "".into() })
        .when(inside.is_some(), |m| {
            m.item("image", "Media and docs", move |window, cx| nav::info(Page::Media(media.clone()), window, cx))
                .item("star", "Starred posts", move |window, cx| nav::info(Page::Starred(stars.clone()), window, cx))
        })
        .line()
        .item(if muted { "bell" } else { "bell-slash" }, if muted { "Unmute" } else { "Mute" }, move |_, cx| mute(&quiet, !muted, cx))
        .item("link", "Copy link", move |window, cx| copy_link(&link, window, cx))
        .when(inside.is_some(), |m| m.item("palette", "Look of this channel", move |window, cx| extras::chat_look(look.clone(), window, cx)))
        .line()
        .item("sign-out", "Unfollow", move |window, cx| ask_unfollow(gone.clone(), window, cx))
        .danger()
}

/// What stands in the place of the message field besides the reason that there is none.
pub fn bar_buttons(jid: &str, cx: &App) -> Vec<AnyElement> {
    let Some(channel) = cx.hub().read(cx).channel(jid).cloned() else { return vec![] };
    let muted = channel.chat.is_muted(now());
    let (quiet, gone) = (jid.to_owned(), jid.to_owned());
    let tip_ = if muted { "Tell me about new posts" } else { "No longer tell me about new posts" };
    vec![
        div()
            .id("mute-tip")
            .tooltip(tip(tip_, None))
            .child(
                button("channel-mute", if muted { "Unmute" } else { "Mute" })
                    .small()
                    .icon(if muted { "bell" } else { "bell-slash" })
                    .on_click(move |_, _, cx| mute(&quiet, !muted, cx)),
            )
            .into_any_element(),
        button("channel-unfollow", "Unfollow").small().on_click(move |_, window, cx| ask_unfollow(gone.clone(), window, cx)).into_any_element(),
    ]
}

// ---- the list ---------------------------------------------------------------------------------------

/// The channels, below the status updates.
pub(super) fn section(cx: &App) -> gpui::Div {
    let open = open_now(cx);
    let channels = cx.hub().read(cx).channels.clone();
    col()
        .child(
            row()
                .px(px(GUTTER))
                // As high as the other headings, with a button on their line whose words end on the gutter.
                .pt(px(12.))
                .child(grow().child(heading("Channels", cx)))
                .child(div().flex_none().mr(px(-11.)).child(button("find-channel", "Find a channel").quiet().small().on_click(|_, window, cx| find(window, cx)))),
        )
        .when(channels.is_empty(), |el| {
            el.child(div().px(px(GUTTER)).py(px(4.)).child(hint("Follow a channel, and its posts show up here.", cx)))
        })
        .children(channels.iter().map(|c| one(c, open.as_deref() == Some(c.chat.jid.as_str()), cx)))
}

fn one(channel: &Arc<Channel>, selected: bool, cx: &App) -> AnyElement {
    let look = cx.look().clone();
    let t = look.t.clone();
    let chat = &channel.chat;
    let name = private(&chat.name, cx);
    let muted = chat.is_muted(now());
    let new = chat.unread > 0;
    let size = f32::from(look.row_avatar());
    let (first, second, between) = lines(&look);
    let (glyph, last) = match &chat.preview {
        None => (None, "No posts yet".into()),
        Some(p) if p.deleted => (Some("prohibit"), "This post was deleted".into()),
        Some(p) => (p.kind.icon(), private(&words(p.kind, &p.text), cx)),
    };
    let said = format!(
        "{name}, {}channel, {}",
        if channel.facts.verified { "verified " } else { "" },
        if new { fmt::plural(chat.unread as usize, "new post") } else { "nothing new".into() }
    );
    let (at, track) = anchor();
    let inner = row().relative().size_full().min_w_0().gap(px(12.)).child(track).child(avatar(&chat.jid, &chat.name, chat.avatar.as_deref(), size)).child(
        col()
            .flex_1()
            .min_w_0()
            .gap(px(between))
            .child(
                row()
                    .h(px(first))
                    .gap(px(8.))
                    .child(
                        grow().flex().items_center().gap(px(4.)).child(
                            line(kit::words(name))
                                .text_size(px(14.))
                                .line_height(px(first))
                                .font_weight(if new { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                .text_color(if selected { t.selected_text } else { t.text }),
                        )
                        .when(channel.facts.verified, |el| el.child(seal(15., cx))),
                    )
                    .child(when(fmt::row(chat.last_ts, now(), cx.settings().clock_24h), t.text3)),
            )
            .child(
                row()
                    .h(px(second))
                    .gap(px(8.))
                    .text_size(px(13.))
                    .line_height(px(second))
                    .text_color(t.text2)
                    .child(grow().flex().items_center().gap(px(4.)).when_some(glyph, |el, g| el.child(icon(g, 14., t.text3))).child(line(kit::words(last))))
                    // Silence is the rule here, so the other thing has a sign.
                    .when(!muted, |el| el.child(icon("bell-fill", 13., t.text3)))
                    .when(new, |el| el.child(count(chat.unread, muted, cx).relative().top(drop(13., 11.)))),
            ),
    );
    let (jid, by_pointer, by_key) = (chat.jid.clone(), channel.clone(), channel.clone());
    frame(&look, selected, false, "channel", inner)
        .id(SharedString::from(format!("channel-{}", chat.jid)))
        .cursor_pointer()
        .tab_index(0)
        .rounded(px(12.))
        .focus_visible(move |s| s.bg(t.press))
        .role(Role::Button)
        .aria_label(said)
        .aria_selected(selected)
        .on_click(move |_, window, cx| nav::open_chat(jid.clone(), window, cx))
        .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            nav::menu(channel_menu(&by_pointer, None, cx), e.position, window, cx)
        })
        .on_key_down(move |e: &KeyDownEvent, window, cx| {
            if e.keystroke.key == "menu" || (e.keystroke.key == "f10" && e.keystroke.modifiers.shift) {
                cx.stop_propagation();
                nav::menu(channel_menu(&by_key, None, cx), beside(at.get(), cx.look()), window, cx)
            }
        })
        .into_any_element()
}

// ---- finding one -------------------------------------------------------------------------------------

/// Nothing is looked up while a link is still being typed.
const TYPED: Duration = Duration::from_millis(350);

pub fn find(window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| Find::new(window, cx));
    nav::dialog(view, window, cx)
}

pub struct Find {
    link: Entity<InputState>,
    /// The link that was looked up last, and what it leads to once that is known.
    asked: Option<String>,
    answer: Option<Result<Option<FoundChannel>, String>>,
    picture: Option<Arc<Image>>,
    /// It is being followed.
    busy: bool,
    wait: Option<Task<()>>,
    _subs: Vec<Subscription>,
}
impl EventEmitter<DismissEvent> for Find {}
impl Focusable for Find {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.link.read(cx).focus_handle(cx)
    }
}

fn picture(bytes: &[u8]) -> Arc<Image> {
    let format = match bytes.get(..4) {
        Some([0x89, b'P', ..]) => ImageFormat::Png,
        Some(b"RIFF") => ImageFormat::Webp,
        _ => ImageFormat::Jpeg,
    };
    Arc::new(Image::from_bytes(format, bytes.to_vec()))
}

impl Find {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let link = cx.new(|cx| InputState::new(window, cx).placeholder("https://whatsapp.com/channel/…"));
        let hub = cx.hub();
        let subs = vec![
            cx.subscribe_in(&link, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => this.typed(cx),
                InputEvent::PressEnter { .. } if this.answer.is_some() => this.go(window, cx),
                InputEvent::PressEnter { .. } => this.look(cx),
                _ => {}
            }),
            cx.subscribe_in(&hub, window, |this, _, e: &HubEvent, _, cx| {
                match e {
                    HubEvent::ChannelFound { query, found } if this.asked.as_ref() == Some(query) => {
                        let bytes = found.as_ref().ok().and_then(|f| f.as_ref()?.picture.clone());
                        this.picture = bytes.map(|b| picture(&b));
                        this.answer = Some(found.clone());
                    }
                    // What went wrong is said in the corner.
                    HubEvent::Error(_) if this.busy => this.busy = false,
                    _ => return,
                }
                cx.notify()
            }),
        ];
        Self { link, asked: None, answer: None, picture: None, busy: false, wait: None, _subs: subs }
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        (self.asked, self.answer, self.picture, self.busy) = (None, None, None, false);
        self.wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPED).await;
            this.update(cx, |this, cx| this.look(cx)).ok();
        }));
        cx.notify();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let link = self.link.read(cx).value().trim().to_owned();
        if channel_code(&link).is_some() && self.asked.as_ref() != Some(&link) {
            (self.asked, self.answer) = (Some(link.clone()), None);
            cx.hub().read(cx).send(Command::FindChannel(link));
            cx.notify();
        }
    }

    fn found(&self) -> Option<&FoundChannel> {
        self.answer.as_ref()?.as_ref().ok()?.as_ref()
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = self.found().filter(|_| !self.busy) else { return };
        let jid = found.facts.jid.clone();
        if found.followed {
            return nav::open_chat(jid, window, cx);
        }
        // Once it is followed it is opened, and that closes this.
        self.busy = true;
        cx.hub().read(cx).send(Command::FollowChannel(jid));
        cx.notify();
    }

    fn card(&self, found: &FoundChannel, cx: &App) -> impl IntoElement + use<> {
        const FACE: f32 = 48.;
        let look = cx.look();
        let t = &look.t;
        let facts = &found.facts;
        let face = match self.picture.clone().filter(|_| !cx.settings().discreet) {
            Some(picture) => img(picture).size(px(FACE)).flex_none().rounded(look.avatar_radius(px(FACE))).object_fit(ObjectFit::Cover).into_any_element(),
            None => avatar(&facts.jid, &facts.name, None, FACE).into_any_element(),
        };
        col()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(12.))
            .border_1()
            .border_color(t.line)
            .bg(t.text.opacity(if look.dark { 0.035 } else { 0.018 }))
            .child(
                row().gap(px(12.)).child(face).child(
                    grow()
                        .child(
                            row()
                                .gap(px(4.))
                                .child(line(shown(&facts.name, cx)).text_size(px(15.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD))
                                .when(facts.verified, |el| el.child(seal(16., cx))),
                        )
                        .child(hint(if found.followed { format!("{}, you too", followers(facts)) } else { followers(facts) }, cx)),
                ),
            )
            .when(!facts.about.trim().is_empty(), |el| {
                el.child(div().text_size(px(13.)).line_height(px(19.)).text_color(t.text2).line_clamp(5).child(shown(facts.about.trim(), cx)))
            })
    }
}

impl Render for Find {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.link.read(cx).value();
        let good = channel_code(&text).is_some();
        let typing = !text.trim().is_empty();
        let followed = self.found().map(|f| f.followed);
        let below = match &self.answer {
            _ if !typing => None,
            _ if !good => Some(problem("The link of a channel looks like https://whatsapp.com/channel/ followed by a code.", cx)),
            None => Some(row().gap(px(8.)).h(px(20.)).child(spinner(15., cx.look().t.text2, cx)).child(hint("Looking it up", cx)).into_any_element()),
            Some(Err(why)) => Some(problem(why.clone(), cx)),
            Some(Ok(None)) => Some(problem("There is no channel behind this link. It may have been deleted, or a part of the link is missing.", cx)),
            Some(Ok(Some(found))) => Some(self.card(found, cx).into_any_element()),
        };
        kit::dialog("Find a channel", 440., cx)
            .child(hint("Paste the link of a channel to see what it is. Its page on WhatsApp has one under Share, and many websites show theirs.", cx))
            .child(field(&self.link, Some("link"), cx))
            .when_some(below, |d, below| d.child(below))
            .action(button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
            .action(
                button("follow", if followed == Some(true) { "Open" } else { "Follow" })
                    .primary()
                    .busy(self.busy)
                    .disabled(followed.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.go(window, cx))),
            )
    }
}
