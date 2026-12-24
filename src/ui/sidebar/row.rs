//! One chat in the list: what it says, its marks, its menu, and dragging it onto a folder.

use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use super::Sidebar;
use crate::hub::{ActiveHub, Hub};
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::{ActiveLook, Density, ListStyle, Look, Ticks, readable};
use crate::ui::info::Page;
use crate::ui::kit::*;
use crate::ui::nav::{self, Menu, Toast};
use crate::ui::glass::{self, Part};
use crate::ui::{dialogs, fmt, popout};
use crate::wa::Command;

/// The first line of a message as plain text: a list has no room for bold or code.
pub fn plain(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && *l != "```").unwrap_or_default();
    let line = line.strip_prefix("> ").unwrap_or(line).replace('`', "");
    let chars: Vec<char> = line.chars().collect();
    let word = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_some_and(|c| c.is_alphanumeric());
    let space = |i: usize| chars.get(i).is_none_or(|c| c.is_whitespace());
    let mut drop = vec![false; chars.len()];
    for mark in ['*', '_', '~'] {
        let mut i = 0;
        while i < chars.len() {
            // A pair hugs its words, so "2 * 3 * 4" and "snake_case_name" stay as they are.
            if chars[i] == mark && !word(i.checked_sub(1)) && !space(i + 1) {
                let end = (i + 2..chars.len()).find(|&e| chars[e] == mark && !space(e - 1) && !word(Some(e + 1)));
                if let Some(end) = end {
                    (drop[i], drop[end]) = (true, true);
                    i = end;
                }
            }
            i += 1;
        }
    }
    chars.iter().zip(&drop).filter(|(_, d)| !**d).map(|(c, _)| c).collect()
}

/// A whole message without its formatting signs, line by line, for places that show it as plain text.
pub fn clean(text: &str) -> String {
    text.lines().filter(|l| l.trim() != "```").map(|l| if l.trim().is_empty() { String::new() } else { plain(l) }).collect::<Vec<_>>().join("\n")
}

/// The words of a message as a list shows them: its text, or what kind of thing it is.
pub fn words(kind: Kind, text: &str) -> String {
    let text = plain(text);
    if text.is_empty() { kind.label().to_owned() } else { text }
}

/// "Lena" for "Lena Vos"; a phone number stays whole.
pub fn first_name(name: &str) -> &str {
    if name.starts_with('+') { name } else { name.split_whitespace().next().unwrap_or(name) }
}

/// How far my own message got, in the manner the look asks for.
pub fn ticks(status: Delivery, look: &Look) -> Option<AnyElement> {
    let t = &look.t;
    let read = readable(t.read, t.sidebar, 3.);
    let glyph = |name: &str, color| Some(icon(name, 14., color).into_any_element());
    match (status, look.a.ticks) {
        // Trouble and waiting are always shown, also by a look without ticks.
        (Delivery::Failed, _) => glyph("warning-circle-fill", t.danger),
        (Delivery::Pending, _) => glyph("clock", t.text3),
        (_, Ticks::Hidden) => None,
        (Delivery::Sent, Ticks::Checks) => glyph("check-bold", t.text3),
        (Delivery::Delivered, Ticks::Checks) => glyph("checks-bold", t.text3),
        (_, Ticks::Checks) => glyph("checks-bold", read),
        (Delivery::Sent, Ticks::Circles) => glyph("check-circle", t.text3),
        (Delivery::Delivered, Ticks::Circles) => glyph("check-circle-fill", t.text3),
        (_, Ticks::Circles) => glyph("check-circle-fill", t.accent_ink),
        (s, Ticks::Words) => {
            let word = match s {
                Delivery::Sent => "Sent",
                Delivery::Delivered => "Delivered",
                _ => "Read",
            };
            Some(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(t.text3).child(format!("{word} ·")).into_any_element())
        }
    }
}

/// A chat being carried to a folder.
#[derive(Clone)]
pub struct Dragged {
    pub jid: String,
    name: SharedString,
}

