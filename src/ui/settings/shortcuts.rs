//! Every key that does something, on one page, and other keys for those who want them.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement, Keystroke, Modifiers, ModifiersChangedEvent, ParentElement,
    Role, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};

use super::{SettingsPane, room};
use crate::settings::{ActiveSettings, change};
use crate::theme::ActiveLook;
use crate::ui::keys::{self, KEYS};
use crate::ui::kit::*;
use crate::ui::nav::{self, Toast};

/// In less room than this, what is said about keys goes below them.
const BESIDE: f32 = 600.;

/// A key that is held comes again after at most a second, and then more often. After more than that, it was
/// pressed anew.
const REPEATS: Duration = Duration::from_millis(1200);

/// The groups from top to bottom.
const GROUPS: [&str; 12] =
    ["Find", "Chats", "Writing", "Selecting messages", "Lists and menus", "Pictures and videos", "Editing a photo", "Status", "Calls", "View", "Privacy", "App"];

/// Keys that mean something only in one place, which reads them itself. A comma stands between keys that
/// belong together, such as one for each direction.
const HERE: &[(&str, &str, &str)] = &[
    ("Find", ">", "Show only commands, typed first in “Go to a chat or command”"),
    ("Writing", "Tab", "Take the name, emoji or snippet that is offered"),
    ("Writing", "Up", "Edit your last message, when the box is empty"),
    ("Writing", "Tab, Shift+Tab", "Next or previous file, before you send several"),
    ("Writing", "Delete", "Take that file out, when it has no caption"),
    ("Writing", "E", "Edit a photo that waits to be sent, when Tab has led to it"),
    ("Writing", "Esc", "Leave a reply, an edit, a recording or files"),
    ("Selecting messages", "Ctrl", "While you drag a box: only select"),
    ("Selecting messages", "Shift", "While you drag a box: only deselect"),
    ("Selecting messages", "Shift+Click", "All from the last one you clicked"),
    ("Selecting messages", "Ctrl+A", "All that are loaded"),
    ("Selecting messages", "Delete", "Ask how to delete them"),
    ("Selecting messages", "Esc", "Give up the box, or stop selecting"),
    ("Lists and menus", "Up, Down", "Move through a list, a menu or search results"),
    ("Lists and menus", "Enter", "Open or choose; on a message, its menu"),
    ("Lists and menus", "Shift+F10", "Menu of the chat you moved to"),
    ("Lists and menus", "Ctrl+Double click", "Open a chat in its own window"),
    ("Lists and menus", "Left, Right", "Move a slider, or go through emoji"),
    ("Lists and menus", "Tab, Shift+Tab", "Next or previous button or field"),
    ("Lists and menus", "Esc", "Close what is open, one thing at a time"),
    ("Pictures and videos", "Left, Right", "Previous or next"),
    ("Pictures and videos", "Home, End", "First or last"),
    ("Pictures and videos", "+, -", "Zoom in or out"),
    ("Pictures and videos", "0", "Fit the window"),
    ("Pictures and videos", "1", "Actual size"),
    ("Pictures and videos", "R", "Rotate"),
    ("Pictures and videos", "S", "Star"),
    ("Pictures and videos", "Ctrl+S", "Save a copy"),
    ("Pictures and videos", "Ctrl+C", "Copy the picture"),
    ("Pictures and videos", "Space", "Play or pause a video"),
    ("Pictures and videos", "Shift+Left, Shift+Right", "Five seconds back or on"),
    ("Pictures and videos", "E", "Edit a photo and send it"),
    ("Editing a photo", "C", "Crop and straighten"),
    ("Editing a photo", "P, M", "Pen or marker"),
    ("Editing a photo", "A, B", "Arrow or box"),
    ("Editing a photo", "T", "Text; once more, to write in it"),
    ("Editing a photo", "H", "Hide something"),
    ("Editing a photo", "R, F", "Rotate or flip"),
    ("Editing a photo", "1, 2, 3", "Another colour, or another shape to crop to"),
    ("Editing a photo", "+, -", "Thicker or thinner; text larger or smaller"),
    ("Editing a photo", "Wheel, Shift+Wheel", "Closer or further away, and along a long photo"),
    ("Editing a photo", "0", "All of the photo again"),
    ("Editing a photo", "Left, Right, Up, Down", "Move the frame or a text"),
    ("Editing a photo", "Shift+Right, Shift+Down", "Make the frame wider or higher; the other way, smaller"),
    ("Editing a photo", "Shift", "While you draw: straight lines and squares"),
    ("Editing a photo", "Delete", "Take out the text you chose"),
    ("Editing a photo", "Ctrl+Z", "Undo"),
    ("Editing a photo", "Ctrl+Y", "Redo"),
    ("Editing a photo", "Ctrl+Backspace", "Start again with the photo as it was"),
    ("Editing a photo", "Enter", "Done"),
    ("Editing a photo", "Esc", "Leave a text, or the photo"),
    ("Status", "Left, Right", "Previous or next update"),
    ("Status", "Space", "Pause, or go on"),
    ("Calls", "Enter", "Answer"),
    ("Calls", "Esc", "Decline"),
];

