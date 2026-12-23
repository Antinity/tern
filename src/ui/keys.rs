//! Every shortcut, once: what it does, the keys it comes with, and those it was given instead.
//!
//! The bindings, the palette, the tooltips, the menus and the page in the settings all take their keys from
//! here, so what is shown is what works. Whoever writes a shortcut into a text asks [`of`] for it.
//!
//! Keys are written as GPUI writes them, "ctrl-shift-f". Windows hands over a sign as the sign itself,
//! without the Shift it took: "ctrl-?" is Ctrl+Shift+/ on an American keyboard and Ctrl+Shift+ß on a German
//! one. What somebody chose therefore goes on working on every keyboard the sign can be typed on.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{Action, App, Global, KeyBinding, Keystroke, Modifiers, NoAction, OperatingSystem, SharedString, Unbind, Window};
use parking_lot::Mutex;

use super::*;
use crate::platform::{Chord, Everywhere};
use crate::settings::SettingsGlobal;

pub struct Shortcut {
    /// What the settings call it. It never changes, or somebody's keys would be forgotten.
    pub name: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    /// What it comes with. The first are the ones that are shown, the others only work as well.
    pub keys: &'static [&'static str],
    /// Where they count: "Tern" is the whole window.
    place: &'static str,
    action: fn() -> &'static str,
    bind: fn(&'static str, &str) -> KeyBinding,
}

impl Shortcut {
    /// The keys it comes with, "" for none.
    pub fn first(&self) -> &'static str {
        self.keys.first().copied().unwrap_or_default()
    }
    /// It works in every program.
    pub fn is_anywhere(&self) -> bool {
        self.place == ANYWHERE
    }
}

/// The whole computer. There Windows listens and not GPUI.
const ANYWHERE: &str = "anywhere";