/// What is seen at the pointer while a row is carried.
pub struct Ghost {
    pub icon: &'static str,
    pub name: SharedString,
    /// Where in the row it was picked up; the ghost sits at the pointer, not at the row's corner.
    pub at: Point<Pixels>,
}
impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().on_glass();
        let t = &look.t;
        div().pl(self.at.x + px(10.)).pt(self.at.y + px(6.)).child(
            glass::card(row(), Part::Menu, 16., &look)
                .gap(px(7.))
                .h(px(32.))
                .max_w(px(220.))
                .px(px(11.))
                .font(crate::ui::font())
                .text_size(px(13.))
                .text_color(t.text)
                .child(icon(self.icon, 15., t.accent_ink))
                .child(line(crate::ui::kit::words(self.name.clone()))),
        )
    }
}

/// Leaves the conversation when what was done to it means it should no longer be on screen.
fn leave(jid: &str, window: &mut Window, cx: &mut App) {
    let jid = jid.to_owned();
    nav::shell(window, cx, move |s, window, cx| {
        if s.here(cx).as_deref() == Some(&jid) {
            s.close_chat(window, cx);
        }
        popout::shut_chat(&jid, cx);
    });
}

/// A chat the way a question names it.
fn the_chat(jid: &str, cx: &App) -> String {
    let hub = cx.hub();
    let hub = hub.read(cx);
    let name = private(&hub.name(jid), cx);
    match ChatKind::of(jid) {
        ChatKind::Direct if hub.is_me(jid) => "the chat with yourself".to_owned(),
        ChatKind::Direct => format!("the chat with {name}"),
        _ => name,
    }
}
pub fn ask_clear(jid: String, window: &mut Window, cx: &mut App) {
    let title = format!("Clear {}?", the_chat(&jid, cx));
    let text = "All its messages are removed from your devices. The chat itself stays in the list.";
    nav::confirm(title, text, "Clear messages", move |_, cx| cx.hub().read(cx).send(Command::Clear { chat: jid.clone() }), window, cx)
}
pub fn ask_delete(jid: String, window: &mut Window, cx: &mut App) {
    let title = format!("Delete {}?", the_chat(&jid, cx));
    let verb = if ChatKind::of(&jid) == ChatKind::Group { "Delete group" } else { "Delete chat" };
    let then = move |window: &mut Window, cx: &mut App| {
        cx.hub().read(cx).send(Command::DeleteChat { chat: jid.clone() });
        leave(&jid, window, cx)
    };
    nav::confirm(title, "The chat and all its messages are removed from your devices. This cannot be undone.", verb, then, window, cx)
}
pub fn ask_leave(jid: String, window: &mut Window, cx: &mut App) {
    let title = format!("Leave {}?", the_chat(&jid, cx));
    let text = "You no longer receive messages from this group, and keep the ones you have. Only its admins can see that you left.";
    nav::confirm(title, text, "Leave group", move |_, cx| cx.hub().read(cx).send(Command::LeaveGroup(jid.clone())), window, cx)
}
/// Whether I am no longer in a group. A list without me says so; an empty one only that it is not known.
pub fn has_left(group: &GroupInfo) -> bool {
    group.left || (!group.members.is_empty() && !group.members.iter().any(|m| m.me))
}

