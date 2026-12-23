//! Muting, folders, and joining a group from a link.

use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, DragMoveEvent, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Role, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription,
    UniformListScrollHandle, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Escape, InputEvent, InputState, MoveDown, MoveUp};

use super::choose::{invite_code, tick};
use super::{LIST_END, cancel, dialog_view, labelled, problem};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::sidebar::row::{Ghost, line};
use crate::ui::{Close, fmt, nav};
use crate::wa::Command;

// ---- mute ---------------------------------------------------------------------------------------

const SPANS: [(&str, i64); 3] = [("8 hours", 8 * 3600), ("1 week", 7 * 86_400), ("Always", 0)];

pub struct Mute {
    chat: String,
    at: usize,
    focus: FocusHandle,
}
dialog_view!(Mute);

pub fn mute(chat: String, cx: &mut App) -> Entity<Mute> {
    cx.new(|cx| Mute { chat, at: 0, focus: cx.focus_handle() })
}

impl Mute {
    fn go(&mut self, cx: &mut Context<Self>) {
        let until = match SPANS[self.at].1 {
            0 => i64::MAX,
            s => now() + s,
        };
        cx.hub().read(cx).send(Command::Mute { chat: self.chat.clone(), until });
        cx.emit(DismissEvent)
    }
}

impl Render for Mute {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let chat = hub.read(cx).chat(&self.chat);
        let muted = chat.as_ref().is_some_and(|c| c.is_muted(now()));
        let about = if chat.is_some_and(|c| c.is_group()) {
            "Mentions of you still come through. Nobody sees that you muted the group."
        } else {
            "Messages still arrive, without a notification. The other person is not told."
        };
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "down" => this.at = (this.at + 1) % SPANS.len(),
                    "up" => this.at = (this.at + SPANS.len() - 1) % SPANS.len(),
                    "enter" if this.focus.is_focused(window) => this.go(cx),
                    _ => return,
                }
                cx.notify()
            }))
            .child(
                dialog("Mute notifications", 360., cx)
                    .child(hint(about, cx))
                    .child(col().gap(px(2.)).mx(px(-8.)).children(SPANS.iter().enumerate().map(|(i, (label, _))| {
                        let (on, hover, ring) = (self.at == i, t.hover, t.accent);
                        row()
                            .id(("span", i))
                            .h(px(40.))
                            .px(px(7.))
                            .gap(px(12.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(move |s| s.border_color(ring))
                            .hover(move |s| s.bg(hover))
                            .role(Role::RadioButton)
                            .aria_label(*label)
                            .aria_selected(on)
                            .child(grow().text_size(px(13.5)).child(*label))
                            .child(tick(on, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.at = i;
                                cx.notify()
                            }))
                    })))
                    .when(muted, |d| {
                        d.action(button("unmute", "Unmute").on_click(cx.listener(|this, _, _, cx| {
                            cx.hub().read(cx).send(Command::Mute { chat: this.chat.clone(), until: 0 });
                            cx.emit(DismissEvent)
                        })))
                    })
                    .action(cancel(cx))
                    .action(button("mute", "Mute").primary().on_click(cx.listener(|this, _, _, cx| this.go(cx)))),
            )
    }
}

// ---- folders ------------------------------------------------------------------------------------

/// Longer names would take the whole row above the list.
const LONGEST_NAME: usize = 40;

/// A folder being carried to another place in the list.
struct Carried {
    id: i64,
    name: SharedString,
}

pub struct Folders {
    /// With a chat: tick the folders it is in. Without: manage folders and what is in them.
    chat: Option<String>,
    /// The name of a new folder.
    name: Entity<InputState>,
    /// The folder that is open, what it is called, and the search in its chats.
    inside: Option<i64>,
    title: Entity<InputState>,
    search: Entity<InputState>,
    /// The chat the arrows are on.
    at: usize,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}
dialog_view!(Folders, name);

