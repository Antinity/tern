//! The card behind my picture: who I am here, how visible I am, and the other accounts on this computer.

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext, Bounds, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, Role, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::kit::*;
use super::nav::{self, Toast};
use super::settings::Section;
use super::shell::Pane;
use super::{LockNow, dialogs};
use crate::hub::ActiveHub;
use crate::model::phone_label;
use crate::settings::{ActiveSettings, change};
use crate::theme::ActiveLook;
use crate::wa::Command;

pub fn open(at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let view = cx.new(Card::new);
    nav::popover(view, at, window, cx);
}

/// Starts a Tern of its own for another account.
pub fn open_account(name: &str, window: &mut Window, cx: &mut App) {
    let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(["--profile", name]).spawn());
    let toast = match started {
        Ok(_) => Toast::new(format!("Opening Tern for {name}")).icon("user-switch"),
        Err(error) => Toast::error(format!("The other account did not open: {error}")),
    };
    nav::toast(toast, window, cx);
}

/// The other accounts kept beside this one, by the names of their folders.
fn others(root: &Path) -> Vec<String> {
    let Some(parent) = root.parent() else { return vec![] };
    let mine = root.file_name();
    let mut found: Vec<String> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|d| Some(d.file_name().as_os_str()) != mine && d.path().join("archive.db").is_file())
        .filter_map(|d| d.file_name().into_string().ok())
        .filter(|n| n != "demo")
        .collect();
    found.sort();
    found
}

struct Card {
    focus: FocusHandle,
    about: String,
    face: Option<String>,
    others: Vec<String>,
}
impl EventEmitter<DismissEvent> for Card {}
impl Focusable for Card {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Card {
    fn new(cx: &mut Context<Self>) -> Self {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let me = hub.store.contact(&hub.me.jid).ok().flatten();
        let about = me.as_ref().map(|m| m.about.clone()).filter(|a| !a.is_empty()).or_else(|| hub.store.get("me_about")).unwrap_or_default();
        let root: PathBuf = hub.root.clone();
        let others = if hub.demo { vec![] } else { others(&root) };
        Self { focus: cx.focus_handle(), about, face: me.and_then(|m| m.avatar), others }
    }

    /// A row that does something and closes the card.
    fn action(
        &self,
        glyph: &'static str,
        label: impl Into<gpui::SharedString>,
        danger: bool,
        run: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = cx.look().t.clone();
        let label = label.into();
        let ink = if danger { t.danger } else { t.text };
        row()
            .id(label.clone())
            .h(px(36.))
            .px(px(10.))
            .gap(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.border_color(t.accent))
            .hover(move |s| s.bg(t.press))
            .role(Role::Button)
            .aria_label(label.clone())
            .text_color(ink)
            .child(icon(glyph, 18., if danger { t.danger } else { t.text2 }))
            .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .on_click(cx.listener(move |_, _, window, cx| {
                cx.emit(DismissEvent);
                run(window, cx)
            }))
            .into_any_element()
    }

    fn switch_row(&self, glyph: &'static str, label: &'static str, on: bool, flip: impl Fn(bool, &mut Window, &mut App) + 'static, cx: &App) -> gpui::AnyElement {
        let t = &cx.look().t;
        row()
            .h(px(36.))
            .px(px(11.))
            .gap(px(12.))
            .child(icon(glyph, 18., if on { t.accent_ink } else { t.text2 }))
            .child(grow().child(label))
            .child(switch(label, label, on, flip))
            .into_any_element()
    }
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let hub = cx.hub();
        let me = hub.read(cx).me.clone();
        let demo = hub.read(cx).demo;
        let s = cx.settings();
        let ghost = !s.send_read && !s.send_typing && !s.appear_online;
        let (discreet, quiet, has_code) = (s.discreet, !s.notify, s.lock_code.is_some());
        let line = || div().h(px(1.)).mx(px(10.)).my(px(6.)).bg(t.line);
        surface(&look)
            .id("me-card")
            .track_focus(&self.focus)
            .w(px(300.))
            .p(px(6.))
            .child(
                row()
                    .p(px(10.))
                    .gap(px(14.))
                    .child(avatar(&me.jid, &me.name, self.face.as_deref(), 56.))
                    .child(
                        grow()
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(21.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(if me.name.is_empty() { words("You") } else { shown(&me.name, cx) }),
                            )
                            .child(hint(private(&phone_label(&me.jid), cx), cx))
                            .when(!self.about.is_empty(), |el| el.child(hint("", cx).line_clamp(2).child(shown(&self.about, cx)))),
                    ),
            )
            .child(self.action("pencil-simple", "Edit profile", false, |w, cx| nav::shell(w, cx, |s, w, cx| s.open_settings(Section::Account, w, cx)), cx))
            .child(self.action("circle-dashed", "My status", false, |w, cx| nav::shell(w, cx, |s, w, cx| s.show(Pane::Status, w, cx)), cx))
            .child(self.action("plus-circle", "New status", false, dialogs::new_status, cx))
            .child(line())
            .child(self.switch_row(
                "ghost",
                "Ghost mode",
                ghost,
                |on, _, cx| {
                    change(cx, |s| {
                        s.send_read = !on;
                        s.send_typing = !on;
                        s.appear_online = !on;
                    });
                    cx.hub().read(cx).sync_policy(cx)
                },
                cx,
            ))
            .child(self.switch_row("eye-slash", "Discreet mode", discreet, |on, _, cx| change(cx, |s| s.discreet = on), cx))
            .child(self.switch_row("bell-slash", "Silence notifications", quiet, |on, _, cx| change(cx, |s| s.notify = !on), cx))
            .child(line())
            .children(self.others.clone().into_iter().map(|name| {
                let to = name.clone();
                self.action("user-switch", format!("Open {name}"), false, move |w, cx| open_account(&to, w, cx), cx)
            }))
            .child(self.action("user-plus", "Add an account", false, |w, cx| nav::shell(w, cx, |s, w, cx| s.open_settings(Section::Account, w, cx)), cx))
            .when(has_code, |el| el.child(self.action("lock-key", "Lock", false, |w, cx| w.dispatch_action(Box::new(LockNow), cx), cx)))
            .when(!demo, |el| {
                el.child(line()).child(self.action(
                    "sign-out",
                    "Log out",
                    true,
                    |w, cx| {
                        nav::confirm(
                            "Log out of Tern?",
                            "This computer is unlinked and all messages, notes and folders kept here are removed from it. Your phone and the other linked devices are not affected.",
                            "Log out",
                            |_, cx| cx.hub().read(cx).send(Command::Logout),
                            w,
                            cx,
                        )
                    },
                    cx,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn other_accounts_are_folders_with_an_archive() {
        let base = std::env::temp_dir().join(format!("tern-accounts-{}", std::process::id()));
        for name in ["main", "work", "demo", "empty"] {
            std::fs::create_dir_all(base.join(name)).unwrap();
        }
        for name in ["main", "work", "demo"] {
            std::fs::write(base.join(name).join("archive.db"), "").unwrap();
        }
        assert_eq!(super::others(&base.join("main")), ["work"]);
        assert_eq!(super::others(&base.join("work")), ["main"]);
        std::fs::remove_dir_all(base).unwrap();
    }
}