/// Everything that can be done to a chat from the list.
pub fn chat_menu(chat: &Arc<Chat>, cx: &App) -> Menu {
    fn send(command: Command) -> impl Fn(&mut Window, &mut App) + 'static {
        move |_, cx| cx.hub().read(cx).send(command.clone())
    }
    let hub = cx.hub();
    let hub = hub.read(cx);
    let jid = chat.jid.clone();
    let id = || jid.clone();
    let unread = chat.unread > 0 || chat.marked_unread;
    let muted = chat.is_muted(now());
    let group = chat.is_group();
    let left = hub.groups.get(&jid).is_some_and(|g| has_left(g));
    let myself = hub.is_me(&jid);

    let mut folders = Menu::new();
    for f in &hub.folders {
        let (jid, folder, on) = (id(), f.id, chat.folders.contains(&f.id));
        folders = folders
            .item("folder", f.name.clone(), move |_, cx| {
                let jid = jid.clone();
                cx.hub().update(cx, |h, cx| h.set_in_folder(folder, &jid, !on, cx))
            })
            .checked(on);
    }
    let new = id();
    folders = folders.line().item("folder-plus", "New folder", move |w, cx| dialogs::folders(Some(new.clone()), w, cx));

    let (open, info, mute, fav, lock, wipe, gone, away) = (id(), id(), id(), id(), id(), id(), id(), id());
    let (favorite, locked) = (chat.favorite, chat.locked);
    let own = id();
    let menu = Menu::new()
        .item("chat-circle", "Open", move |w, cx| nav::open_chat(open.clone(), w, cx))
        .item("arrow-square-out", "Open in its own window", move |w, cx| popout::open(own.clone(), w, cx));
    let menu = if unread {
        menu.item("envelope-open", "Mark as read", send(Command::MarkRead(id())))
    } else {
        menu.item("envelope-simple", "Mark as unread", move |w, cx| {
            cx.hub().read(cx).send(Command::MarkUnread(away.clone()));
            leave(&away, w, cx)
        })
    };
    let menu = menu.when(hub.waiting.contains(&jid), |menu| {
        let jid = id();
        menu.item("check-circle", "Nothing to answer", move |w, cx| {
            cx.hub().update(cx, |h, cx| h.settle(&jid, true, cx));
            let jid = jid.clone();
            let back = move |_: &mut Window, cx: &mut App| cx.hub().update(cx, |h, cx| h.settle(&jid, false, cx));
            nav::toast(Toast::new("Taken out until something new comes").action("Undo", back), w, cx)
        })
    });
    let menu = if chat.pinned > 0 {
        menu.item("push-pin-slash", "Unpin", send(Command::PinChat { chat: id(), on: false }))
    } else {
        menu.item("push-pin", "Pin", send(Command::PinChat { chat: id(), on: true }))
    };
    let menu = if myself {
        // I am not told about what I write to myself.
        menu
    } else if muted {
        menu.item("bell", "Unmute", send(Command::Mute { chat: id(), until: 0 }))
    } else {
        menu.item("bell-slash", "Mute", move |w, cx| dialogs::mute(mute.clone(), w, cx))
    };
    let menu = menu
        .item(
            if favorite { "heart-fill" } else { "heart" },
            if favorite { "Remove from favourites" } else { "Add to favourites" },
            move |_, cx| {
                let jid = fav.clone();
                cx.hub().update(cx, |h, cx| h.set_favorite(&jid, !favorite, cx))
            },
        )
        .sub("folder", "Add to folder", folders)
        .line()
        .item("archive", if chat.archived { "Unarchive" } else { "Archive" }, send(Command::Archive { chat: id(), on: !chat.archived }))
        .item(if locked { "lock-open" } else { "lock" }, if locked { "Unlock chat" } else { "Lock chat" }, move |w, cx| {
            let jid = lock.clone();
            cx.hub().update(cx, |h, cx| h.set_locked(&jid, !locked, cx));
            if !locked {
                leave(&lock, w, cx);
                let text = if cx.settings().lock_code.is_some() {
                    "Chat moved to Locked chats"
                } else {
                    "Chat hidden in Locked chats. Set a passcode in Settings to protect it."
                };
                nav::toast(Toast::new(text).icon("lock"), w, cx);
            }
        })
        .item("info", if group { "Group info" } else { "Chat info" }, move |w, cx| {
            nav::open_chat(info.clone(), w, cx);
            nav::info(Page::Chat(info.clone()), w, cx)
        })
        .line();
    let menu = menu.item("minus", "Clear messages", move |w, cx| ask_clear(wipe.clone(), w, cx));
    if group && !left {
        menu.item("sign-out", "Leave group", move |w, cx| ask_leave(gone.clone(), w, cx)).danger()
    } else {
        menu.item("trash", if group { "Delete group" } else { "Delete chat" }, move |w, cx| ask_delete(gone.clone(), w, cx)).danger()
    }
}

