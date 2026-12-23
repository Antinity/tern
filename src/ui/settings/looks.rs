//! What the studio does with looks besides drawing them: where a part comes from, looks as files,
//! and chance.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::theme::*;

/// The parts someone chose for their eyes, hands and habits, not for style. Taking over a whole look
/// leaves them alone, also when it is one they saved themselves.
pub fn keep_personal(new: Appearance, from: &Appearance) -> Appearance {
    let from = from.clone();
    Appearance {
        mode: from.mode,
        text_size: from.text_size,
        controls: from.controls,
        material: from.material,
        clarity: from.clarity,
        emoji: from.emoji,
        emoji_file: from.emoji_file,
        motion: Motion {
            reduce: from.motion.reduce,
            easing: from.motion.easing,
            curve: from.motion.curve,
            speed: from.motion.speed,
            flow: from.motion.flow,
            ..new.motion
        },
        ..new
    }
}

/// The style whose every part is in use, if there is one.
pub fn active_style(a: &Appearance) -> Option<Style> {
    Style::ALL.iter().copied().find(|s| keep_personal(s.appearance(), a) == *a)
}

/// Which app the current choice of one part comes from. The style the colours belong to wins, so a
/// look taken from one app says that app everywhere.
pub fn origin<T: PartialEq>(a: &Appearance, part: impl Fn(&Appearance) -> T) -> Option<Style> {
    let now = part(a);
    let home = Style::ALL.iter().copied().find(|s| s.appearance().palette == a.palette);
    home.into_iter().chain(Style::ALL.iter().copied()).find(|s| part(&s.appearance()) == now)
}

// ---- files ------------------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct LookFile {
    /// Says what this file is, so any other JSON is refused rather than read as "all defaults".
    tern_look: u32,
    name: String,
    appearance: Appearance,
}

pub const NAME_LIMIT: usize = 40;

pub fn write_look(name: &str, a: &Appearance) -> anyhow::Result<String> {
    // Pictures and fonts stay on this computer; their paths would mean nothing elsewhere.
    let appearance = Appearance { wallpaper_image: None, emoji_file: None, ..a.clone() };
    Ok(serde_json::to_string_pretty(&LookFile { tern_look: 1, name: name.to_owned(), appearance })?)
}

/// Reads an exported look. The error is a sentence for the person who picked the file.
pub fn read_look(text: &str) -> Result<(String, Appearance), &'static str> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| "This file is not a Tern look. Nothing was changed.")?;
    match value.get("tern_look").and_then(|v| v.as_u64()) {
        None => return Err("This file is not a Tern look. Nothing was changed."),
        Some(1) => {}
        Some(_) => return Err("This look was made by a newer Tern. Nothing was changed."),
    }
    let file: LookFile = serde_json::from_value(value).map_err(|_| "Part of this look is damaged. Nothing was changed.")?;
    let name: String = file.name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(NAME_LIMIT).collect();
    let name = if name.is_empty() { "Imported look".to_owned() } else { name };
    Ok((name, within_limits(file.appearance)))
}

/// Numbers a file may have wrong are brought back to what the sliders allow.
fn within_limits(mut a: Appearance) -> Appearance {
    a.radius = a.radius.clamp(0., 22.);
    a.width = a.width.clamp(0.45, 0.95);
    a.text_size = a.text_size.clamp(11., 22.);
    a.wallpaper_strength = a.wallpaper_strength.clamp(0., 1.);
    a.motion.speed = a.motion.speed.clamp(0.25, 3.);
    for (i, v) in a.motion.curve.iter_mut().enumerate() {
        *v = if i.is_multiple_of(2) { v.clamp(0., 1.) } else { v.clamp(-0.5, 1.5) };
    }
    a.accent = a.accent.map(|c| c & 0xff_ffff);
    if a.wallpaper_image.as_deref().is_none_or(|p| !Path::new(p).is_file()) {
        a.wallpaper_image = None;
        if a.wallpaper == Wallpaper::Image {
            a.wallpaper = Wallpaper::Plain;
        }
    }
    if a.emoji_file.as_deref().is_none_or(|p| !Path::new(p).exists()) {
        a.emoji_file = None;
        if a.emoji == EmojiSet::Custom {
            a.emoji = EmojiSet::Twemoji;
        }
    }
    a
}

/// Where the look called `name` is. To people "Mine" and "mine" are one name.
pub fn find(name: &str, looks: &[(String, Appearance)]) -> Option<usize> {
    looks.iter().position(|(n, _)| n.to_lowercase() == name.to_lowercase())
}

/// `name`, or `name 2` and so on when it is taken.
pub fn free_name(name: &str, taken: &[(String, Appearance)]) -> String {
    let used = |n: &str| find(n, taken).is_some();
    if !used(name) {
        return name.to_owned();
    }
    (2..).map(|i| format!("{name} {i}")).find(|n| !used(n)).unwrap_or_else(|| name.to_owned())
}