/// "Ctrl+K" as caps; keys that belong together stand a little apart.
fn caps(keys: &str, cx: &App) -> Div {
    let one = |keys: &str| row().gap(px(4.)).children(split(keys).into_iter().map(|k| keycap(k, cx)));
    row().flex_none().gap(px(10.)).children(keys.split(", ").map(one))
}
/// The keys of one combination. In "Ctrl++" the last of them is the plus itself.
fn split(keys: &str) -> Vec<String> {
    let (rest, last) = match keys.strip_suffix('+') {
        Some(rest) => (rest.trim_end_matches('+'), "+"),
        None => keys.rsplit_once('+').unwrap_or(("", keys)),
    };
    rest.split('+').filter(|k| !k.is_empty()).chain([last]).map(str::to_owned).collect()
}

/// A key that cannot be changed.
fn fixed(keys: &str, label: &'static str, cx: &App) -> AnyElement {
    row().min_h(px(38.)).px(px(14.)).py(px(8.)).gap(px(12.)).child(grow().child(label)).child(caps(keys, cx)).into_any_element()
}

/// Giving shortcuts other keys.
pub struct Keys {
    /// One for each shortcut, so that the keyboard stays with it while its keys change.
    focus: Vec<FocusHandle>,
    waiting: Option<Waiting>,
}
impl Keys {
    pub fn new(cx: &App) -> Self {
        Self { focus: KEYS.iter().map(|_| cx.focus_handle().tab_index(0).tab_stop(true)).collect(), waiting: None }
    }
    /// Keys do again what they always do.
    pub fn stop(&mut self) {
        self.waiting = None;
    }
    fn let_go(&mut self) {
        if self.waiting.as_ref().is_some_and(|w| matches!(w.came, Came::Over(_))) {
            self.stop()
        }
    }
}

/// The shortcut that takes what is pressed next.
struct Waiting {
    at: usize,
    /// Ctrl, Alt and Shift, which are down before the key that counts.
    held: Modifiers,
    came: Came,
    _hush: keys::Hush,
    _subs: [Subscription; 2],
}

/// What has been pressed.
enum Came {
    Nothing,
    /// Keys that cannot be used, and why.
    Refused(String),
    /// Keys of another shortcut.
    Taken(String, usize),
    /// The last answer. Its keys are still down, and when they came last.
    Over(Instant),
}

impl SettingsPane {
    /// Takes every key from now on, until one is an answer or the keyboard goes elsewhere.
    fn wait_for_keys(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.keys.focus[at].clone();
        here.focus(window, cx);
        let left = cx.on_blur(&here, window, |this, _, cx| {
            this.keys.stop();
            cx.notify()
        });
        let this = cx.weak_entity();
        // Before anything else gets to see them, so that nothing else happens.
        let every = cx.intercept_keystrokes(move |e, window, cx| {
            // The window of a call keeps its keys, and so does a lock that has come down meanwhile.
            if here.is_focused(window) && this.update(cx, |this, cx| this.pressed(&e.keystroke, cx)).unwrap_or(false) {
                cx.stop_propagation()
            }
        });
        self.keys.waiting = Some(Waiting { at, held: Modifiers::default(), came: Came::Nothing, _hush: keys::hush(), _subs: [left, every] });
        cx.notify();
    }

