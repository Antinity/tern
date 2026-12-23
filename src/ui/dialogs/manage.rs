//! Muting, folders, and joining a group from a link.

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement, Render, Role,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use super::choose::{invite_code, tick};
use super::{LIST_END, cancel, dialog_view, problem};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};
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

pub struct Folders {
    /// With a chat: tick the folders it is in. Without: manage folders and what is in them.
    chat: Option<String>,
    name: Entity<InputState>,
    search: Entity<InputState>,
    /// The folder whose chats are being chosen.
    inside: Option<i64>,
    _subs: Vec<Subscription>,
}
dialog_view!(Folders, name);

pub fn folders(chat: Option<String>, window: &mut Window, cx: &mut App) -> Entity<Folders> {
    cx.new(|cx| {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("New folder"));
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
            cx.subscribe_in(&search, window, |_, _, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify()
                }
            }),
            cx.subscribe_in(&hub, window, |_, _, e: &HubEvent, _, cx| {
                if *e == HubEvent::Chats {
                    cx.notify()
                }
            }),
        ];
        Folders { chat, name, search, inside: None, _subs: subs }
    })
}

impl Folders {
    fn taken(&self, cx: &App) -> bool {
        let name = self.name.read(cx).value().trim().to_lowercase();
        cx.hub().read(cx).folders.iter().any(|f| f.name.to_lowercase() == name)
    }

    /// A new folder starts with the chat it was made for in it.
    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_owned();
        if name.is_empty() || self.taken(cx) {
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
        if self.chat.is_none() {
            self.inside = made;
            if made.is_some() {
                self.search.update(cx, |s, cx| s.focus(window, cx));
            }
        }
        cx.notify();
    }

    fn toggle(&self, folder: i64, chat: &str, on: bool, cx: &mut Context<Self>) {
        cx.hub().update(cx, |h, cx| h.set_in_folder(folder, chat, on, cx));
        cx.notify();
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
        col()
            .gap(px(2.))
            .mx(px(-8.))
            .children(folders.into_iter().map(|(f, n)| {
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
                            .child(div().text_size(px(13.5)).line_height(px(18.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(f.name.clone()))
                            .child(hint(fmt::plural(n, "chat"), cx)),
                    )
                    .when(picks, |el| el.child(tick(on, cx)))
                    .when(!picks, |el| {
                        el.child(icon_button(("drop", id as u64), "trash", "Delete folder").size(28., 16.).on_click(move |_, window, cx| {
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
                        None => {
                            this.inside = Some(id);
                            this.search.update(cx, |s, cx| {
                                s.set_value("", window, cx);
                                s.focus(window, cx)
                            });
                            cx.notify()
                        }
                    }))
            }))
            .into_any_element()
    }

    fn chats(&self, folder: i64, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let q = self.search.read(cx).value().trim().to_lowercase();
        let hub = cx.hub();
        let chats: Vec<_> = hub.read(cx).chats.iter().filter(|c| !c.locked && c.name.to_lowercase().contains(&q)).cloned().collect();
        if chats.is_empty() {
            return div().h(px(200.)).child(empty("magnifying-glass", "No chats found", "Try another name.", cx)).into_any_element();
        }
        let rows = chats.len();
        gpui::uniform_list(
            "folder-chats",
            rows,
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let c = chats[i].clone();
                        let on = c.folders.contains(&folder);
                        let (jid, hover, ring) = (c.jid.clone(), t.hover, t.accent);
                        row()
                            .id(("in", i))
                            .h(px(46.))
                            .w_full()
                            .px(px(7.))
                            .gap(px(12.))
                            .rounded(px(10.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(move |s| s.border_color(ring))
                            .hover(move |s| s.bg(hover))
                            .role(Role::CheckBox)
                            .aria_label(c.name.clone())
                            .aria_selected(on)
                            .child(avatar(&c.jid, &c.name, c.avatar.as_deref(), 32.))
                            .child(grow().text_size(px(13.5)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(&c.name, cx)))
                            .child(tick(on, cx))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(folder, &jid, !on, cx)))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .h(px((rows as f32 * 46. + LIST_END).clamp(140., 322.)))
        .pb(px(LIST_END))
        .mx(px(-8.))
        .mb(px(-BODY_END))
        .into_any_element()
    }
}

impl Render for Folders {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hub = cx.hub();
        let open = self.inside.and_then(|id| hub.read(cx).folders.iter().find(|f| f.id == id).cloned());
        let done = button("done", "Done").primary().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)));
        if let Some(f) = open {
            return dialog(f.name.clone(), 400., cx)
                .child(field(&self.search, Some("magnifying-glass"), cx))
                .child(self.chats(f.id, cx))
                .action(button("back", "All folders").on_click(cx.listener(|this, _, window, cx| {
                    this.inside = None;
                    this.name.update(cx, |n, cx| n.focus(window, cx));
                    cx.notify()
                })))
                .action(done);
        }
        let taken = self.taken(cx);
        let blank = self.name.read(cx).value().trim().is_empty();
        dialog(if self.chat.is_some() { "Folders for this chat" } else { "Folders" }, 400., cx)
            .child(self.list(cx))
            .child(
                row().gap(px(8.)).child(grow().child(field(&self.name, Some("plus"), cx))).child(
                    button("add", "Create").disabled(blank || taken).on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                ),
            )
            .when(taken, |d| d.child(problem("There is already a folder with this name.", cx)))
            .action(done)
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