/// "#0a7cff", "0A7CFF" or "#08f" as a colour.
pub fn parse_hex(text: &str) -> Option<u32> {
    let t = text.trim().trim_start_matches('#');
    if !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match t.len() {
        6 => u32::from_str_radix(t, 16).ok(),
        3 => u32::from_str_radix(&t.chars().flat_map(|c| [c, c]).collect::<String>(), 16).ok(),
        _ => None,
    }
}

// ---- chance -----------------------------------------------------------------------------------

/// A mix that could have been designed: the parts that depend on each other are drawn together.
pub fn surprise(seed: u64, from: &Appearance) -> Appearance {
    let mut state = seed ^ 0x9e37_79b9_7f4a_7c15;
    // SplitMix64: small, and good enough to choose furniture.
    let mut next = move |n: usize| {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    };
    fn one<T: Copy>(next: &mut impl FnMut(usize) -> usize, all: &[T]) -> T {
        all[next(all.len())]
    }
    let mut a = one(&mut next, Style::ALL).appearance();
    a.palette = one(&mut next, Palette::ALL);
    a.accent = (next(4) == 0).then(|| one(&mut next, ACCENTS).1);
    a.bubble = one(&mut next, BubbleShape::ALL);
    if a.bubble == BubbleShape::Flat {
        // Without bubbles only names and faces tell people apart.
        (a.own_side, a.avatars, a.reactions, a.width) = (Side::Left, AvatarIn::Always, ReactionPlace::Row, 0.9);
        (a.time, a.coloured_names) = (TimePlace::Inside, true);
    } else {
        a.own_side = Side::Right;
        a.avatars = one(&mut next, &[AvatarIn::Groups, AvatarIn::Always]);
        a.reactions = one(&mut next, &[ReactionPlace::Edge, ReactionPlace::Corner]);
        a.width = one(&mut next, &[0.6, 0.66, 0.72]);
        a.time = one(&mut next, TimePlace::ALL);
    }
    a.gradient = !matches!(a.bubble, BubbleShape::Flat | BubbleShape::Outline) && next(2) == 0;
    a.radius = one(&mut next, &[8., 10., 14., 18.]);
    a.avatar_shape = one(&mut next, &[AvatarShape::Circle, AvatarShape::Circle, AvatarShape::Squircle]);
    a.wallpaper = one(&mut next, &[Wallpaper::Doodle, Wallpaper::Dots, Wallpaper::Grid, Wallpaper::Gradient, Wallpaper::Plain]);
    a.wallpaper_strength = one(&mut next, &[0.3, 0.4, 0.5]);
    a.composer = one(&mut next, ComposerStyle::ALL);
    a.list = one(&mut next, ListStyle::ALL);
    a.ticks = one(&mut next, &[Ticks::Checks, Ticks::Circles, Ticks::Words]);
    a.motion.incoming = one(&mut next, &[Effect::Rise, Effect::Slide, Effect::Spring, Effect::Fade]);
    a.motion.outgoing = a.motion.incoming;
    a.motion.typing = one(&mut next, TypingStyle::ALL);
    a.nav = from.nav;
    keep_personal(a, from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_survive_the_trip_through_a_file() {
        for &s in Style::ALL {
            let (name, a) = read_look(&write_look("Mine", &s.appearance()).unwrap()).unwrap();
            assert_eq!((name.as_str(), a), ("Mine", s.appearance()));
        }
    }

    #[test]
    fn broken_looks_are_refused_with_a_sentence() {
        for bad in ["", "{", "[]", "{}", r#"{"appearance":{}}"#, r#"{"tern_look":2,"name":"x","appearance":{}}"#,
            r#"{"tern_look":1,"name":"x","appearance":{"bubble":"Blob"}}"#, r#"{"tern_look":1,"name":"x","appearance":{"radius":"big"}}"#]
        {
            assert!(read_look(bad).is_err_and(|e| e.ends_with("Nothing was changed.")), "{bad}");
        }
    }

    #[test]
    fn wild_numbers_are_brought_back() {
        let text = r#"{"tern_look":1,"name":"  a\n b ","appearance":{"radius":900,"text_size":-4,"width":7,
            "wallpaper":"Image","wallpaper_image":"C:/no/such.png","accent":4294967295,"emoji":"Custom",
            "emoji_file":"C:/no/such.ttf","motion":{"speed":0,"curve":[-1,9,0.5,-9]}}}"#;
        let (name, a) = read_look(text).unwrap();
        assert_eq!(name, "a b");
        assert_eq!((a.radius, a.text_size, a.width, a.motion.speed), (22., 11., 0.95, 0.25));
        assert_eq!((a.motion.curve, a.emoji, a.emoji_file), ([0., 1.5, 0.5, -0.5], EmojiSet::Twemoji, None));
        assert_eq!((a.wallpaper, a.wallpaper_image, a.accent), (Wallpaper::Plain, None, Some(0xffffff)));
    }

    #[test]
    fn a_new_style_keeps_what_is_personal() {
        let mine = Appearance {
            controls: Controls::Mac,
            emoji: EmojiSet::Custom,
            emoji_file: Some("C:/mine.ttf".into()),
            motion: Motion { easing: Easing::Custom, curve: [0.1, 0.2, 0.3, 0.4], speed: 1.75, flow: false, ..Motion::default() },
            ..Default::default()
        };
        for new in [keep_personal(Style::IMessage.appearance(), &mine), surprise(5, &mine)] {
            let (n, m) = (&new.motion, &mine.motion);
            assert_eq!((new.controls, new.emoji, &new.emoji_file), (mine.controls, mine.emoji, &mine.emoji_file));
            assert_eq!((n.easing, n.curve, n.speed, n.flow), (m.easing, m.curve, m.speed, m.flow));
        }
        let new = keep_personal(Style::IMessage.appearance(), &mine);
        assert_eq!((new.palette, new.motion.typing), (Palette::IMessage, TypingStyle::Pulse), "the style itself is taken over");
    }

    #[test]
    fn a_saved_look_is_in_use_whatever_the_eyes_need() {
        let saved = Style::Telegram.appearance();
        let mine = Appearance { text_size: 18., mode: Mode::Dark, controls: Controls::Mac, ..Default::default() };
        let used = keep_personal(saved.clone(), &mine);
        assert_eq!((used.text_size, used.mode, used.controls), (18., Mode::Dark, Controls::Mac));
        assert_eq!(keep_personal(saved.clone(), &used), used, "it counts as in use after it was applied");
        assert_ne!(keep_personal(saved, &Appearance { radius: 3., ..used.clone() }), Appearance { radius: 3., ..used });
    }

    #[test]
    fn surprises_stay_readable_and_coherent() {
        let from = Appearance { text_size: 17., mode: Mode::Dark, ..Default::default() };
        let mut palettes = std::collections::HashSet::new();
        for seed in 0..600 {
            let a = surprise(seed, &from);
            palettes.insert(a.palette);
            assert_eq!((a.text_size, a.mode), (17., Mode::Dark), "personal choices are kept");
            assert!(a.bubble != BubbleShape::Flat || (a.own_side == Side::Left && a.avatars == AvatarIn::Always));
            assert!(!a.gradient || a.bubble != BubbleShape::Outline);
            for mode in [Mode::Light, Mode::Dark] {
                let t = Look::resolve(&Appearance { mode, ..a.clone() }, false, false).t;
                assert!(contrast(t.text, t.sidebar) >= 7., "{seed} {mode:?} text");
                assert!(contrast(t.other_text, t.other) >= 7., "{seed} {mode:?} other");
                assert!(contrast(t.own_text, t.own) >= 2.9, "{seed} {mode:?} own");
                assert!(contrast(t.accent_ink, t.sidebar) >= 4.4, "{seed} {mode:?} accent");
            }
        }
        assert!(palettes.len() > 8, "chance reaches most palettes");
    }

    #[test]
    fn parts_know_where_they_come_from() {
        let mut a = Style::Telegram.appearance();
        assert_eq!(origin(&a, |a| a.time), Some(Style::Telegram), "a shared choice is credited to the style in use");
        a.bubble = BubbleShape::Curl;
        // Two styles have this tail, and the first of them is named.
        assert_eq!(origin(&a, |a| a.bubble), Some(Style::WhatsAppIos));
        a.radius = 3.;
        assert_eq!(origin(&a, |a| a.radius), None);
        assert_eq!(active_style(&a), None);
        let b = keep_personal(Style::Slack.appearance(), &Appearance { text_size: 18., ..Default::default() });
        assert_eq!(active_style(&b), Some(Style::Slack));
    }

    #[test]
    fn colours_and_names() {
        assert_eq!(parse_hex(" #0A7cff "), Some(0x0a7cff));
        assert_eq!(parse_hex("08f"), Some(0x0088ff));
        assert_eq!(parse_hex("#12345"), None);
        assert_eq!(parse_hex("+12345"), None);
        let taken = vec![("Mine".to_owned(), Appearance::default()), ("mine 2".to_owned(), Appearance::default())];
        assert_eq!(free_name("Mine", &taken), "Mine 3");
        assert_eq!(free_name("Other", &taken), "Other");
        assert_eq!((find("MINE", &taken), find("Mine 3", &taken)), (Some(0), None));
    }
}