/// The surface of a row in the list style the look asks for. `inner` is what is on it: in every style it
/// stands on the gutters, so that rows, headings and search fields share their edges.
pub fn frame(look: &Look, selected: bool, focused: bool, group: &'static str, inner: impl IntoElement) -> gpui::Div {
    let t = look.t.clone();
    let h = look.row_height();
    let on = |el: gpui::Div, rest: gpui::Hsla| {
        let hover = if selected { t.selected } else { t.hover };
        let el = el.bg(if selected { t.selected } else { rest }).group_hover(group, move |s| s.bg(hover));
        if focused { ringed(el, t.accent_ink) } else { el }
    };
    let clear = gpui::transparent_black();
    let base = row().group(group).w_full().h(h).flex_none();
    match look.a.list {
        ListStyle::Inset => base
            .px(px(8.))
            .py(px(1.))
            .child(on(row().size_full().min_w_0().px(px(7.)).rounded(px(10.)).border_1().border_color(clear), clear).child(inner)),
        ListStyle::Edge => base.child(
            on(row().relative().size_full().min_w_0().px(px(GUTTER - 1.)).border_1().border_color(clear), clear)
                .child(inner)
                .child(div().absolute().bottom_0().right_0().left(look.row_avatar() + px(GUTTER - 1. + 12.)).h(px(1.)).bg(t.line)),
        ),
        ListStyle::Cards => base.px(px(8.)).py(px(3.)).child(
            on(
                row()
                    .size_full()
                    .min_w_0()
                    .px(px(7.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(t.line),
                t.text.opacity(if look.dark { 0.035 } else { 0.018 }),
            )
            .child(inner),
        ),
    }
}

/// Heights of the two lines of a row and the space between them, as dense as the look asks for. The
/// second has room for the round count.
pub fn lines(look: &Look) -> (f32, f32, f32) {
    if look.a.list_density == Density::Compact { (17., 19., 0.) } else { (20., 19., 1.) }
}

/// The time at the end of a row's first line, on the baseline of the name.
pub fn when(text: impl Into<SharedString>, color: gpui::Hsla) -> gpui::Div {
    div().relative().top(drop(14., 12.)).flex_none().text_size(px(12.)).text_color(color).child(text.into())
}

/// The words of a row, to open its menu beside it and leave the picture in sight.
pub fn beside(mut row: Bounds<Pixels>, look: &Look) -> Bounds<Pixels> {
    let inset = px(GUTTER + 12.) + look.row_avatar();
    row.origin.x += inset;
    row.size.width -= inset;
    row
}

/// One line that is cut short with an ellipsis.
pub fn line(child: impl IntoElement) -> gpui::Div {
    div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(child)
}

/// The second line: who is typing, a draft, or the last message.
fn preview(chat: &Chat, hub: &Hub, look: &Look, cx: &App) -> AnyElement {
    let t = &look.t;
    let base = grow().flex().items_center().gap(px(4.));
    if let Some((who, activity)) = hub.activity(&chat.jid) {
        let doing = if activity == Activity::Recording { "recording…" } else { "typing…" };
        let text = if chat.is_group() {
            let name = hub.name(who);
            format!("{} is {doing}", private(first_name(&name), cx))
        } else {
            doing.to_owned()
        };
        return base.text_color(t.accent_ink).child(line(crate::ui::kit::words(text))).into_any_element();
    }
    let draft = plain(&chat.draft);
    if !draft.is_empty() {
        return base
            .child(div().flex_none().text_color(t.accent_ink).child("Draft:"))
            .child(line(shown(&draft, cx)))
            .into_any_element();
    }
    let Some(p) = &chat.preview else {
        return base.text_color(t.text3).child(line(if chat.is_group() { "No messages yet" } else { "Say hello" })).into_any_element();
    };
    if p.deleted {
        let text = if p.from_me { "You deleted this message" } else { "This message was deleted" };
        return base
            .text_color(t.text3)
            .child(icon("prohibit", 13., t.text3))
            .child(line(text).italic())
            .into_any_element();
    }
    let plainly = matches!(p.kind, Kind::Notice | Kind::Call);
    let who = (chat.is_group() && !plainly)
        .then(|| if p.from_me { "You:".to_owned() } else { format!("{}:", private(first_name(&p.sender), cx)) });
    let missed = p.kind == Kind::Call && p.text.starts_with("Missed");
    let tint = if missed { t.danger } else { t.text3 };
    base.when_some(p.from_me.then(|| ticks(p.status, look)).flatten().filter(|_| !plainly), |el, tick| el.child(tick))
        .when_some(who, |el, who| el.child(div().flex_none().max_w(px(110.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(crate::ui::kit::words(who))))
        .when_some(p.kind.icon(), |el, name| el.child(icon(name, 14., tint)))
        .child(line(shown(&words(p.kind, &p.text), cx)))
        .into_any_element()
}

/// The second line as it is said. [`preview`] draws the same.
fn preview_in_words(chat: &Chat, hub: &Hub, cx: &App) -> String {
    if let Some((who, activity)) = hub.activity(&chat.jid) {
        let doing = if activity == Activity::Recording { "recording" } else { "typing" };
        return if chat.is_group() { format!("{} is {doing}", private(first_name(&hub.name(who)), cx)) } else { doing.to_owned() };
    }
    let draft = plain(&chat.draft);
    match &chat.preview {
        _ if !draft.is_empty() => format!("draft: {}", private(&draft, cx)),
        None => "no messages yet".into(),
        Some(p) if p.deleted => if p.from_me { "you deleted a message" } else { "a message was deleted" }.into(),
        Some(p) => {
            // The sign in front says what it is, and is not heard.
            let kind = if p.kind == Kind::Text || p.text.is_empty() || p.kind.icon().is_none() { "" } else { p.kind.label() };
            let text = private(&words(p.kind, &p.text), cx);
            let text = if kind.is_empty() || matches!(p.kind, Kind::Call) { text } else { format!("{kind}, {text}") };
            match (matches!(p.kind, Kind::Notice | Kind::Call), p.from_me) {
                (true, _) => text,
                (_, true) if p.status == Delivery::Failed => format!("you: {text}, not sent"),
                (_, true) => format!("you: {text}"),
                _ if chat.is_group() => format!("{}: {text}", private(first_name(&p.sender), cx)),
                _ => text,
            }
        }
    }
}

/// What a chat is called in the list: who it is, what is new, what was said last and when, and what its signs mean.
pub fn spoken(chat: &Chat, name: &str, last: &str, when: &str, muted: bool) -> String {
    let new = match (chat.unread, chat.mentions) {
        (0, _) if chat.marked_unread => "marked as unread".to_owned(),
        (0, _) => String::new(),
        (n, 0) => format!("{} unread", fmt::badge(n)),
        (n, _) => format!("{} unread, you are mentioned", fmt::badge(n)),
    };
    let signs = [(chat.pinned > 0, "pinned"), (muted, "muted")].into_iter().filter(|(on, _)| *on).map(|(_, sign)| sign);
    let all: Vec<&str> = [name, &new, last, when].into_iter().filter(|s| !s.is_empty()).chain(signs).collect();
    all.join(", ")
}

/// The small signs after the second line, in the order they matter.
fn marks(chat: &Chat, muted: bool, look: &Look, cx: &App) -> gpui::Div {
    let t = &look.t;
    let quiet = muted && chat.mentions == 0;
    row()
        .flex_none()
        .gap(px(5.))
        .when(!chat.note.is_empty(), |el| el.child(icon("note", 14., t.text3)))
        .when(chat.ephemeral > 0, |el| el.child(icon("timer", 14., t.text3)))
        .when(muted, |el| el.child(icon("bell-slash", 14., t.text3)))
        .when(chat.pinned > 0, |el| el.child(icon("push-pin-fill", 13., t.text3)))
        .when(chat.mentions > 0, |el| {
            el.child(
                div()
                    .size(px(19.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(t.fill)
                    .child(icon("at", 12., t.accent_text)),
            )
        })
        // The number stands on the baseline of the preview.
        .when(chat.unread > 0, |el| el.child(count(chat.unread, quiet, cx).relative().top(drop(13., 11.))))
        .when(chat.unread == 0 && chat.marked_unread, |el| {
            el.child(div().size(px(11.)).rounded(px(5.5)).bg(if quiet { t.text3 } else { t.accent }))
        })
}

impl Sidebar {
    /// A row of the list. Its height never changes, so the list can skip the ones out of sight.
    pub(super) fn chat_row(&self, i: usize, chat: &Arc<Chat>, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let hub = cx.hub();
        let hub = hub.read(cx);
        let now = now();
        let selected = self.current.as_deref() == Some(chat.jid.as_str());
        let focused = self.at == Some(i) || (self.at.is_none() && self.ready && i == 0);
        let muted = chat.is_muted(now);
        let unread = chat.unread > 0 || chat.marked_unread;
        let loud = unread && (!muted || chat.mentions > 0);
        let online = chat.kind == ChatKind::Direct && hub.presence.get(&chat.jid) == Some(&Presence::Online);
        let name = private(&chat.name, cx);
        let size = f32::from(look.row_avatar());
        let (first, second, between) = lines(&look);
        let behind = t.sidebar;
        let when_ = fmt::row(chat.last_ts, now, cx.settings().clock_24h);
        let said = spoken(chat, &name, &preview_in_words(chat, hub, cx), &when_, muted);

        // Takes the place of the marks while the pointer is on the row, so that nothing in it moves. It
        // is drawn on the colour of the row, because a long preview may run below it.
        let caret = {
            let chat = chat.clone();
            let under = behind.blend(if selected { t.selected } else { t.hover });
            let button = div()
                .id("more")
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .hover(move |s| s.bg(t.press))
                .role(Role::Button)
                .aria_label("Chat menu")
                .child(icon("caret-down-bold", 12., t.text2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |e, window, cx| {
                    cx.stop_propagation();
                    let menu = chat_menu(&chat, cx);
                    nav::menu(menu, e.position(), window, cx)
                });
            row()
                .absolute()
                .right(px(-4.))
                .h_full()
                .pl(px(16.))
                .bg(gpui::linear_gradient(
                    90.,
                    gpui::linear_color_stop(under.opacity(0.), 0.),
                    gpui::linear_color_stop(under, 0.4),
                ))
                .invisible()
                .group_hover("chat", |s| s.visible())
                .child(button)
        };

        let inner = row()
            .size_full()
            .min_w_0()
            .gap(px(12.))
            .child(avatar(&chat.jid, &chat.name, chat.avatar.as_deref(), size).online(online, behind))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(between))
                    .child(
                        row()
                            .h(px(first))
                            .gap(px(8.))
                            .child(
                                line(crate::ui::kit::words(name))
                                    .flex_1()
                                    .text_size(px(14.))
                                    .line_height(px(first))
                                    .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                    .text_color(if selected { t.selected_text } else { t.text }),
                            )
                            .child(
                                when(when_, if loud { t.accent_ink } else { t.text3 })
                                    .when(loud, |el| el.font_weight(FontWeight::MEDIUM)),
                            ),
                    )
                    .child(
                        row()
                            .relative()
                            .h(px(second))
                            .gap(px(8.))
                            .text_size(px(13.))
                            .line_height(px(second))
                            .text_color(if loud { t.text.opacity(0.8) } else { t.text2 })
                            .child(preview(chat, hub, &look, cx))
                            .child(marks(chat, muted, &look, cx).group_hover("chat", |s| s.opacity(0.)))
                            .child(caret),
                    ),
            );

        let (jid, menu_chat) = (chat.jid.clone(), chat.clone());
        let dragged = Dragged { jid: chat.jid.clone(), name: private(&chat.name, cx).into() };
        let el = frame(&look, selected, focused, "chat", inner)
            .id(SharedString::from(chat.jid.clone()))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_label(said)
            .aria_selected(selected)
            .aria_position_in_set(i)
            .when(focused, |el| el.aria_active_descendant())
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                this.at = None;
                // The first of the two clicks leaves the main window as it is.
                match (e.modifiers().control, e.click_count()) {
                    (false, _) => nav::open_chat(jid.clone(), window, cx),
                    (true, 2) => popout::open(jid.clone(), window, cx),
                    _ => {}
                }
            }))
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                nav::menu(chat_menu(&menu_chat, cx), e.position, window, cx)
            })
            .on_drag(dragged, |chat, at, _, cx| {
                let name = chat.name.clone();
                cx.new(|_| Ghost { icon: "chat-circle-fill", name, at })
            });
        if self.is_fresh(&chat.jid) {
            let id = SharedString::from(format!("fresh-{}", chat.jid));
            return crate::motion::enter(div().w_full().child(el), id, look.a.motion.chat_list, -1., 220, &look);
        }
        el.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_lose_their_markup_and_nothing_else() {
        assert_eq!(plain("*House basics*\n- Rent"), "House basics");
        assert_eq!(plain("Bins out *Tuesday night*, not _Wednesday_"), "Bins out Tuesday night, not Wednesday");
        assert_eq!(plain("2 * 3 * 4 in snake_case_name"), "2 * 3 * 4 in snake_case_name");
        assert_eq!(plain("\n\n```\nlet x = 1;\n```"), "let x = 1;");
        assert_eq!(plain("> quoted `code`"), "quoted code");
        assert_eq!(plain("*open only"), "*open only");
        assert_eq!(plain(""), "");
        assert_eq!(clean("*Rent*\n\n- _soon_ \n```\nx = 1\n```"), "Rent\n\n- soon\nx = 1");
    }

    #[test]
    fn a_message_without_words_says_what_it_is() {
        assert_eq!(words(Kind::Voice, ""), "Voice message");
        assert_eq!(words(Kind::Image, "Sunset"), "Sunset");
    }

    #[test]
    fn a_chat_is_called_by_all_that_is_seen_of_it() {
        let chat = |unread, mentions, marked_unread, pinned| Chat {
            jid: "1@g.us".into(),
            name: "House".into(),
            kind: ChatKind::Group,
            last_ts: 0,
            preview: None,
            unread,
            marked_unread,
            mentions,
            pinned,
            archived: false,
            muted_until: 0,
            locked: false,
            favorite: false,
            avatar: None,
            draft: String::new(),
            draft_quote: None,
            note: String::new(),
            folders: vec![],
            ephemeral: 0,
            appearance: None,
            alert: AlertRule::Default,
        };
        let said = |c: &Chat, muted| spoken(c, "House", "Tom: Bins out", "20:15", muted);
        assert_eq!(said(&chat(0, 0, false, 0), false), "House, Tom: Bins out, 20:15");
        assert_eq!(said(&chat(3, 1, false, 5), true), "House, 3 unread, you are mentioned, Tom: Bins out, 20:15, pinned, muted");
        assert_eq!(said(&chat(0, 0, true, 0), false), "House, marked as unread, Tom: Bins out, 20:15");
        assert_eq!(spoken(&chat(2, 0, false, 0), "House", "", "", false), "House, 2 unread");
    }

    #[test]
    fn a_group_is_left_once_i_am_not_in_it() {
        let member = |me| Member { jid: "1@s.whatsapp.net".into(), name: "x".into(), admin: false, owner: false, me };
        let of = |left, members: &[bool]| GroupInfo { left, members: members.iter().map(|me| member(*me)).collect(), ..Default::default() };
        assert!(!has_left(&of(false, &[])) && !has_left(&of(false, &[false, true])));
        // The server only says that I am gone, and then nothing about who is still there.
        assert!(has_left(&of(true, &[])) && has_left(&of(false, &[false, false])));
    }

    #[test]
    fn numbers_are_not_first_names() {
        assert_eq!(first_name("Lena Vos"), "Lena");
        assert_eq!(first_name("+31 6 1234"), "+31 6 1234");
        assert_eq!(first_name(""), "");
    }
}