pub fn folders(chat: Option<String>, window: &mut Window, cx: &mut App) -> Entity<Folders> {
    cx.new(|cx| {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("New folder"));
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats"));
        let hub = cx.hub();
        let subs = vec![
            cx.subscribe_in(&name, window, |this: &mut Folders, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    if this.name.read(cx).value().trim().is_empty() {
                        cx.emit(DismissEvent)
                    } else {
                        this.add(window, cx)
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&title, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => {
                    this.keep_title(cx);
                    this.search.update(cx, |s, cx| s.focus(window, cx))
                }
                InputEvent::Blur => this.keep_title(cx),
                _ => {}
            }),
            cx.subscribe_in(&search, window, |this, _, e: &InputEvent, _, cx| match e {
                InputEvent::Change => {
                    this.at = 0;
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify()
                }
                InputEvent::PressEnter { .. } => this.tick_marked(cx),
                _ => {}
            }),
            cx.subscribe_in(&hub, window, |_, _, e: &HubEvent, _, cx| {
                if *e == HubEvent::Chats {
                    cx.notify()
                }
            }),
        ];
        // However the dialog is closed, a new name counts.
        cx.on_release(|this: &mut Folders, cx| this.keep_title(cx)).detach();
        Folders { chat, name, inside: None, title, search, at: 0, scroll: UniformListScrollHandle::new(), _subs: subs }
    })
}

/// What is wrong with a folder's name, given what the others are called.
fn wrong<'a>(name: &str, others: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let name = name.trim().to_lowercase();
    if name.chars().count() > LONGEST_NAME {
        return Some(format!("A folder name can have up to {LONGEST_NAME} characters."));
    }
    others.into_iter().any(|o| o.to_lowercase() == name).then(|| "There is already a folder with this name.".to_owned())
}

impl Folders {
    fn wrong(&self, name: &str, of: Option<i64>, cx: &App) -> Option<String> {
        let hub = cx.hub();
        wrong(name, hub.read(cx).folders.iter().filter(|f| Some(f.id) != of).map(|f| f.name.as_str()))
    }