const fn key<A: Action + Default>(name: &'static str, group: &'static str, keys: &'static [&'static str], label: &'static str) -> Shortcut {
    let bind = |keys: &'static str, place: &str| KeyBinding::new(keys, A::default(), Some(place));
    Shortcut { name, group, label, keys, place: "Tern", action: A::name_for_type, bind }
}
/// Counts in the message field only, and there it comes before the others.
const fn writing<A: Action + Default>(name: &'static str, keys: &'static [&'static str], label: &'static str) -> Shortcut {
    Shortcut { place: "Composer", ..key::<A>(name, "Writing", keys, label) }
}
/// Counts in every program. It comes without keys, because any could be those of another program.
const fn anywhere(name: &'static str, group: &'static str, label: &'static str) -> Shortcut {
    Shortcut { place: ANYWHERE, ..key::<NoAction>(name, group, &[], label) }
}

pub const KEYS: &[Shortcut] = &[
    key::<OpenPalette>("go-to", "Find", &["ctrl-k"], "Go to a chat or command"),
    key::<SearchAll>("search-all", "Find", &["ctrl-shift-f"], "Search all messages"),
    key::<SearchChat>("search-chat", "Find", &["ctrl-f"], "Search in this chat"),
    key::<GoToDay>("go-to-day", "Find", &["ctrl-g"], "Go to a day in this chat"),
    key::<NewChat>("new-chat", "Chats", &["ctrl-n"], "New chat"),
    key::<NewGroup>("new-group", "Chats", &["ctrl-shift-n"], "New group"),
    key::<NextChat>("next-chat", "Chats", &["ctrl-tab"], "Next chat"),
    key::<PreviousChat>("previous-chat", "Chats", &["ctrl-shift-tab"], "Previous chat"),
    key::<NextUnread>("next-unread", "Chats", &["alt-shift-down"], "Next unread chat"),
    key::<ToggleInfo>("chat-info", "Chats", &["ctrl-shift-i"], "Chat info"),
    key::<ArchiveChat>("archive", "Chats", &["ctrl-e"], "Archive chat"),
    key::<MuteChat>("mute", "Chats", &["ctrl-shift-m"], "Mute chat"),
    key::<PinChat>("pin", "Chats", &["ctrl-shift-p"], "Pin chat"),
    key::<MarkUnread>("mark-unread", "Chats", &["ctrl-shift-u"], "Mark as unread"),
    writing::<Bold>("bold", &["ctrl-b"], "Bold"),
    writing::<Italic>("italic", &["ctrl-i"], "Italic"),
    writing::<Strike>("strikethrough", &["ctrl-shift-x"], "Strikethrough"),
    writing::<Code>("code", &["ctrl-shift-c"], "Code"),
    key::<ShowChats>("chats", "View", &["ctrl-1"], "Chats"),
    key::<ShowStatus>("status", "View", &["ctrl-2"], "Updates"),
    key::<ShowCalls>("calls", "View", &["ctrl-3"], "Calls"),
    key::<ShowStarred>("starred", "View", &["ctrl-4"], "Starred messages"),
    key::<OpenSettings>("settings", "View", &["ctrl-,"], "Settings"),
    key::<OpenStudio>("studio", "View", &["ctrl-shift-a"], "Appearance studio"),
    key::<OpenShortcuts>("shortcuts", "View", &["ctrl-/"], "Keyboard shortcuts"),
    key::<ToggleSidebar>("chat-list", "View", &["ctrl-\\"], "Show or hide the chat list"),
    // The plus is typed with Shift on some keyboards and without on others, and the number pad has its own.
    key::<ZoomIn>("zoom-in", "View", &["ctrl-+", "ctrl-=", "ctrl-shift-=", "ctrl-shift-+"], "Zoom in"),
    key::<ZoomOut>("zoom-out", "View", &["ctrl--"], "Zoom out"),
    key::<ZoomReset>("zoom-reset", "View", &["ctrl-0"], "Actual size"),
    key::<LockNow>("lock", "Privacy", &["ctrl-shift-l"], "Lock Tern"),
    key::<ToggleDiscreet>("discreet", "Privacy", &["ctrl-shift-h"], "Discreet mode"),
    anywhere("show-tern", "App", "Show or hide Tern"),
    key::<Quit>("quit", "App", &["ctrl-q"], "Quit"),
];

// ---- what is in use ---------------------------------------------------------------------------

/// Other keys than the ones a shortcut comes with, by its name; "" is none at all.
pub type Changes = BTreeMap<String, String>;

/// The keys of every shortcut in the order of [`KEYS`], the ones that are shown first.
type InUse = Vec<Vec<&'static str>>;

/// What is bound at the moment.
struct Bound(InUse);
impl Global for Bound {}

/// Binds the keys, and binds them again whenever the settings name others.
pub fn install(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Close, Some("Tern"))]);
    cx.set_global(Bound(vec![vec![]; KEYS.len()]));
    follow(cx);
    cx.observe_global::<SettingsGlobal>(follow).detach();
}

fn follow(cx: &mut App) {
    let new = in_use(&cx.settings().keys);
    let bindings = rebind(&cx.global::<Bound>().0, &new);
    let everywhere = anywhere_in(&new) != anywhere_in(&cx.global::<Bound>().0);
    if everywhere || !bindings.is_empty() {
        cx.bind_keys(bindings);
        cx.set_global(Bound(new));
    }
    if everywhere {
        ask_windows(cx)
    }
}

/// The bindings to add when other keys come into use.
///
/// GPUI can only add bindings, and of several for the same keys the last one counts. What is no longer in
/// use is switched off by the name of its action: a `NoAction` in the message field would also silence
/// whatever these keys are given to in the rest of the window.
fn rebind(old: &InUse, new: &InUse) -> Vec<KeyBinding> {
    let all = || KEYS.iter().zip(old.iter().zip(new)).filter(|(k, _)| !k.is_anywhere());
    let off = all().flat_map(|(k, (old, new))| {
        let gone = old.iter().filter(move |keys| !new.contains(keys));
        gone.map(move |keys| KeyBinding::new(keys, Unbind((k.action)().into()), Some(k.place)))
    });
    let on = all().flat_map(|(k, (old, new))| new.iter().filter(move |keys| !old.contains(keys)).map(move |keys| (k.bind)(keys, k.place)));
    off.chain(on).collect()
}

