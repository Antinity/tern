//! The card behind my picture: who I am here, how visible I am, and the other accounts on this computer.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    App, AppContext, Bounds, Context, DismissEvent, Div, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Pixels, Render, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Toggled,
    Window, div, point, prelude::FluentBuilder, px,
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

/// Opens the card beside the rail, its bottom on a line with the bottom of my picture, which stays in
/// sight. `at` is where the picture's button is.
pub fn open(at: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let view = cx.new(Card::new);
    // From the button to the edge of the rail is 12, and the card keeps 8 from that. A popover floats 6
    // above what it belongs to; here that is a point that much below the button.
    let beside = Bounds::new(point(at.right() + px(12. + 8.), at.bottom() + px(6.)), Default::default());
    nav::popover(view, beside, window, cx);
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

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// What is below my name, from top to bottom.
enum Entry {
    /// Does something and closes the card.
    Do { glyph: &'static str, label: SharedString, danger: bool, run: Run },
    /// Turns something on or off and stays.
    Turn { glyph: &'static str, label: &'static str, on: bool, flip: Run },
    Line,
}

/// The picture; icons are centred below it, and labels start where the name does.
const FACE: f32 = 44.;

struct Card {
    focus: FocusHandle,
    /// One for every row that can be reached with the arrow keys.
    rows: Vec<FocusHandle>,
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
        Self { focus: cx.focus_handle(), rows: vec![], about, face: me.and_then(|m| m.avatar), others }
    }

    fn entries(&self, cx: &App) -> Vec<Entry> {
        let act = |glyph, label: &str, run: Run| Entry::Do { glyph, label: label.to_owned().into(), danger: false, run };
        let s = cx.settings();
        let ghost = !s.send_read && !s.send_typing && !s.appear_online;
        let (discreet, quiet) = (s.discreet, !s.notify);
        let mut out = vec![
            act("pencil-simple", "Edit profile", Rc::new(|w, cx| nav::shell(w, cx, |s, w, cx| s.open_settings(Section::Account, w, cx)))),
            act("circle-dashed", "My status", Rc::new(|w, cx| nav::shell(w, cx, |s, w, cx| s.show(Pane::Status, w, cx)))),
            act("plus-circle", "New status", Rc::new(dialogs::new_status)),
            Entry::Line,
            Entry::Turn {
                glyph: "ghost",
                label: "Ghost mode",
                on: ghost,
                flip: Rc::new(move |_, cx| {
                    change(cx, |s| (s.send_read, s.send_typing, s.appear_online) = (ghost, ghost, ghost));
                    cx.hub().read(cx).sync_policy(cx)
                }),
            },
            Entry::Turn { glyph: "eye-slash", label: "Discreet mode", on: discreet, flip: Rc::new(move |_, cx| change(cx, |s| s.discreet = !discreet)) },
            Entry::Turn { glyph: "bell-slash", label: "Silence notifications", on: quiet, flip: Rc::new(move |_, cx| change(cx, |s| s.notify = quiet)) },
            Entry::Line,
        ];
        out.extend(self.others.iter().cloned().map(|name| {
            let label = format!("Open {name}");
            act("user-switch", &label, Rc::new(move |w, cx| open_account(&name, w, cx)))
        }));
        out.push(act("user-plus", "Add an account", Rc::new(|w, cx| {
            nav::shell(w, cx, |s, w, cx| {
                s.show(Pane::Settings, w, cx);
                if let Some(pane) = &s.settings {
                    pane.update(cx, |p, cx| p.add_account(w, cx))
                }
            })
        })));
        if s.lock_code.is_some() {
            out.push(act("lock-key", "Lock", Rc::new(|w, cx| w.dispatch_action(Box::new(LockNow), cx))));
        }
        if !cx.hub().read(cx).demo {
            out.push(Entry::Line);
            out.push(Entry::Do { glyph: "sign-out", label: "Log out".into(), danger: true, run: Rc::new(ask_logout) });
        }
        out
    }

    /// Arrow keys and Tab go round the rows; the card keeps the keyboard until it closes.
    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.rows.iter().position(|r| r.is_focused(window));
        let last = self.rows.len().saturating_sub(1);
        let to = match (e.keystroke.key.as_str(), e.keystroke.modifiers.shift) {
            ("up", _) | ("tab", true) => now.and_then(|i| i.checked_sub(1)).unwrap_or(last),
            ("down", _) | ("tab", false) => now.map_or(0, |i| if i == last { 0 } else { i + 1 }),
            ("home", _) => 0,
            ("end", _) => last,
            _ => return,
        };
        if let Some(row) = self.rows.get(to) {
            row.focus(window, cx);
        }
        cx.stop_propagation();
    }

    /// One row; what is at its end is the switch or nothing.
    fn row(&self, focus: &FocusHandle, glyph: &'static str, label: SharedString, danger: bool, on: Option<bool>, cx: &App) -> Stateful<Div> {
        let t = cx.look().t.clone();
        let ink = match on {
            _ if danger => t.danger,
            Some(true) => t.accent_ink,
            _ => t.text2,
        };
        row()
            .id(label.clone())
            .track_focus(focus)
            .h(px(36.))
            .px(px(7.))
            .gap(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .focus_visible(move |s| s.border_color(t.accent))
            .hover(move |s| s.bg(if danger { t.danger.opacity(0.12) } else { t.press }))
            .aria_label(label.clone())
            .when(danger, |el| el.text_color(t.danger))
            .child(row().flex_none().w(px(FACE)).justify_center().child(icon(glyph, 18., ink)))
            .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
    }
}

fn ask_logout(window: &mut Window, cx: &mut App) {
    nav::confirm(
        "Log out of Tern?",
        "This computer is unlinked and all messages, notes and folders kept here are removed from it. Your phone and the other linked devices are not affected.",
        "Log out",
        |_, cx| cx.hub().read(cx).send(Command::Logout),
        window,
        cx,
    )
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let me = cx.hub().read(cx).me.clone();
        let entries = self.entries(cx);
        while self.rows.len() < entries.iter().filter(|e| !matches!(e, Entry::Line)).count() {
            self.rows.push(cx.focus_handle().tab_index(0).tab_stop(true));
        }
        let mut handles = self.rows.clone().into_iter();
        let rows: Vec<_> = entries
            .into_iter()
            .filter_map(|entry| {
                Some(match entry {
                    Entry::Line => div().h(px(1.)).mx(px(8.)).my(px(7.)).bg(t.line).into_any_element(),
                    Entry::Do { glyph, label, danger, run } => self
                        .row(&handles.next()?, glyph, label, danger, None, cx)
                        .role(Role::Button)
                        .on_click(cx.listener(move |_, _, window, cx| {
                            cx.emit(DismissEvent);
                            let run = run.clone();
                            window.defer(cx, move |window, cx| run(window, cx))
                        }))
                        .into_any_element(),
                    Entry::Turn { glyph, label, on, flip } => {
                        let press = flip.clone();
                        self.row(&handles.next()?, glyph, label.into(), false, Some(on), cx)
                            .role(Role::Switch)
                            .aria_toggled(if on { Toggled::True } else { Toggled::False })
                            .child(switch((label, 0usize), label, on, move |_, window, cx| flip(window, cx)))
                            .on_click(move |_, window, cx| press(window, cx))
                            .into_any_element()
                    }
                })
            })
            .collect();
        let line = || div().overflow_hidden().whitespace_nowrap().text_ellipsis();
        surface(&look)
            .id("me-card")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .role(Role::Dialog)
            .aria_label("Your profile")
            .w(px(304.))
            // With the border of the card and of a row, what is in the rows starts 16 from the edge.
            .p(px(7.))
            .child(
                row()
                    .px(px(8.))
                    .pt(px(8.))
                    .pb(px(12.))
                    .gap(px(12.))
                    .child(avatar(&me.jid, &me.name, self.face.as_deref(), FACE))
                    .child(
                        grow()
                            .child(line().text_size(px(15.)).line_height(px(20.)).font_weight(FontWeight::SEMIBOLD).child(if me.name.is_empty() { words("You") } else { shown(&me.name, cx) }))
                            .child(line().text_size(px(12.)).line_height(px(17.)).text_color(t.text2).child(private(&phone_label(&me.jid), cx)))
                            .when(!self.about.is_empty(), |el| {
                                el.child(div().text_size(px(12.)).line_height(px(17.)).text_color(t.text2).line_clamp(2).child(shown(&self.about, cx)))
                            }),
                    ),
            )
            .children(rows)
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