    /// A new folder starts with the chat it was made for in it.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() || self.wrong(&name, None, cx).is_some() {
            return;
        }
        let chat = self.chat.clone();
        let made = cx.hub().update(cx, |h, cx| {
            let id = h.add_folder(&name, cx)?;
            if let Some(chat) = &chat {
                h.set_in_folder(id, chat, true, cx);
            }
            Some(id)
        });
        self.name.update(cx, |n, cx| n.set_value("", window, cx));
        if let Some(id) = made.filter(|_| self.chat.is_none()) {
            self.open(id, window, cx)
        }
        cx.notify();
    }

    fn open(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.hub().read(cx).folders.iter().find(|f| f.id == id).map(|f| f.name.clone()).unwrap_or_default();
        (self.inside, self.at) = (Some(id), 0);
        self.title.update(cx, |t, cx| t.set_value(name, window, cx));
        self.search.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx)
        });
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_title(cx);
        self.inside = None;
        self.name.update(cx, |n, cx| n.focus(window, cx));
        cx.notify()
    }

    /// Gives the open folder the name in its field, when it can have it.
    fn keep_title(&mut self, cx: &mut App) {
        let Some(id) = self.inside else { return };
        let name = self.title.read(cx).value().trim().to_owned();
        let hub = cx.hub();
        let same = hub.read(cx).folders.iter().any(|f| f.id == id && f.name == name);
        if !same && !name.is_empty() && self.wrong(&name, Some(id), cx).is_none() {
            hub.update(cx, |h, cx| h.rename_folder(id, &name, cx));
        }
    }

    fn toggle(&self, folder: i64, chat: &str, on: bool, cx: &mut Context<Self>) {
        cx.hub().update(cx, |h, cx| h.set_in_folder(folder, chat, on, cx));
        cx.notify();
    }

    /// The chats the search leaves.
    fn found(&self, cx: &App) -> Vec<Arc<Chat>> {
        let q = folded(&self.search.read(cx).value());
        cx.hub().read(cx).chats.iter().filter(|c| !c.locked && folded(&c.name).contains(&q)).cloned().collect()
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.found(cx).len();
        if n > 0 {
            self.at = (self.at as isize + by).rem_euclid(n as isize) as usize;
            self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
            cx.notify()
        }
    }

    fn tick_marked(&mut self, cx: &mut Context<Self>) {
        if let Some((folder, chat)) = self.inside.zip(self.found(cx).get(self.at)) {
            self.toggle(folder, &chat.jid, !chat.folders.contains(&folder), cx)
        }
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let h = hub.read(cx);
        let member = self.chat.as_ref().and_then(|c| h.chat(c)).map(|c| c.folders.clone()).unwrap_or_default();
        let folders: Vec<(Folder, usize)> =
            h.folders.iter().map(|f| (f.clone(), h.chats.iter().filter(|c| c.folders.contains(&f.id)).count())).collect();
        if folders.is_empty() {
            return div()
                .h(px(150.))
                .child(empty("folder", "No folders yet", "Folders group chats above the list. Name your first one here.", cx))
                .into_any_element();
        }
        let all = folders.len();
        col()
            .gap(px(2.))
            .mx(px(-8.))
            .children(folders.into_iter().enumerate().map(|(i, (f, n))| {
                let (id, on, name) = (f.id, member.contains(&f.id), f.name.clone());
                let (hover, ring, single) = (t.hover, t.accent, self.chat.clone());
                let picks = single.is_some();
                row()
                    .id(("folder", id as u64))
                    .h(px(44.))
                    .px(px(7.))
                    .gap(px(12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(ring))
                    .hover(move |s| s.bg(hover))
                    .role(if picks { Role::CheckBox } else { Role::Button })
                    .aria_label(f.name.clone())
                    .aria_selected(on)
                    .child(icon("folder", 19., t.text2))
                    .child(
                        grow()
                            .child(line(words(f.name.clone())).text_size(px(13.5)).line_height(px(18.)))
                            .child(hint(fmt::plural(n, "chat"), cx)),
                    )
                    .when(picks, |el| el.child(tick(on, cx)))
                    .when(!picks, |el| {
                        el.on_drag(Carried { id, name: name.clone().into() }, |c, at, _, cx| {
                            let name = c.name.clone();
                            cx.new(|_| Ghost { icon: "folder", name, at })
                        })
                        // The others make room while it is still carried.
                        .on_drag_move(cx.listener(move |_, e: &DragMoveEvent<Carried>, _, cx| {
                            let carried = e.drag(cx).id;
                            if carried != id && e.bounds.contains(&e.event.position) {
                                cx.hub().update(cx, |h, cx| h.move_folder(carried, i, cx))
                            }
                        }))
                        .on_key_down(cx.listener(move |_, e: &KeyDownEvent, _, cx| {
                            let to = match e.keystroke.key.as_str() {
                                "up" if e.keystroke.modifiers.alt && i > 0 => i - 1,
                                "down" if e.keystroke.modifiers.alt && i + 1 < all => i + 1,
                                _ => return,
                            };
                            cx.stop_propagation();
                            cx.hub().update(cx, |h, cx| h.move_folder(id, to, cx))
                        }))
                        .child(icon_button(("drop", id as u64), "trash", "Delete folder").size(28., 16.).on_click(move |_, window, cx| {
                            nav::confirm(
                                format!("Delete “{name}”?"),
                                "The chats in it stay where they are.",
                                "Delete folder",
                                move |_, cx| cx.hub().update(cx, |h, cx| h.remove_folder(id, cx)),
                                window,
                                cx,
                            )
                        }))
                        .child(icon("caret-right", 13., t.text3).mr(px(-3.)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| match &single {
                        Some(chat) => this.toggle(id, chat, !on, cx),
                        None => this.open(id, window, cx),
                    }))
            }))
            .into_any_element()
    }

    fn chats(&self, folder: i64, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let chats = self.found(cx);
        // As high as all chats need, whatever the search leaves, so that nothing moves while it is typed in.
        let all = cx.hub().read(cx).chats.iter().filter(|c| !c.locked).count();
        let height = px((all as f32 * 46. + LIST_END).clamp(184., 322.));
        if chats.is_empty() {
            return div().h(height).mb(px(-BODY_END)).child(empty("magnifying-glass", "No chats found", "Try another name.", cx)).into_any_element();
        }
        gpui::uniform_list(
            "folder-chats",
            chats.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let c = chats[i].clone();
                        let on = c.folders.contains(&folder);
                        let (jid, hover, marked) = (c.jid.clone(), t.hover, this.at == i);
                        row()
                            .id(("in", i))
                            .h(px(46.))
                            .w_full()
                            .px(px(8.))
                            .gap(px(12.))
                            .rounded(px(10.))
                            .cursor_pointer()
                            .when(marked, |el| el.bg(t.press))
                            .when(!marked, |el| el.hover(move |s| s.bg(hover)))
                            .role(Role::CheckBox)
                            .aria_label(c.name.clone())
                            .aria_selected(on)
                            .child(avatar(&c.jid, &c.name, c.avatar.as_deref(), 32.))
                            .child(line(shown(&c.name, cx)).flex_1().text_size(px(13.5)))
                            .child(tick(on, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.at = i;
                                this.toggle(folder, &jid, !on, cx)
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .h(height)
        .pb(px(LIST_END))
        .mx(px(-8.))
        .mb(px(-BODY_END))
        .into_any_element()
    }
}

impl Render for Folders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = cx.hub();
        let open = self.inside.filter(|id| hub.read(cx).folders.iter().any(|f| f.id == *id));
        let done = button("done", "Done").primary().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        let body = if let Some(id) = open {
            let wrong = self.wrong(&self.title.read(cx).value(), Some(id), cx);
            dialog("Folder", 400., cx)
                .child(labelled("Name", field(&self.title, Some("folder"), cx), cx))
                .when_some(wrong, |d, w| d.child(problem(w, cx)))
                .child(labelled("Chats", field(&self.search, Some("magnifying-glass"), cx), cx).mt(px(4.)))
                .child(self.chats(id, cx))
                .action(button("back", "All folders").on_click(cx.listener(|this, _, window, cx| this.back(window, cx))))
                .action(done)
        } else {
            let name = self.name.read(cx).value();
            let wrong = self.wrong(&name, None, cx);
            let several = self.chat.is_none() && hub.read(cx).folders.len() > 1;
            dialog(if self.chat.is_some() { "Folders for this chat" } else { "Folders" }, 400., cx)
                .child(self.list(cx))
                .when(several, |d| d.child(hint("Drag a folder to move it, or use Alt+Up and Alt+Down.", cx)))
                .child(
                    row().gap(px(8.)).child(grow().child(field(&self.name, Some("plus"), cx))).child(
                        button("add", "Create")
                            .disabled(name.trim().is_empty() || wrong.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
                )
                .when_some(wrong, |d, w| d.child(problem(w, cx)))
                .action(done)
        };
        let inside = open.is_some();
        div()
            .when(inside, |el| {
                el.capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                    cx.stop_propagation();
                    this.step(1, cx)
                }))
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                    cx.stop_propagation();
                    this.step(-1, cx)
                }))
                // Escape leaves the folder first, and then the dialog.
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    this.back(window, cx)
                }))
                .on_action(cx.listener(|this, _: &Close, window, cx| this.back(window, cx)))
            })
            .child(body)
    }
}