/// What the changes come to. Keys that somebody chose are never also those of a shortcut that comes with
/// them, for instance one that is newer than the choice. Names and keys that mean nothing are passed over,
/// and of two equal choices, in a file that was written by hand, the second.
fn in_use(changes: &Changes) -> InUse {
    let mut taken = vec![];
    let mut choice = |k: &Shortcut| {
        let keys = changes.get(k.name)?;
        if keys.is_empty() {
            return Some("");
        }
        let keys = read(keys).filter(|keys| *keys != k.first() && !taken.contains(keys) && !(k.is_anywhere() && is_common(&held(keys))))?;
        taken.push(keys);
        Some(keys)
    };
    let chosen: Vec<_> = KEYS.iter().map(&mut choice).collect();
    let all = KEYS.iter().zip(chosen).map(|(k, chosen)| match chosen {
        Some("") => vec![],
        Some(keys) => vec![keys],
        None => k.keys.iter().copied().filter(|keys| !taken.contains(keys)).collect(),
    });
    all.collect()
}

/// The keys shown for a shortcut, as GPUI writes them, and "" when it has none.
pub fn shown(at: usize, cx: &App) -> &'static str {
    cx.global::<Bound>().0[at].first().copied().unwrap_or_default()
}

/// The keys of an action as people write them, "Ctrl+N", and nothing when it has none.
pub fn of<A: Action>(cx: &App) -> SharedString {
    let at = KEYS.iter().position(|k| (k.action)() == A::name_for_type());
    at.map(|at| shown(at, cx)).filter(|keys| !keys.is_empty()).map(label).unwrap_or_default().into()
}

/// Which other shortcut these keys belong to.
pub fn owner(keys: &str, but: usize, cx: &App) -> Option<usize> {
    owner_in(&cx.global::<Bound>().0, keys, but)
}
fn owner_in(all: &InUse, keys: &str, but: usize) -> Option<usize> {
    all.iter().enumerate().position(|(at, has)| at != but && has.contains(&keys))
}

/// Gives a shortcut other keys, or none with "", and takes them away from the one that had them. Only what
/// differs from the way Tern comes is kept.
pub fn give(changes: &mut Changes, at: usize, keys: &str) {
    for (k, has) in KEYS.iter().zip(in_use(changes)) {
        if has.first() == Some(&keys) {
            changes.insert(k.name.to_owned(), String::new());
        }
    }
    let k = &KEYS[at];
    if k.first() == keys {
        changes.remove(k.name);
    } else {
        changes.insert(k.name.to_owned(), keys.to_owned());
    }
}

// ---- keys that work in every program ------------------------------------------------------------

struct Anywhere {
    ears: Everywhere,
    /// Another program has the keys.
    taken: bool,
}
impl Global for Anywhere {}

enum Heard {
    Pressed,
    /// Whether the keys that were asked for could be had.
    Had(bool),
}

fn anywhere_in(all: &InUse) -> Option<&'static str> {
    KEYS.iter().zip(all).find(|(k, _)| k.is_anywhere()).and_then(|(_, keys)| keys.first().copied())
}