    /// Whether a key was meant for the shortcut that waits, which is every key while there is one.
    fn pressed(&mut self, k: &Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(waiting) = &mut self.keys.waiting else { return false };
        let (at, alone) = (waiting.at, !k.modifiers.modified());
        cx.notify();
        let answer = match (k.key.as_str(), &mut waiting.came) {
            (_, Came::Over(last)) if last.elapsed() < REPEATS => {
                *last = Instant::now();
                return true;
            }
            (_, Came::Over(_)) => {
                self.keys.stop();
                return false;
            }
            // Only Ctrl, Alt or Shift, let go of again.
            _ if k.is_modifier_key() => return true,
            ("escape", _) if alone => None,
            ("backspace", _) if alone => Some(String::new()),
            ("enter", Came::Taken(keys, _)) if alone => Some(std::mem::take(keys)),
            (_, came) => {
                let keys = keys::written(k);
                match (keys::refusal_for(at, k), keys::owner(&keys, at, cx)) {
                    (Some(why), _) => *came = Came::Refused(why),
                    (None, Some(by)) => *came = Came::Taken(keys, by),
                    (None, None) => {
                        *came = Came::Over(Instant::now());
                        self.use_keys(at, &keys, cx)
                    }
                }
                return true;
            }
        };
        // Held a little longer, these keys come again. They must not do yet what they were just given to, nor
        // may Escape go on to close the page.
        waiting.came = Came::Over(Instant::now());
        if let Some(keys) = answer {
            self.use_keys(at, &keys, cx)
        }
        true
    }

    fn use_keys(&mut self, at: usize, keys: &str, cx: &mut Context<Self>) {
        change(cx, |s| keys::give(&mut s.keys, at, keys));
        cx.notify();
    }
    fn reset_keys(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let keys = KEYS[at].first();
        self.keys.stop();
        // The button that was pressed is about to go; the keyboard goes on from the keys beside it.
        self.keys.focus[at].focus(window, cx);
        let Some(by) = keys::owner(keys, at, cx) else { return self.use_keys(at, keys, cx) };
        self.wait_for_keys(at, window, cx);
        if let Some(waiting) = &mut self.keys.waiting {
            waiting.came = Came::Taken(keys.to_owned(), by)
        }
    }

