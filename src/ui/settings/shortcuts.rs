//! Every key that does something, on one page.

use gpui::{AnyElement, App, Context, Div, IntoElement, ParentElement, Styled, px};

use super::SettingsPane;
use crate::settings::ActiveSettings;
use crate::ui::kit::*;
use crate::ui::{KEYS, key_label};

/// The groups from top to bottom.
const GROUPS: [&str; 11] = ["Find", "Chats", "Writing", "Selecting messages", "Lists and menus", "Pictures and videos", "Status", "Calls", "View", "Privacy", "App"];

/// Keys that mean something only in one place, which reads them itself. A comma stands between keys that
/// belong together, such as one for each direction.
const HERE: &[(&str, &str, &str)] = &[
    ("Find", ">", "Commands only, typed first after Ctrl+K"),
    ("Writing", "Tab", "Take the name, emoji or snippet that is offered"),
    ("Writing", "Up", "Edit your last message, when the box is empty"),
    ("Writing", "Tab, Shift+Tab", "Next or previous file, before you send several"),
    ("Writing", "Delete", "Take that file out, when it has no caption"),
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

impl SettingsPane {
    pub(super) fn shortcuts(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // Which key sends is a setting; the other one starts a new line.
        let sending = if cx.settings().enter_sends { [("Enter", "Send"), ("Shift+Enter", "New line")] } else { [("Ctrl+Enter", "Send"), ("Enter", "New line")] };
        let one = |keys: &str, label: &'static str| {
            row().min_h(px(38.)).px(px(14.)).py(px(8.)).gap(px(12.)).child(grow().child(label)).child(caps(keys, cx)).into_any_element()
        };
        GROUPS
            .iter()
            .map(|&group| {
                let first = sending.iter().filter(|_| group == "Writing").map(|(keys, label)| one(keys, label));
                let bound = KEYS.iter().filter(|k| k.0 == group).map(|(_, key, label)| one(&key_label(key), label));
                let here = HERE.iter().filter(|k| k.0 == group).map(|(_, keys, label)| one(keys, label));
                section(group, cx).rows(first.chain(bound).chain(here)).into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the program binds, as written in its source.
    fn bound() -> Vec<String> {
        [include_str!("../mod.rs"), include_str!("../chat/composer.rs")]
            .iter()
            .flat_map(|source| source.split("KeyBinding::new(\"").skip(1))
            .filter_map(|rest| rest.split('"').next().map(|key| key.replace("\\\\", "\\")))
            .collect()
    }

    #[test]
    fn what_is_listed_exists_and_what_exists_is_listed() {
        let bound = bound();
        for (_, key, label) in KEYS {
            assert!(bound.iter().any(|b| b == key), "{label}: {key} does nothing");
        }
        // Other ways to type a plus, and Escape, which every place has a line of its own for.
        let known = ["ctrl-=", "ctrl-shift-=", "ctrl-shift-+", "escape"];
        for key in bound.iter().filter(|b| !known.contains(&b.as_str())) {
            assert!(KEYS.iter().any(|k| k.1 == key), "{key} is not on the page");
        }
    }

    #[test]
    fn every_group_is_on_the_page_once() {
        for (group, _, label) in KEYS.iter().chain(HERE) {
            assert!(GROUPS.contains(group), "{label} is in {group}");
        }
        let mut seen = std::collections::HashSet::new();
        for (group, keys, label) in HERE {
            assert!(seen.insert((group, keys, label)), "{label} twice");
            assert!(!KEYS.iter().any(|k| k.0 == *group && k.2 == *label), "{label} twice");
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
    fn combinations_come_apart_into_their_keys() {
        assert_eq!(split("Ctrl+Shift+F"), ["Ctrl", "Shift", "F"]);
        assert_eq!(split("Ctrl++"), ["Ctrl", "+"]);
        assert_eq!(split("Ctrl+-"), ["Ctrl", "-"]);
        assert_eq!(split("+"), ["+"]);
        assert_eq!(split("Esc"), ["Esc"]);
    }
}
