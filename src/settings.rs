//! Preferences, saved as JSON beside the archive.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, AppContext, Global};
use parking_lot::Mutex;
use serde::de::{DeserializeOwned, Deserializer};
use serde::{Deserialize, Serialize};

use crate::icon::AppIcon;
use crate::theme::{Appearance, choice};

choice!(DoubleClick { #[default] React = "React", Reply = "Reply", Nothing = "Nothing" });
choice!(
    /// What rings when somebody calls. `call/tones.rs` makes all of them but the last, which is a file.
    Ringtone { #[default] Marimba = "Marimba", Bells = "Glass bells", Piano = "Electric piano", Tern = "Little tern",
        Telephone = "Telephone", Pulse = "Pulse", Custom = "Your own" });
choice!(
    /// How old downloaded files get before they are removed.
    RemoveAfter { #[default] Never = "Never", Month = "30 days", Quarter = "90 days", HalfYear = "180 days" });
choice!(
    /// Where one notification is enough until somebody has looked.
    Once { #[default] Off = "Off", Groups = "Groups", All = "All chats" });

impl RemoveAfter {
    pub fn days(self) -> Option<i64> {
        match self {
            Self::Never => None,
            Self::Month => Some(30),
            Self::Quarter => Some(90),
            Self::HalfYear => Some(180),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    /// Looks saved by name in the studio.
    pub looks: Vec<(String, Appearance)>,
    #[serde(deserialize_with = "known")]
    pub icon: AppIcon,

    pub enter_sends: bool,
    /// Shortcuts with other keys than they come with, by their names in `ui::keys`; "" is none at all.
    pub keys: BTreeMap<String, String>,
    /// Seconds a sent message can still be taken back; 0 turns it off.
    pub undo_send: u32,
    pub double_click: DoubleClick,
    pub quick_reactions: Vec<String>,
    pub recent_emoji: Vec<String>,
    /// 0 is the default yellow, 1 to 5 the Fitzpatrick tones.
    pub skin_tone: u8,
    pub link_previews: bool,
    pub clock_24h: bool,
    /// Large photos keep up to 4096 pixels instead of the 1600 that are usual: the last choice made in a tray.
    pub hd_photos: bool,
    /// The key a person made for themselves at GIPHY. Without one nothing is asked there.
    #[serde(deserialize_with = "known")]
    pub giphy_key: Option<String>,

    pub send_read: bool,
    pub send_typing: bool,
    pub appear_online: bool,
    pub keep_deleted: bool,
    pub discreet: bool,
    pub block_capture: bool,
    pub lock_code: Option<String>,
    pub lock_after: u32,

    pub notify: bool,
    pub notify_groups: bool,
    pub notify_reactions: bool,
    pub notify_sound: bool,
    pub notify_preview: bool,
    #[serde(deserialize_with = "known")]
    pub notify_once: Once,
    pub keywords: Vec<String>,
    pub focus_hours: bool,
    pub focus_from: u32,
    pub focus_to: u32,

    pub auto_images: bool,
    pub auto_voice: bool,
    pub auto_video: bool,
    pub auto_documents: bool,
    pub auto_limit_mb: u32,
    #[serde(deserialize_with = "known")]
    pub remove_files: RemoveAfter,

    /// Names of the devices calls use; `None` is whatever Windows uses.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub camera: Option<String>,
    pub ringtone: bool,
    #[serde(deserialize_with = "known")]
    pub ringtone_sound: Ringtone,
    /// What the file of one's own was called; the part of it that rings is kept beside this one.
    #[serde(deserialize_with = "known")]
    pub ringtone_file: Option<String>,
    /// From 0 to 1.
    #[serde(deserialize_with = "share")]
    pub ringtone_volume: f32,

    pub look_for_updates: bool,
    pub close_to_tray: bool,
    pub start_hidden: bool,
    pub on_top: bool,
    pub sidebar_width: f32,
    /// How large the whole interface is drawn; 1 is the size Windows asks for.
    pub zoom: f32,
    /// Place and size in the pixels of the monitor at zoom 1.
    pub window: Option<[f32; 4]>,
    pub maximized: bool,
    pub voice_speed: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            looks: vec![],
            icon: AppIcon::default(),
            enter_sends: true,
            keys: BTreeMap::new(),
            undo_send: 0,
            double_click: DoubleClick::React,
            quick_reactions: ["👍", "❤️", "😂", "😮", "😢", "🙏"].map(String::from).to_vec(),
            recent_emoji: vec![],
            skin_tone: 0,
            link_previews: true,
            clock_24h: true,
            hd_photos: true,
            giphy_key: None,
            send_read: true,
            send_typing: true,
            appear_online: true,
            keep_deleted: false,
            discreet: false,
            block_capture: false,
            lock_code: None,
            lock_after: 5,
            notify: true,
            notify_groups: true,
            notify_reactions: true,
            notify_sound: true,
            notify_preview: true,
            notify_once: Once::Off,
            keywords: vec![],
            focus_hours: false,
            focus_from: 22,
            focus_to: 7,
            auto_images: true,
            auto_voice: true,
            auto_video: false,
            auto_documents: false,
            auto_limit_mb: 16,
            remove_files: RemoveAfter::Never,
            microphone: None,
            speaker: None,
            camera: None,
            ringtone: true,
            ringtone_sound: Ringtone::Marimba,
            ringtone_file: None,
            ringtone_volume: 1.,
            look_for_updates: true,
            close_to_tray: true,
            start_hidden: false,
            on_top: false,
            sidebar_width: 320.,
            zoom: 1.,
            window: None,
            maximized: false,
            voice_speed: 1.,
        }
    }
}

/// A value this Tern does not know, such as a ringtone of a later one, counts as not set: without this it
/// would cost all the other settings too.
fn known<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(from: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(from)?).unwrap_or_default())
}
/// The same for a part of a whole, which is all of it when it is not set.
fn share<'de, D: Deserializer<'de>>(from: D) -> Result<f32, D::Error> {
    Ok(known::<D, Option<f32>>(from)?.map_or(1., |v| v.clamp(0., 1.)))
}

fn parse(bytes: &[u8]) -> serde_json::Result<Settings> {
    let mut all: serde_json::Value = serde_json::from_slice(bytes)?;
    // Until dialogs had an effect of their own, menus rose and pictures faded in for everybody who had
    // not chosen otherwise. Both come out of the place they are opened from now.
    if let Some(motion) = all.pointer_mut("/appearance/motion").and_then(|m| m.as_object_mut()).filter(|m| !m.contains_key("dialog")) {
        for (part, was) in [("popover", "Rise"), ("viewer", "Fade")] {
            if motion.get(part).is_some_and(|v| v == was) {
                motion.insert(part.into(), "Grow".into());
            }
        }
    }
    serde_json::from_value(all)
}

impl Settings {
    /// Reads the file; one that cannot be read is set aside rather than overwritten.
    pub fn load(path: &Path) -> Self {
        let mut read = std::fs::read(path);
        // A backup or a virus scanner may hold it for a moment.
        for _ in 0..10 {
            if !read.as_ref().is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            read = std::fs::read(path);
        }
        let error = match read {
            Ok(bytes) => match parse(&bytes) {
                Ok(settings) => return settings,
                Err(error) => error.to_string(),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => error.to_string(),
        };
        log::warn!("settings could not be read: {error}");
        let _ = std::fs::rename(path, path.with_extension("damaged.json"));
        Self::default()
    }

    /// Writes to a neighbour and renames, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        // Windows may put the new name on the disk before the content, and a power cut in between
        // leaves a file full of zeros.
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Whether `hour` is one of the focus hours, which usually cross midnight.
    pub fn is_quiet(&self, hour: u32) -> bool {
        self.focus_hours
            && if self.focus_from <= self.focus_to {
                (self.focus_from..self.focus_to).contains(&hour)
            } else {
                hour >= self.focus_from || hour < self.focus_to
            }
    }
}

pub struct SettingsGlobal {
    pub value: Settings,
    pub path: PathBuf,
}
impl Global for SettingsGlobal {}

pub trait ActiveSettings {
    fn settings(&self) -> &Settings;
}
impl ActiveSettings for App {
    fn settings(&self) -> &Settings {
        &self.global::<SettingsGlobal>().value
    }
}

/// Changes a preference and saves it. The appearance is resolved again when it changed.
pub fn change(cx: &mut App, edit: impl FnOnce(&mut Settings)) {
    let g = cx.global_mut::<SettingsGlobal>();
    let before = g.value.clone();
    edit(&mut g.value);
    if g.value == before {
        return;
    }
    *UNSAVED.lock() = Some((g.value.clone(), g.path.clone()));
    let restyle = g.value.appearance != before.appearance;
    // A slider changes something with every step: one write takes them all, soon enough.
    if !PLANNED.swap(true, Ordering::AcqRel) {
        let soon = cx.background_executor().timer(SAVE_AFTER);
        cx.background_spawn(async move {
            soon.await;
            PLANNED.store(false, Ordering::Release);
            save_now()
        })
        .detach();
    }
    if restyle {
        crate::ui::apply_look(cx);
    }
    cx.refresh_windows();
}

const SAVE_AFTER: std::time::Duration = std::time::Duration::from_millis(500);
/// A write is on its way and will take what is changed until then.
static PLANNED: AtomicBool = AtomicBool::new(false);

/// The newest settings, until they are on the disk.
static UNSAVED: Mutex<Option<(Settings, PathBuf)>> = Mutex::new(None);

/// Writes what [`change`] left to be written. Also called when Tern quits.
pub fn save_now() {
    static WRITING: Mutex<()> = Mutex::new(());
    let _turn = WRITING.lock();
    let Some((settings, path)) = UNSAVED.lock().take() else { return };
    if let Err(error) = settings.save(&path) {
        log::error!("settings could not be saved: {error}");
    }
}

// ---- passcodes ----------------------------------------------------------------------------

const ROUNDS: std::num::NonZeroU32 = std::num::NonZeroU32::new(210_000).unwrap();

/// `salt$hash`, both hex: PBKDF2-HMAC-SHA512.
pub fn hash_code(code: &str) -> String {
    let salt: [u8; 16] = rand::random();
    let mut out = [0u8; 32];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA512, ROUNDS, &salt, code.as_bytes(), &mut out);
    format!("{}${}", hex(&salt), hex(&out))
}

pub fn check_code(code: &str, stored: &str) -> bool {
    let Some((salt, hash)) = stored.split_once('$') else { return false };
    let (Some(salt), Some(hash)) = (unhex(salt), unhex(hash)) else { return false };
    ring::pbkdf2::verify(ring::pbkdf2::PBKDF2_HMAC_SHA512, ROUNDS, &salt, code.as_bytes(), &hash).is_ok()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|v| format!("{v:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (s.len().is_multiple_of(2) && s.is_ascii())
        .then(|| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_verify_and_reject() {
        let h = hash_code("2468");
        assert!(check_code("2468", &h));
        assert!(!check_code("2469", &h));
        assert!(!check_code("2468", "garbage"));
        assert_ne!(h, hash_code("2468"));
    }

    #[test]
    fn menus_of_older_files_grow_unless_something_else_was_chosen() {
        let motion = |json: &str| parse(format!(r#"{{"appearance":{{"motion":{json}}}}}"#).as_bytes()).unwrap().appearance.motion;
        use crate::theme::Effect::*;
        let m = motion(r#"{"popover":"Rise","viewer":"Fade"}"#);
        assert_eq!((m.popover, m.viewer, m.dialog), (Grow, Grow, Grow));
        assert_eq!(motion(r#"{"popover":"Spring"}"#).popover, Spring);
        assert_eq!(motion(r#"{"popover":"Rise","dialog":"Fade"}"#).popover, Rise);
    }

    #[test]
    fn an_unknown_ringtone_costs_no_other_setting() {
        let read = |json: &str| parse(json.as_bytes()).unwrap();
        let ring = |s: &Settings| (s.ringtone_sound, s.ringtone_file.clone(), s.ringtone_volume);
        assert_eq!(ring(&read("{}")), (Ringtone::Marimba, None, 1.));
        let s = read(r#"{"ringtone_sound":"Foghorn","ringtone_file":7,"ringtone_volume":"loud","undo_send":5}"#);
        assert_eq!((ring(&s), s.undo_send), ((Ringtone::Marimba, None, 1.), 5));
        assert_eq!(read(r#"{"ringtone_volume":-3}"#).ringtone_volume, 0.);
        assert_eq!(read(r#"{"ringtone_volume":1e60}"#).ringtone_volume, 1.);
        for sound in Ringtone::ALL {
            let s = Settings { ringtone_sound: *sound, ringtone_file: Some("Morning.mp3".into()), ringtone_volume: 0.35, ..Default::default() };
            assert_eq!(parse(&serde_json::to_vec(&s).unwrap()).unwrap(), s);
        }
    }

    #[test]
    fn an_odd_key_costs_no_other_setting() {
        let read = |json: &str| parse(json.as_bytes()).unwrap();
        assert_eq!((read("{}").giphy_key, read("{}").hd_photos), (None, true));
        for odd in ["7", "null", "[1]"] {
            let s = read(&format!(r#"{{"giphy_key":{odd},"undo_send":5}}"#));
            assert_eq!((s.giphy_key, s.undo_send), (None, 5), "{odd}");
        }
        let s = Settings { giphy_key: Some("abc".into()), hd_photos: false, ..Default::default() };
        assert_eq!(parse(&serde_json::to_vec(&s).unwrap()).unwrap(), s);
    }

    #[test]
    fn files_are_only_removed_after_a_time_that_can_be_chosen() {
        let read = |json: &str| parse(json.as_bytes()).unwrap();
        for odd in [r#""30""#, "30", "null", r#""Weekly""#, "[]"] {
            let s = read(&format!(r#"{{"remove_files":{odd},"notify_once":{odd},"undo_send":5}}"#));
            assert_eq!((s.remove_files, s.notify_once, s.undo_send), (RemoveAfter::Never, Once::Off, 5), "{odd}");
        }
        for &after in RemoveAfter::ALL {
            let s = Settings { remove_files: after, notify_once: Once::Groups, ..Default::default() };
            assert_eq!(parse(&serde_json::to_vec(&s).unwrap()).unwrap(), s);
            assert!(after.days().is_none_or(|days| days >= 30), "the last week has to stay");
        }
        assert_eq!(read("{}").remove_files.days(), None);
    }

    #[test]
    fn focus_hours_cross_midnight() {
        let s = Settings { focus_hours: true, focus_from: 22, focus_to: 7, ..Default::default() };
        assert!(s.is_quiet(23) && s.is_quiet(3) && !s.is_quiet(7) && !s.is_quiet(12));
        let s = Settings { focus_hours: true, focus_from: 9, focus_to: 17, ..Default::default() };
        assert!(s.is_quiet(9) && !s.is_quiet(17));
    }

    #[test]
    fn icons_this_version_does_not_know_are_the_usual_one() {
        let read = |text: &str| serde_json::from_str::<Settings>(text).unwrap();
        assert_eq!(read("{}").icon, AppIcon::Tern, "files from before there was a choice");
        for odd in [r#""Comet""#, "7", "null", r#"{"Own":"x.png"}"#] {
            let s = read(&format!(r#"{{"icon":{odd},"undo_send":5}}"#));
            assert_eq!((s.icon, s.undo_send), (AppIcon::Tern, 5), "{odd}");
        }
        for &icon in AppIcon::ALL {
            let s = Settings { icon, ..Default::default() };
            assert_eq!(read(&serde_json::to_string(&s).unwrap()), s);
        }
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("tern-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.json");
        std::fs::write(&p, "{nope").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        assert!(dir.join("settings.damaged.json").exists());
        Settings { undo_send: 5, ..Default::default() }.save(&p).unwrap();
        assert_eq!(Settings::load(&p).undo_send, 5);
        // Not even text, as after a bad sector.
        std::fs::write(&p, [0xff, 0xfe, 0x00, 0x9f]).unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        assert_eq!(std::fs::read(dir.join("settings.damaged.json")).unwrap(), [0xff, 0xfe, 0x00, 0x9f]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
