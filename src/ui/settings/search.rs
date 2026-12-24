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
    e(Account, 0, "Photo", "picture avatar profile change remove"),
    e(Account, 0, "Name", "profile"),
    e(Account, 0, "About", "status bio text"),
    e(Account, 0, "Phone number", "linked device copy"),
    e(Account, 1, "Start with Windows", "startup boot autostart login"),
    e(Account, 1, "Keep running when closed", "tray close background"),
    e(Account, 1, "Start hidden", "tray minimised"),
    e(Account, 1, "Keep on top", "always window pin"),
    e(Account, 2, "Add another account", "profile second number work"),
    e(Account, 3, "Log out", "unlink sign out remove device"),
    e(Appearance, 0, "Light or dark", "theme mode night system"),
    e(Appearance, 1, "Start from a style", "whatsapp iphone imessage telegram signal messenger discord slack tern theme"),
    e(Appearance, 1, "Surprise me", "random shuffle mix"),
    e(Appearance, 2, "Palette", "colour colours color colors theme"),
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
    e(Appearance, 5, "Emoji", "twemoji noto openmoji windows apple meta samsung font set"),
    e(Appearance, 5, "Your own emoji", "font folder pictures custom apple meta samsung"),
    e(Appearance, 6, "Wallpaper", "background picture doodle"),
    e(Appearance, 6, "Wallpaper strength", "background contrast"),
    e(Appearance, 7, "Interface size", "zoom scale larger smaller everything"),
    e(Appearance, 7, "Composer", "message box input"),
    e(Appearance, 7, "Surface", "glass frosted liquid solid blur transparent message box material menus dialogs"),
    e(Appearance, 7, "Clarity", "glass liquid transparent see through blur readable"),
    e(Appearance, 7, "Chat list", "rows inset cards edge"),
    e(Appearance, 7, "Chat list spacing", "density compact cozy roomy rows"),
    e(Appearance, 7, "Navigation", "rail labels bottom bar"),
    e(Appearance, 7, "Window buttons", "controls mac windows close minimise"),
    e(Appearance, 8, "Easing", "animation curve apple spring bouncy linear movement"),
    e(Appearance, 8, "Your curve", "easing custom bezier handles animation"),
    e(Appearance, 8, "Speed", "animation motion slow fast quick instant"),
    e(Appearance, 8, "Messages glide up when a new one arrives", "animation scroll smooth"),
    e(Appearance, 8, "Reduce motion", "animation accessibility still"),
    e(Appearance, 9, "Effects", "motion animation fade slide rise spring unfold none"),
    e(Appearance, 9, "Incoming messages", "motion animation effect"),
    e(Appearance, 9, "Outgoing messages", "motion animation effect sent"),
    e(Appearance, 9, "Opening a chat", "motion animation effect switch"),
    e(Appearance, 9, "Chat list", "motion animation effect rows"),
    e(Appearance, 9, "Menus and popovers", "motion animation effect dialog"),
    e(Appearance, 9, "Side panels", "motion animation effect info"),
    e(Appearance, 9, "Photo viewer", "motion animation effect picture"),
    e(Appearance, 9, "Reactions", "motion animation effect emoji"),
    e(Appearance, 9, "Indicators", "motion animation effect toast corner"),
    e(Appearance, 9, "Someone is typing", "dots bounce pulse wave text"),
    e(Appearance, 10, "Your looks", "save rename update export import file theme"),
    e(Appearance, 11, "App icon", "logo symbol taskbar tray window green blue sunset monochrome bubble"),
    e(Appearance, 11, "Your own icon", "app logo png picture file custom upload"),
    e(Chats, 0, "Enter sends", "return key new line"),
    e(Chats, 0, "Double-click a message", "react reply"),
    e(Chats, 0, "Undo send", "take back delay seconds"),
    e(Chats, 0, "24-hour clock", "time am pm"),
    e(Chats, 0, "Link previews", "url website card"),
    e(Chats, 0, "Photos in HD", "quality size large pixels pictures send usual"),
    e(Chats, 1, "Quick reactions", "emoji heart thumbs"),
    e(Chats, 2, "Automatic download", "media save"),
    e(Chats, 2, "Photos and stickers", "automatic download pictures"),
    e(Chats, 2, "Voice messages and audio", "automatic download music"),
    e(Chats, 2, "Videos and GIFs", "automatic download"),
    e(Chats, 2, "Documents", "automatic download files pdf"),
    e(Chats, 2, "Size limit", "automatic download large files megabytes"),
    e(Chats, 3, "Snippets", "shortcut text template quick reply blank name time date clipboard cursor"),
    e(Chats, 4, "GIPHY key", "gif gifs api search privacy"),
    e(Notifications, 0, "Show notifications", "alerts banner sound"),
    e(Notifications, 0, "Groups", "alerts"),
    e(Notifications, 0, "Only once for a busy chat", "less noise quiet group many ten minutes spam"),
    e(Notifications, 0, "Reactions", "alerts emoji"),
    e(Notifications, 0, "Sound", "tone ping noise message silent"),
    e(Notifications, 0, "Show message text", "preview content"),
    e(Notifications, 0, "See what one looks like", "send a test try notification"),
    e(Notifications, 1, "Focus hours", "quiet do not disturb night sleep from to"),
    e(Notifications, 2, "Keywords", "words always notify"),
    e(Calls, 0, "Ringtone", "sound ring incoming tone melody listen play try change marimba glass bells electric piano little tern bird telephone pulse"),
    e(Calls, 0, "Your own ringtone", "sound file song music mp3 m4a ogg wav flac custom choose"),
    e(Calls, 0, "Volume", "ringtone loud quiet sound"),
    e(Calls, 1, "Microphone", "device audio input"),
    e(Calls, 1, "Loudspeaker", "device audio output headset"),
    e(Calls, 1, "Camera", "device video webcam"),
    e(Calls, 1, "Something missing?", "device look again headset webcam"),
    e(Privacy, 0, "Ghost mode", "invisible hidden stealth read receipts typing online"),
    e(Privacy, 0, "Send read receipts", "blue ticks ghost seen"),
    e(Privacy, 0, "Show when I type", "typing ghost recording"),
    e(Privacy, 0, "Appear online", "ghost presence"),
    e(Privacy, 1, "Keep deleted messages", "revoked removed"),
    e(Privacy, 1, "Discreet mode", "hide names blur"),
    e(Privacy, 1, "Hide from screenshots", "screen sharing capture record"),
    e(Privacy, 2, "Passcode", "lock password pin"),
    e(Privacy, 2, "Lock automatically", "passcode minutes idle"),
    e(Privacy, 3, "Last seen", "who can see online account"),
    e(Privacy, 3, "Online", "who can see last seen account"),
    e(Privacy, 3, "Profile photo", "who can see picture account"),
    e(Privacy, 3, "About", "who can read bio account"),
    e(Privacy, 3, "Read receipts", "blue ticks account phone"),
    e(Privacy, 3, "Groups", "who can add me account"),
    e(Privacy, 4, "Blocked contacts", "unblock"),
    e(Storage, 0, "Space used", "disk size files"),
    e(Storage, 0, "Where it is kept", "folder location path open"),
    e(Storage, 1, "Remove downloaded files after", "automatic clean tidy delete old media free up space days"),
    e(Storage, 2, "By chat", "clear media delete files free up space"),
    e(Storage, 2, "Everything", "clear all files free up space"),
    e(Shortcuts, 0, "Your own keys", "change customise rebind reset shortcuts hotkeys"),
    e(Shortcuts, 1, "Keyboard shortcuts", "keys hotkeys"),
    e(Shortcuts, 11, "Show or hide Tern", "global hotkey everywhere anywhere every program bring to front"),
    e(About, 0, "Version", "tern unofficial"),
    e(About, 0, "Look for updates", "new version upgrade automatic download github"),
    e(About, 0, "Check now", "updates new version upgrade latest"),
    e(About, 1, concat!("Made by ", env!("CARGO_PKG_AUTHORS")), "author maker developer contributor"),
    e(About, 1, "Source code", "github repository"),
    e(About, 1, "Report a problem", "bug issue feedback github suggest"),
    e(About, 1, "Log file", "error crash debug problem"),
    e(About, 1, "What is new", "changelog versions releases update"),
    e(About, 2, "Open source", "licences licenses legal credits"),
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

    /// The names of the rows a page draws, as they are written in its source: the first text after `call`,
    /// or the second where the first is only an id.
    fn rows(source: &str) -> Vec<&str> {
        let source = source.split("#[cfg(test)]").next().unwrap_or_default();
        let calls = [("setting(", 0), ("line(", 0), ("part_row(", 0), ("plain_row(", 0), ("toggle(", 1)];
        let mut out = vec![];
        for (call, skip) in calls {
            for (at, _) in source.match_indices(call) {
                // Part of a longer name, such as `hairline(`; `policy_toggle(` takes the same as `toggle(`.
                let before = source[..at].chars().next_back();
                if before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !source[..at].ends_with("policy_") {
                    continue;
                }
                let rest = source[at + call.len()..].trim_start();
                // A name that is worked out is not here to be read.
                if rest.starts_with('"') {
                    out.extend(rest.split('"').nth(1 + 2 * skip));
                }
            }
        }
        out
    }

    #[test]
    fn every_row_of_every_page_can_be_found() {
        let pages: [(&[Section], &str); 9] = [
            (&[Account, Chats, Notifications, About], include_str!("general.rs")),
            (&[Appearance], include_str!("studio.rs")),
            (&[Appearance], include_str!("motion.rs")),
            (&[Appearance], include_str!("emoji.rs")),
            (&[Appearance], include_str!("icon.rs")),
            (&[Calls], include_str!("calls.rs")),
            (&[Privacy], include_str!("privacy.rs")),
            (&[Storage], include_str!("storage.rs")),
            (&[About], include_str!("../update.rs")),
        ];
        let mut seen = 0;
        for (sections, source) in pages {
            for name in rows(source) {
                // The two ends of the focus hours are found with them.
                if ["From", "To"].contains(&name) {
                    continue;
                }
                seen += 1;
                assert!(find(name).iter().any(|e| sections.contains(&e.section) && e.label == name), "{name} cannot be found");
            }
        }
        assert!(seen > 45, "only {seen} rows were read");
        for name in ["Ghost mode", "Microphone", "Loudspeaker", "Camera", "Last seen", "Profile photo", "Quick reactions", "Snippets", "Keywords"] {
            assert!(find(name).iter().any(|e| e.label == name), "{name} cannot be found");
        }
    }

    #[test]
    fn what_people_type_leads_somewhere() {
        for (typed, wanted) in [
            ("ghost", "Ghost mode"), ("quiet", "Focus hours"), ("ringtone", "Ringtone"), ("webcam", "Camera"), ("twemoji", "Emoji"),
            ("bezier", "Your curve"), ("mp3", "Your own ringtone"), ("zoom", "Interface size"), ("dark", "Light or dark"), ("logo", "App icon"),
            ("colours", "Palette"), ("licence", "Open source"), ("upgrade", "Look for updates"), ("gifs", "GIPHY key"), ("photo quality", "Photos in HD"),
        ] {
            assert!(find(typed).iter().any(|e| e.label == wanted), "{typed} does not find {wanted}");
        }
        assert_eq!(find("ghost")[0].label, "Ghost mode");
    }
}