/// Listens for the keys that bring Tern to the front from any program. `window` is the main one.
pub fn listen_anywhere(window: &Window, cx: &mut App) {
    let (tell, heard) = async_channel::unbounded();
    let answer = tell.clone();
    let ears = Everywhere::start(move || _ = tell.try_send(Heard::Pressed), move |had| _ = answer.try_send(Heard::Had(had)));
    let Some(ears) = ears else { return log::warn!("nothing listens for keys in other programs") };
    cx.set_global(Anywhere { ears, taken: false });
    ask_windows(cx);
    let main = window.window_handle();
    cx.spawn(async move |cx| {
        while let Ok(heard) = heard.recv().await {
            cx.update(|cx| match heard {
                Heard::Had(had) => {
                    cx.global_mut::<Anywhere>().taken = !had;
                    cx.refresh_windows();
                }
                // Somebody is choosing other keys, and tried the ones there are.
                Heard::Pressed if RECORDING.load(Ordering::Relaxed) => {}
                Heard::Pressed => _ = main.update(cx, |_, window, cx| shell::show_or_hide(window, cx)),
            });
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        cx.global::<Anywhere>().ears.listen_for(None);
        async {}
    })
    .detach();
}

/// Tells Windows the keys that are in use now.
fn ask_windows(cx: &mut App) {
    let keys = anywhere_in(&cx.global::<Bound>().0);
    if !cx.has_global::<Anywhere>() {
        return;
    }
    let chord = keys.and_then(chord);
    let anywhere = cx.global_mut::<Anywhere>();
    // A sign that is on no key of this keyboard cannot be pressed either.
    anywhere.taken = keys.is_some() && chord.is_none();
    anywhere.ears.listen_for(chord);
}

fn chord(keys: &str) -> Option<Chord> {
    let k = Keystroke::parse_with_os(keys, OperatingSystem::Windows).ok()?;
    Chord::new(k.modifiers.control, k.modifiers.alt, k.modifiers.shift, &k.key)
}

/// Whether this shortcut has keys that do nothing, because another program has them.
pub fn is_taken(at: usize, cx: &App) -> bool {
    KEYS[at].is_anywhere() && cx.try_global::<Anywhere>().is_some_and(|a| a.taken)
}

/// Keys are being chosen, and none of them may do anything yet.
static RECORDING: AtomicBool = AtomicBool::new(false);

/// Keeps the keys that work everywhere from doing so for as long as what it gives is kept.
pub fn hush() -> Hush {
    RECORDING.store(true, Ordering::Relaxed);
    Hush(())
}
pub struct Hush(());
impl Drop for Hush {
    fn drop(&mut self) {
        RECORDING.store(false, Ordering::Relaxed);
    }
}

// ---- reading and writing ----------------------------------------------------------------------

/// "ctrl-shift-f", with the held keys always in the same order.
pub fn written(k: &Keystroke) -> String {
    k.unparse(OperatingSystem::Windows)
}

/// Keys from the settings, unless they are broken or could not have been chosen.
fn read(keys: &str) -> Option<&'static str> {
    let k = Keystroke::parse_with_os(keys, OperatingSystem::Windows).ok()?;
    refusal(&k).is_none().then(|| kept(written(&k)))
}

/// What has to be held for these keys.
fn held(keys: &str) -> Modifiers {
    Keystroke::parse_with_os(keys, OperatingSystem::Windows).map(|k| k.modifiers).unwrap_or_default()
}
/// Keys like F5 and Ctrl+T mean something in nearly every program.
fn is_common(held: &Modifiers) -> bool {
    !held.alt && !(held.control && held.shift)
}

/// GPUI wants keys that last as long as the program. Every combination is kept once.
fn kept(keys: String) -> &'static str {
    static KEPT: Mutex<Vec<&'static str>> = Mutex::new(vec![]);
    let mut all = KEPT.lock();
    if let Some(known) = all.iter().find(|k| **k == keys) {
        return known;
    }
    let keys: &'static str = keys.leak();
    all.push(keys);
    keys
}

/// "ctrl-shift-f" as people write it: "Ctrl+Shift+F".
pub fn label(keys: &str) -> String {
    let (held, last) = match keys.strip_suffix('-') {
        Some(rest) => (rest, "-"),
        None => keys.rsplit_once('-').unwrap_or(("", keys)),
    };
    held.split('-').filter(|k| !k.is_empty()).chain([last]).map(cap).collect::<Vec<_>>().join("+")
}

/// What is printed on a key.
fn cap(key: &str) -> String {
    match key {
        "escape" => "Esc".into(),
        "pageup" => "Page Up".into(),
        "pagedown" => "Page Down".into(),
        "back" => "Browser Back".into(),
        "forward" => "Browser Forward".into(),
        // The capital of ß is two letters, and on no key.
        "ß" => key.into(),
        _ => {
            let mut letters = key.chars();
            letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect()
        }
    }
}