    /// A shortcut and its keys, which can be changed.
    fn shortcut(&self, at: usize, beside: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let (k, now) = (&KEYS[at], keys::shown(at, cx));
        let waiting = self.keys.waiting.as_ref().filter(|w| w.at == at && !matches!(w.came, Came::Over(_)));
        let note = |text: String, bad: bool| {
            let line = hint(text.clone(), cx).when(bad, |el| el.text_color(t.danger));
            aloud(div().id(("said", at)).min_w_0().role(Role::Status).aria_label(text), bad).child(line)
        };
        // What stands before the keys, and what the keys are called for those who do not see them.
        let (said, name) = match waiting.map(|w| &w.came) {
            None | Some(Came::Over(_)) => {
                let name = format!("{}: {}", k.label, if now.is_empty() { "no keys".into() } else { keys::label(now) });
                match k.is_anywhere() {
                    false => (None, name),
                    true if keys::is_taken(at, cx) => {
                        let text = "Another program has these keys already. Choose others.";
                        (Some(note(text.into(), true).into_any_element()), format!("{name}. {text}"))
                    }
                    true => (Some(hint("Works in every program", cx).into_any_element()), name),
                }
            }
            Some(Came::Nothing) => {
                let one = |key: &'static str, what: &'static str| row().gap(px(6.)).child(keycap(key, cx)).child(hint(what, cx));
                let said = row().gap(px(12.)).child(one("Esc", "to cancel")).child(one("Backspace", "to clear"));
                (Some(said.into_any_element()), format!("{}: press the new keys. Escape keeps the old ones, Backspace leaves it without any.", k.label))
            }
            Some(Came::Refused(why)) => {
                (Some(note(why.clone(), true).into_any_element()), format!("{why} Press other keys for {}, or Escape to keep the old ones.", k.label))
            }
            Some(Came::Taken(keys, by)) => {
                let text = format!("{} belongs to “{}”.", keys::label(keys), KEYS[*by].label);
                let name = format!("{text} Enter uses the keys here instead, Escape leaves them there.");
                let chosen = keys.clone();
                let take = button("use-here", "Use here").primary().small().on_click(cx.listener(move |this, _, _, cx| {
                    this.keys.stop();
                    this.use_keys(at, &chosen, cx)
                }));
                // A press on the button must not take the keyboard from the keys, which would end the question.
                let take = div().flex_none().capture_any_mouse_down(|_, window, _| window.prevent_default()).child(take);
                (Some(row().min_w_0().gap(px(12.)).child(note(text, false)).child(take).into_any_element()), name)
            }
        };
        let inside = match waiting {
            None if now.is_empty() => div().text_size(px(12.)).text_color(t.text3).child("None").into_any_element(),
            None => caps(&keys::label(now), cx).into_any_element(),
            Some(Waiting { came: Came::Taken(keys, _), .. }) => caps(&keys::label(keys), cx).into_any_element(),
            Some(w) if w.held.modified() => {
                let held = [(w.held.control, "Ctrl"), (w.held.alt, "Alt"), (w.held.shift, "Shift")];
                let held = held.into_iter().filter(|(on, _)| *on).map(|(_, key)| keycap(key, cx));
                row().gap(px(4.)).text_color(t.text2).children(held).child("…").into_any_element()
            }
            Some(_) => div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(t.accent_ink).child("Press the new keys").into_any_element(),
        };
        let (hover, line) = (t.hover, t.accent);
        let field = row()
            .id(("keys", at))
            .track_focus(&self.keys.focus[at])
            .flex_none()
            .h(px(28.))
            .px(px(7.))
            // The caps end where those of the other rows do; what lights up around them reaches further.
            .mr(px(-8.))
            .rounded(px(8.))
            .border_1()
            .border_color(if waiting.is_some() { line } else { gpui::transparent_black() })
            .map(|el| match waiting {
                // As wide with the first keys in it as before, so that nothing beside it jumps.
                Some(_) => el.min_w(px(130.)).justify_center().bg(line.opacity(0.12)),
                None => el.hover(move |s| s.bg(hover)).tooltip(tip("Change the keys", None)),
            })
            .cursor_pointer()
            .focus_visible(ring(t.accent_ink))
            .role(Role::Button)
            .aria_label(name)
            .child(inside)
            .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, _, cx| {
                if let Some(w) = &mut this.keys.waiting {
                    w.held = e.modifiers;
                    cx.notify()
                }
            }))
            .on_key_up(cx.listener(|this, _, _, _| this.keys.let_go()))
            .on_click(cx.listener(move |this, _, window, cx| this.wait_for_keys(at, window, cx)));
        let back = (waiting.is_none() && now != k.first()).then(|| {
            let first = if k.first().is_empty() { "Back to no keys".into() } else { format!("Back to {}", keys::label(k.first())) };
            icon_button(("reset", at), "arrow-counter-clockwise", first)
                .size(28., 16.)
                .on_click(cx.listener(move |this, _, window, cx| this.reset_keys(at, window, cx)))
        });
        // The keys stay where they were clicked, whatever is said about them.
        let field = row().flex_none().gap(px(4.)).children(back).child(field);
        let line = row().min_h(px(30.)).gap(px(12.));
        let el = col().px(px(14.)).py(px(4.)).gap(px(4.));
        if beside {
            return el.child(line.child(k.label).child(grow().flex().justify_end().children(said)).child(field)).into_any_element();
        }
        el.child(line.child(grow().child(k.label)).child(field)).children(said).into_any_element()
    }

    pub(super) fn shortcuts(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let beside = room(window, cx) >= BESIDE;
        let changed = KEYS.iter().enumerate().any(|(at, k)| keys::shown(at, cx) != k.first());
        let reset = changed.then(|| button("reset-keys", "Reset all").on_click(|_, window, cx| reset_all(window, cx)));
        let about = "Click the keys of a shortcut, then press the ones you want instead";
        let mut groups = vec![section("", cx).row(setting("Your own keys", about, div().flex_none().children(reset), cx)).into_any_element()];
        // Which key sends is a setting; the other one starts a new line.
        let sending = if cx.settings().enter_sends { [("Enter", "Send"), ("Shift+Enter", "New line")] } else { [("Ctrl+Enter", "Send"), ("Enter", "New line")] };
        for group in GROUPS {
            let mut rows: Vec<AnyElement> = sending.iter().filter(|_| group == "Writing").map(|(keys, label)| fixed(keys, label, cx)).collect();
            for at in (0..KEYS.len()).filter(|at| KEYS[*at].group == group) {
                rows.push(self.shortcut(at, beside, cx));
            }
            rows.extend(HERE.iter().filter(|k| k.0 == group).map(|(_, keys, label)| fixed(keys, label, cx)));
            groups.push(section(group, cx).rows(rows).into_any_element());
        }
        groups
    }
}

