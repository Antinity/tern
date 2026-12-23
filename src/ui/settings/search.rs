//! Where every setting is, so typing a word finds it.

use super::Section;

pub struct Entry {
    pub section: Section,
    /// Which group of the page it is in, counted from the top.
    pub group: usize,
    pub label: &'static str,
    /// Other words people would use.
    words: &'static str,
}

const fn e(section: Section, group: usize, label: &'static str, words: &'static str) -> Entry {
    Entry { section, group, label, words }
}

use Section::*;
pub const INDEX: &[Entry] = &[
    e(Account, 0, "Photo", "picture avatar profile"),
    e(Account, 0, "Name", "profile"),
    e(Account, 0, "About", "status bio text"),
    e(Account, 0, "Phone number", "linked device"),
    e(Account, 1, "Start with Windows", "startup boot autostart login"),
    e(Account, 1, "Keep running when closed", "tray close background"),
    e(Account, 1, "Start hidden", "tray minimised"),
    e(Account, 1, "Keep on top", "always window pin"),
    e(Account, 2, "Add another account", "profile second number work"),
    e(Account, 3, "Log out", "unlink sign out remove device"),
    e(Appearance, 0, "Light or dark", "theme mode night system"),
    e(Appearance, 1, "Start from a style", "whatsapp imessage telegram signal messenger discord slack tern theme"),
    e(Appearance, 1, "Surprise me", "random shuffle mix"),
    e(Appearance, 2, "Colours", "palette theme colors"),
    e(Appearance, 2, "Accent", "colour color hex"),
    e(Appearance, 3, "Bubble shape", "tail rounded message"),
    e(Appearance, 3, "My messages", "side left right own"),
    e(Appearance, 3, "Gradient", "bubble shade"),
    e(Appearance, 3, "Corner radius", "round bubble"),
    e(Appearance, 3, "Bubble width", "wide"),
    e(Appearance, 3, "Message spacing", "density compact cozy roomy"),
    e(Appearance, 4, "Text size", "font large"),
    e(Appearance, 4, "Avatar shape", "face picture round square"),
    e(Appearance, 4, "Avatars in chats", "face picture"),
    e(Appearance, 4, "Time", "clock timestamp"),
    e(Appearance, 4, "Ticks", "read delivered checks receipts"),
    e(Appearance, 4, "Reactions", "emoji place"),
    e(Appearance, 4, "Coloured names", "group sender color"),
    e(Appearance, 4, "Big emoji", "large"),
    e(Appearance, 5, "Emoji", "twemoji noto openmoji windows apple meta samsung font folder set custom"),
    e(Appearance, 6, "Wallpaper", "background picture doodle"),
    e(Appearance, 6, "Wallpaper strength", "background contrast"),
    e(Appearance, 7, "Interface size", "zoom scale larger smaller everything"),
    e(Appearance, 7, "Composer", "message box input"),
    e(Appearance, 7, "Chat list", "rows inset cards edge"),
    e(Appearance, 7, "Chat list spacing", "density compact cozy roomy rows"),
    e(Appearance, 7, "Navigation", "rail labels bottom bar"),
    e(Appearance, 7, "Window buttons", "controls mac windows close minimise"),
    e(Appearance, 8, "Easing", "animation curve apple spring bouncy bezier movement"),
    e(Appearance, 8, "Speed", "animation motion slow fast quick instant"),
    e(Appearance, 8, "Messages glide up", "animation new message scroll smooth"),
    e(Appearance, 8, "Reduce motion", "animation accessibility still"),
    e(Appearance, 9, "Motion", "animation effect incoming outgoing popover panel indicator toast"),
    e(Appearance, 9, "Typing style", "dots bounce pulse wave"),
    e(Appearance, 10, "Your looks", "save export import file theme"),
    e(Chats, 0, "Enter sends", "return key new line"),
    e(Chats, 0, "Double-click a message", "react reply"),
    e(Chats, 0, "Undo send", "take back delay seconds"),
    e(Chats, 0, "24-hour clock", "time am pm"),
    e(Chats, 0, "Link previews", "url website card"),
    e(Chats, 1, "Quick reactions", "emoji heart thumbs"),
    e(Chats, 2, "Automatic download", "photos videos documents voice media size limit"),
    e(Chats, 3, "Snippets", "shortcut text template quick reply"),
    e(Notifications, 0, "Notifications", "alerts banner sound"),
    e(Notifications, 0, "Groups", "alerts"),
    e(Notifications, 0, "Reactions", "alerts emoji"),
    e(Notifications, 0, "Show message text", "preview content"),
    e(Notifications, 0, "Send a test", "try notification"),
    e(Notifications, 1, "Focus hours", "quiet do not disturb night sleep"),
    e(Notifications, 2, "Keywords", "words always notify"),
    e(Calls, 0, "Ringtone", "sound ring incoming"),
    e(Calls, 1, "Microphone", "device audio input"),
    e(Calls, 1, "Loudspeaker", "device audio output headset"),
    e(Calls, 1, "Camera", "device video webcam"),
    e(Privacy, 0, "Send read receipts", "blue ticks ghost seen"),
    e(Privacy, 0, "Show when I type", "typing ghost"),
    e(Privacy, 0, "Appear online", "ghost presence"),
    e(Privacy, 1, "Keep deleted messages", "revoked removed"),
    e(Privacy, 1, "Discreet mode", "hide names blur"),
    e(Privacy, 1, "Hide from screenshots", "screen sharing capture record"),
    e(Privacy, 2, "Passcode", "lock password pin"),
    e(Privacy, 2, "Lock automatically", "minutes idle"),
    e(Privacy, 3, "Who can see my last seen", "online profile photo about groups"),
    e(Privacy, 4, "Blocked contacts", "unblock"),
    e(Storage, 0, "Space used", "disk size files"),
    e(Storage, 1, "Free up space by chat", "clear media delete files"),
    e(Shortcuts, 0, "Keyboard shortcuts", "keys hotkeys"),
    e(About, 0, "Version", "tern unofficial"),
    e(About, 1, "Open source licences", "legal credits"),
];

/// Settings whose name or other words contain every word of `query`; matches in the name come first.
pub fn find(query: &str) -> Vec<&'static Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return vec![];
    }
    let mut hits: Vec<(u8, &Entry)> = INDEX
        .iter()
        .filter_map(|entry| {
            let label = entry.label.to_lowercase();
            let all = format!("{label} {} {}", entry.words, entry.section.label().to_lowercase());
            words.iter().all(|w| all.contains(w)).then(|| match () {
                _ if label.starts_with(&words[0]) => (0, entry),
                _ if words.iter().all(|w| label.contains(w)) => (1, entry),
                _ => (2, entry),
            })
        })
        .collect();
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().map(|(_, entry)| entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_name_first_then_by_other_words() {
        assert_eq!(find("text size")[0].label, "Text size");
        assert_eq!(find("PASS")[0].label, "Passcode");
        assert!(find("dark").iter().any(|e| e.label == "Light or dark"));
        assert!(find("blue ticks").iter().any(|e| e.label == "Send read receipts"));
        assert_eq!(find("react")[0].label, "Reactions");
    }

    #[test]
    fn nothing_matches_nothing() {
        assert!(find("  ").is_empty());
        assert!(find("xylophone").is_empty());
    }

    #[test]
    fn every_section_can_be_found_by_its_name() {
        for s in Section::ALL {
            assert!(find(s.label()).iter().any(|e| e.section == s), "{s:?}");
        }
    }
}