// ---- joining ------------------------------------------------------------------------------------

pub struct Join {
    link: Entity<InputState>,
    _sub: Subscription,
}
dialog_view!(Join, link);

pub fn join(window: &mut Window, cx: &mut App) -> Entity<Join> {
    cx.new(|cx| {
        let link = cx.new(|cx| InputState::new(window, cx).placeholder("https://chat.whatsapp.com/…"));
        let sub = cx.subscribe_in(&link, window, |this: &mut Join, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.go(window, cx),
            _ => {}
        });
        Join { link, _sub: sub }
    })
}

impl Join {
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(code) = invite_code(&self.link.read(cx).value()) else { return };
        cx.hub().read(cx).send(Command::JoinGroup(format!("https://chat.whatsapp.com/{code}")));
        nav::toast(nav::Toast::new("Asking to join the group").icon("users-three"), window, cx);
        cx.emit(DismissEvent)
    }
}

impl Render for Join {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = self.link.read(cx).value();
        let good = invite_code(&text).is_some();
        dialog("Join a group", 420., cx)
            .child(hint("Paste the invite link somebody gave you.", cx))
            .child(field(&self.link, Some("link"), cx))
            .when(!good && !text.trim().is_empty(), |d| {
                d.child(problem("An invite link looks like https://chat.whatsapp.com/ followed by a code.", cx))
            })
            .action(cancel(cx))
            .action(button("join", "Join group").primary().disabled(!good).on_click(cx.listener(|this, _, window, cx| this.go(window, cx))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_are_short_and_distinct() {
        assert_eq!(wrong(" Plans ", ["Close by"]), None);
        assert!(wrong("plans ", ["Close by", "Plans"]).is_some());
        assert_eq!(wrong(&"é".repeat(LONGEST_NAME), []), None);
        assert!(wrong(&"é".repeat(LONGEST_NAME + 1), []).is_some());
    }
}