/// Whether a key types something: a letter, a digit, a sign or a space.
fn types(key: &str) -> bool {
    let mut letters = key.chars();
    key == "space" || matches!((letters.next(), letters.next()), (Some(c), None) if !c.is_whitespace() && !c.is_control())
}
/// The keys that have a name.
fn is_named(key: &str) -> bool {
    const NAMED: [&str; 17] = [
        "backspace", "enter", "tab", "up", "down", "left", "right", "home", "end", "pageup", "pagedown", "back", "forward", "escape", "insert",
        "delete", "menu",
    ];
    NAMED.contains(&key) || (1..=24).any(|n| key == format!("f{n}"))
}

/// [`refusal`] for one shortcut: what works everywhere must not take away what other programs need.
pub fn refusal_for(at: usize, k: &Keystroke) -> Option<String> {
    let common = || KEYS[at].is_anywhere() && is_common(&k.modifiers);
    refusal(k).or_else(|| common().then(|| format!("{} means something in other programs. Add Alt.", label(&written(k)))))
}

/// Why these keys have to stay what they are, in a sentence; `None` when they can be a shortcut.
pub fn refusal(k: &Keystroke) -> Option<String> {
    let (key, m) = (k.key.as_str(), k.modifiers);
    let said = label(&written(k));
    // The right Alt key arrives as Ctrl and Alt. On many keyboards it is the only way to type € or @.
    if let Some(sign) = k.key_char.as_deref().filter(|sign| m.control && m.alt && !sign.trim().is_empty()) {
        return Some(format!("{said} types {sign} on this keyboard."));
    }
    let why = match (key, m.control, m.alt, m.shift) {
        _ if m.platform || m.function => "belongs to Windows",
        ("tab" | "escape", _, true, _) | ("escape", true, ..) | ("space", false, true, _) | ("delete", true, true, _) => "belongs to Windows",
        ("f4", false, true, _) => "already closes the window",
        ("escape", ..) => "already closes what is open",
        ("enter", _, false, _) => "already sends and chooses",
        ("tab", false, ..) => "already goes to the next button or field",
        ("menu", ..) | ("f10", false, false, true) => "already opens menus",
        ("a", true, false, false) => "already selects everything",
        ("c" | "insert", true, false, false) => "already copies",
        ("x", true, false, false) | ("delete", false, false, true) => "already cuts",
        ("v", true, false, false) | ("insert", false, false, true) => "already pastes",
        ("z", true, false, false) => "already takes back what you typed",
        ("y", true, false, false) => "already brings back what you took back",
        ("s", true, false, false) => "already saves the picture you are looking at",
        ("backspace" | "delete", false, false, _) | ("backspace" | "delete", true, false, false) => "already deletes",
        ("left" | "right" | "home" | "end", _, false, _) | ("up" | "down" | "pageup" | "pagedown", false, false, _) => "already moves through text",
        ("left" | "right", false, true, true) => "already selects text",
        ("up" | "down", true, true, false) => "already puts another cursor into your text",
        _ if !types(key) && !is_named(key) => "cannot be a shortcut",
        (_, false, false, _) if types(key) => "is for typing. Add Ctrl or Alt",
        _ => return None,
    };
    Some(format!("{said} {why}."))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::{KeyContext, Keymap};

    use super::*;

    fn at(name: &str) -> usize {
        KEYS.iter().position(|k| k.name == name).unwrap()
    }
    fn stroke(keys: &str) -> Keystroke {
        Keystroke::parse_with_os(keys, OperatingSystem::Windows).unwrap()
    }
    fn changes(all: &[(&str, &str)]) -> Changes {
        all.iter().map(|(name, keys)| (name.to_string(), keys.to_string())).collect()
    }
    fn keys_of(name: &str, changes: &Changes) -> Vec<&'static str> {
        in_use(changes)[at(name)].clone()
    }

    #[test]
    fn what_tern_comes_with_could_have_been_chosen_and_is_there_once() {
        let mut seen = HashSet::new();
        for k in KEYS {
            assert!(seen.insert(k.name), "{} twice", k.name);
            for keys in k.keys {
                assert!(seen.insert(keys), "{keys} twice");
                assert_eq!(read(keys), Some(*keys), "{}", k.label);
            }
        }
    }

    #[test]
    fn every_action_has_a_shortcut() {
        let source = include_str!("mod.rs").split("actions!(").nth(1).unwrap().split(");").next().unwrap();
        let names: Vec<&str> = source.split('[').nth(1).unwrap().split(']').next().unwrap().split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
        assert!(names.len() > 30);
        // Escape stays Escape.
        for name in names.into_iter().filter(|n| *n != "Close") {
            assert!(KEYS.iter().any(|k| (k.action)() == format!("tern::{name}")), "{name} has no keys");
        }
    }

    #[test]
    fn shortcuts_read_like_shortcuts() {
        for (keys, wanted) in [
            ("ctrl-shift-f", "Ctrl+Shift+F"), ("ctrl--", "Ctrl+-"), ("ctrl-+", "Ctrl++"), ("alt-shift-down", "Alt+Shift+Down"), ("ctrl-,", "Ctrl+,"),
            ("f5", "F5"), ("ctrl-pageup", "Ctrl+Page Up"), ("alt-ö", "Alt+Ö"), ("ctrl-ß", "Ctrl+ß"), ("", ""),
        ] {
            assert_eq!(label(keys), wanted);
        }
    }

    #[test]
    fn keys_are_written_the_way_they_are_read() {
        for (typed, wanted) in [
            ("shift-ctrl-j", "ctrl-shift-j"), ("Ctrl-Alt-J", "ctrl-alt-shift-j"), ("ctrl--", "ctrl--"), ("ctrl-shift-/", "ctrl-shift-/"), ("ctrl-?", "ctrl-?"),
            ("f24", "f24"), ("shift-f5", "shift-f5"), ("insert", "insert"), ("CTRL-PAGEUP", "ctrl-pageup"), ("ctrl-Ö", "ctrl-Ö"), ("alt-j->x", "alt-j"),
        ] {
            assert_eq!(read(typed), Some(wanted), "{typed}");
        }
        for broken in ["", "ctrl", "ctrl-", "ctrl-shift", "ctrl-k ctrl-j", "ctrl-k-j", "k j", "hello", "ctrl-hello", "f25", "f01", "ctrl- ", "-ctrl", "\u{7}"] {
            assert_eq!(read(broken), None, "{broken:?}");
        }
    }

    #[test]
    fn keys_that_are_needed_elsewhere_are_refused_and_say_why() {
        for (keys, why) in [
            ("ctrl-c", "Ctrl+C already copies."), ("ctrl-v", "pastes"), ("ctrl-x", "cuts"), ("ctrl-a", "selects"), ("ctrl-z", "takes back"),
            ("ctrl-y", "brings back"), ("alt-f4", "closes the window"), ("ctrl-alt-delete", "belongs to Windows"), ("alt-tab", "belongs to Windows"),
            ("alt-space", "belongs to Windows"), ("win-e", "belongs to Windows"), ("ctrl-shift-escape", "belongs to Windows"), ("enter", "sends"),
            ("ctrl-enter", "sends"), ("tab", "next button"), ("shift-tab", "next button"), ("escape", "closes what is open"), ("n", "N is for typing."),
            ("shift-n", "Shift+N is for typing."), ("?", "is for typing"), ("space", "Space is for typing."), ("left", "moves"), ("ctrl-shift-home", "moves"),
            ("shift-f10", "menus"), ("backspace", "deletes"), ("ctrl-backspace", "deletes"), ("shift-insert", "pastes"), ("ctrl-insert", "copies"),
        ] {
            let said = refusal(&stroke(keys)).unwrap_or_else(|| panic!("{keys} can be used"));
            assert!(said.contains(why), "{keys}: {said}");
        }
        for fine in ["ctrl-j", "alt-j", "ctrl-shift-v", "ctrl-alt-j", "f1", "f24", "shift-f5", "insert", "ctrl-space", "ctrl-pagedown", "alt-down", "ctrl-shift-tab", "ctrl-?", "alt-enter"] {
            assert_eq!(refusal(&stroke(fine)), None, "{fine}");
        }
    }

    #[test]
    fn what_works_everywhere_leaves_other_programs_their_keys() {
        let here = at("show-tern");
        assert!(KEYS[here].is_anywhere() && KEYS[here].first().is_empty(), "none at first");
        for (keys, why) in [("ctrl-j", "Ctrl+J means something in other programs. Add Alt."), ("f5", "other programs"), ("shift-f5", "other programs"), ("ctrl-c", "copies")] {
            let said = refusal_for(here, &stroke(keys)).unwrap_or_else(|| panic!("{keys} can be used"));
            assert!(said.contains(why), "{keys}: {said}");
        }
        assert_eq!(refusal_for(at("new-chat"), &stroke("ctrl-j")), None);
        for fine in ["ctrl-alt-j", "ctrl-shift-j", "alt-j", "alt-shift-f5"] {
            assert_eq!(refusal_for(here, &stroke(fine)), None, "{fine}");
            assert!(chord(fine).is_some(), "{fine}");
        }
        // Nor can a file that was written by hand take them away.
        assert_eq!(anywhere_in(&in_use(&changes(&[("show-tern", "ctrl-j")]))), None);
        assert_eq!(anywhere_in(&in_use(&changes(&[("show-tern", "ctrl-alt-j")]))), Some("ctrl-alt-j"));
    }

    #[test]
    fn what_works_everywhere_is_not_bound_in_the_window_as_well() {
        let mut c = changes(&[]);
        let before = in_use(&c);
        give(&mut c, at("show-tern"), "ctrl-shift-n");
        assert_eq!(c, changes(&[("new-group", ""), ("show-tern", "ctrl-shift-n")]), "taken from the one that had it");
        let mut keymap = Keymap::default();
        keymap.add_bindings(rebind(&vec![vec![]; KEYS.len()], &before));
        keymap.add_bindings(rebind(&before, &in_use(&c)));
        assert!(pressed(&keymap, "ctrl-shift-n").is_empty());
        give(&mut c, at("show-tern"), "");
        assert_eq!(c, changes(&[("new-group", "")]), "without keys is how it comes");
    }

    #[test]
    fn a_sign_that_needs_the_right_alt_key_can_still_be_typed() {
        let euro = Keystroke { key_char: Some("€".into()), ..stroke("ctrl-alt-e") };
        assert_eq!(refusal(&euro).as_deref(), Some("Ctrl+Alt+E types € on this keyboard."));
        // Windows says what a key types with Alt alone, too, although no text field takes it.
        assert_eq!(refusal(&Keystroke { key_char: Some("j".into()), ..stroke("alt-j") }), None);
    }

    #[test]
    fn a_choice_takes_the_place_of_all_the_keys_it_came_with() {
        assert_eq!(keys_of("zoom-in", &changes(&[])), ["ctrl-+", "ctrl-=", "ctrl-shift-=", "ctrl-shift-+"]);
        assert_eq!(keys_of("zoom-in", &changes(&[("zoom-in", "ctrl-alt-j")])), ["ctrl-alt-j"]);
        assert!(keys_of("zoom-in", &changes(&[("zoom-in", "")])).is_empty());
    }

    #[test]
    fn what_a_file_says_wrongly_is_passed_over() {
        let wrong = changes(&[("new-chat", "ctrl-"), ("new-group", "ctrl-c"), ("no-such-thing", "ctrl-j"), ("quit", "ctrl-k ctrl-q"), ("lock", "ctrl-shift-l")]);
        assert_eq!(in_use(&wrong), in_use(&changes(&[])));
        // Twice the same: the first on the page has them, the other keeps its own.
        let twice = changes(&[("new-chat", "ctrl-j"), ("quit", "ctrl-j")]);
        assert_eq!((keys_of("new-chat", &twice), keys_of("quit", &twice)), (vec!["ctrl-j"], vec!["ctrl-q"]));
        // Somebody's choice comes before what another one comes with.
        let taken = changes(&[("quit", "ctrl-n"), ("next-chat", "ctrl-=")]);
        assert_eq!(keys_of("quit", &taken), ["ctrl-n"]);
        assert!(keys_of("new-chat", &taken).is_empty());
        assert_eq!(keys_of("zoom-in", &taken), ["ctrl-+", "ctrl-shift-=", "ctrl-shift-+"]);
    }

    #[test]
    fn keys_go_from_one_to_the_other_and_only_changes_are_kept() {
        let mut c = changes(&[]);
        assert_eq!(owner_in(&in_use(&c), "ctrl-k", at("new-chat")), Some(at("go-to")));
        assert_eq!(owner_in(&in_use(&c), "ctrl-k", at("go-to")), None);
        assert_eq!(owner_in(&in_use(&c), "ctrl-=", at("new-chat")), Some(at("zoom-in")));
        give(&mut c, at("new-chat"), "ctrl-j");
        assert_eq!(c, changes(&[("new-chat", "ctrl-j")]));
        give(&mut c, at("quit"), "ctrl-j");
        assert_eq!(c, changes(&[("new-chat", ""), ("quit", "ctrl-j")]));
        give(&mut c, at("new-chat"), "ctrl-n");
        give(&mut c, at("quit"), "ctrl-q");
        assert!(c.is_empty(), "{c:?}");
        // One of the other ways to zoom in does not cost it the first.
        give(&mut c, at("next-chat"), "ctrl-=");
        assert_eq!((keys_of("zoom-in", &c)[0], c.len()), ("ctrl-+", 1));
        give(&mut c, at("next-chat"), "");
        assert_eq!(c, changes(&[("next-chat", "")]));
        assert!(in_use(&c).iter().flatten().all(|keys| !keys.is_empty()));
    }

    /// What these keys lead to while the message field has the keyboard.
    fn pressed(keymap: &Keymap, keys: &str) -> Vec<&'static str> {
        let places = ["Root", "Tern", "Composer", "Input"].map(|place| KeyContext::parse(place).unwrap());
        keymap.bindings_for_input(&[stroke(keys)], &places).0.iter().map(|b| b.action().name()).collect()
    }

    #[test]
    fn only_the_keys_in_use_do_something() {
        let mut keymap = Keymap::default();
        let (mut c, mut now) = (changes(&[]), vec![vec![]; KEYS.len()]);
        let mut apply = |c: &Changes, keymap: &mut Keymap| {
            let new = in_use(c);
            keymap.add_bindings(rebind(&now, &new));
            now = new;
        };
        apply(&c, &mut keymap);
        assert_eq!(pressed(&keymap, "ctrl-n"), ["tern::NewChat"]);
        assert_eq!(pressed(&keymap, "ctrl-="), ["tern::ZoomIn"]);

        // To and fro, and back to the first: each key does one thing, and those left behind nothing.
        for _ in 0..50 {
            for keys in ["ctrl-j", "ctrl-alt-j", "ctrl-n"] {
                give(&mut c, at("new-chat"), keys);
                apply(&c, &mut keymap);
                for other in ["ctrl-j", "ctrl-alt-j", "ctrl-n"] {
                    assert_eq!(pressed(&keymap, other), if other == keys { vec!["tern::NewChat"] } else { vec![] }, "{other} after {keys}");
                }
            }
        }
        // Keys of the message field mean something else in the rest of the window, and there as well.
        give(&mut c, at("next-chat"), "ctrl-b");
        apply(&c, &mut keymap);
        assert_eq!(pressed(&keymap, "ctrl-b"), ["tern::NextChat"]);
        assert!(pressed(&keymap, "ctrl-tab").is_empty());
        give(&mut c, at("bold"), "ctrl-b");
        apply(&c, &mut keymap);
        assert_eq!(pressed(&keymap, "ctrl-b"), ["tern::Bold"]);
        give(&mut c, at("zoom-in"), "ctrl-+");
        give(&mut c, at("next-chat"), "ctrl-=");
        apply(&c, &mut keymap);
        assert_eq!((pressed(&keymap, "ctrl-="), pressed(&keymap, "ctrl-+")), (vec!["tern::NextChat"], vec!["tern::ZoomIn"]));
        c.clear();
        apply(&c, &mut keymap);
        for k in KEYS {
            for keys in k.keys {
                assert_eq!(pressed(&keymap, keys), [(k.action)()], "{keys}");
            }
        }
    }
}