fn reset_all(window: &mut Window, cx: &mut App) {
    let before = cx.settings().keys.clone();
    change(cx, |s| s.keys.clear());
    let said = Toast::new("All shortcuts reset").icon("keyboard").lasts(Duration::from_secs(7));
    nav::toast(said.action("Undo", move |_, cx| change(cx, |s| s.keys = before.clone())), window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_group_is_on_the_page_once() {
        for (group, label) in KEYS.iter().map(|k| (k.group, k.label)).chain(HERE.iter().map(|k| (k.0, k.2))) {
            assert!(GROUPS.contains(&group), "{label} is in {group}");
        }
        let mut seen = std::collections::HashSet::new();
        for (group, keys, label) in HERE {
            assert!(seen.insert((group, keys, label)), "{label} twice");
            assert!(!KEYS.iter().any(|k| k.group == *group && k.label == *label), "{label} twice");
        }
    }

    /// A place that reads its keys itself would never see them once they were a shortcut.
    #[test]
    fn keys_that_mean_something_in_one_place_cannot_be_a_shortcut() {
        for (_, all, label) in HERE.iter().chain(&[("Writing", "Ctrl+Enter, Shift+Enter", "Send")]) {
            for keys in all.split(", ") {
                let written = split(keys).join("-").to_lowercase().replace("esc", "escape");
                let k = Keystroke::parse_with_os(&written, gpui::OperatingSystem::Windows).unwrap();
                assert!(keys::refusal(&k).is_some(), "{keys} is {label}");
            }
        }
    }

    #[test]
    fn the_keys_of_the_viewer_are_listed() {
        let source = include_str!("../viewer.rs");
        let from = source.find("fn key(").unwrap();
        let body = &source[from..from + source[from..].find("_ => return").unwrap()];
        let listed: Vec<String> =
            HERE.iter().filter(|k| k.0 == "Pictures and videos").flat_map(|k| k.1.split(", ")).flat_map(split).map(|k| k.to_lowercase()).collect();
        for key in body.split('"').skip(1).step_by(2).filter(|k| *k != "=") {
            assert!(listed.iter().any(|k| k == key), "{key} is not on the page");
        }
    }

    #[test]
    fn the_keys_of_the_editor_are_listed() {
        // Git may have given the file the line ends of Windows.
        let source = include_str!("../editor.rs").replace("\r\n", "\n");
        let part = |from: &str, to: &str| source.split(from).nth(1).and_then(|s| s.split(to).next()).unwrap();
        let listed: Vec<String> =
            HERE.iter().filter(|k| k.0 == "Editing a photo").flat_map(|k| k.1.split(", ")).flat_map(split).map(|k| k.to_lowercase()).collect();
        let keys = part("fn key(", "\n    }\n").split('"').skip(1).step_by(2).filter(|k| *k != "=");
        let tools = part("fn about(self)", "\n    }\n").lines().filter_map(|l| l.rsplit('"').nth(1));
        for key in keys.chain(tools).map(str::to_lowercase) {
            assert!(listed.contains(&key), "{key} is not on the page");
        }
    }

    #[test]
    fn combinations_come_apart_into_their_keys() {
        assert_eq!(split("Ctrl+Shift+F"), ["Ctrl", "Shift", "F"]);
        assert_eq!(split("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(split("Ctrl+-"), ["Ctrl", "-"]);
        assert_eq!(split("+"), ["+"]);
        assert_eq!(split("Esc"), ["Esc"]);
    }
}
