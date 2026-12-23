//! Calls: the sound of somebody calling, and what Tern hears, speaks and sees with.

use std::path::Path;

use gpui::{
    AnyElement, App, AppContext, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    PathPromptOptions, Role, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px,
};

use super::{SettingsPane, chooser, flush, policy_toggle, slider_with_value, tell_backend};
use crate::call::{self, Devices, tones};
use crate::hub::ActiveHub;
use crate::settings::{ActiveSettings, Ringtone, Settings, change};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav::{self, Menu, Toast};
use crate::wa::Policy;

#[derive(Default)]
pub struct Calls {
    /// `None` until Windows has been asked.
    devices: Option<Devices>,
    /// The ringtone that is being tried out, and what waits for its end.
    trying: Option<(Ringtone, tones::Playing, Task<()>)>,
    /// The rows of the ringtones, for the arrow keys.
    rows: Vec<FocusHandle>,
    /// A file of one's own is being read.
    reading: bool,
    /// Why the last one cannot be used.
    refused: Option<SharedString>,
    /// What was made of the one in the settings is no longer there.
    gone: bool,
}
impl Calls {
    /// The page is left: nothing goes on playing, and what went wrong is old news.
    pub fn hush(&mut self) {
        (self.trying, self.refused) = (None, None);
    }
}

const WINDOWS: &str = "Windows default";

/// What the chosen device is called, and what to say when it is not there.
fn chosen(name: Option<&str>, there: Option<&[String]>) -> (String, &'static str) {
    match (name, there) {
        (None, _) => (WINDOWS.to_owned(), ""),
        (Some(name), Some(all)) if !all.iter().any(|d| d == name) => (name.to_owned(), "Not connected now, so calls use what Windows uses"),
        (Some(name), _) => (name.to_owned(), ""),
    }
}

/// One kind of device: which part of the settings it is, and where it is in what Windows found.
struct Kind {
    id: &'static str,
    label: &'static str,
    about: &'static str,
    glyph: &'static str,
    none: &'static str,
    now: fn(&mut Settings) -> &mut Option<String>,
    found: fn(&Devices) -> &Vec<String>,
}
static KINDS: [Kind; 3] = [
    Kind { id: "microphone", label: "Microphone", about: "What others hear you with", glyph: "microphone", none: "No microphone found", now: |s| &mut s.microphone, found: |d| &d.microphones },
    Kind { id: "speaker", label: "Loudspeaker", about: "Where their voice and the ringtone come from", glyph: "speaker-high", none: "No loudspeaker found", now: |s| &mut s.speaker, found: |d| &d.speakers },
    Kind { id: "camera", label: "Camera", about: "What others see in a video call", glyph: "video-camera", none: "No camera found", now: |s| &mut s.camera, found: |d| &d.cameras },
];

/// Changes what calls use, at once also for a ringtone that is playing. The backend has to know too, or an
/// older state that is still on its way there would win.
fn set(cx: &mut App, edit: impl FnOnce(&mut Settings)) {
    change(cx, edit);
    call::prefer(Policy::of(cx.settings()).calls);
    tell_backend(cx)
}

impl SettingsPane {
    /// The settings are no longer on screen.
    pub fn hush(&mut self) {
        self.calls.hush()
    }

    /// Asks Windows what is plugged in, away from the interface, and looks for the ringtone of one's own.
    pub(super) fn find_devices(&mut self, cx: &mut Context<Self>) {
        let own = call::own_ringtone(&cx.hub().read(cx).root);
        let look = cx.background_spawn(async move { (call::devices(), own.is_file()) });
        cx.spawn(async move |this, cx| {
            let (devices, kept) = look.await;
            this.update(cx, |this, cx| {
                (this.calls.devices, this.calls.gone) = (Some(devices), !kept);
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    /// Plays a phrase of a ringtone, or stops when it is that one that plays.
    fn try_ringtone(&mut self, tone: Ringtone, window: &mut Window, cx: &mut Context<Self>) {
        if self.calls.trying.take().is_none_or(|(before, ..)| before != tone) {
            // Two sounds at once help nobody.
            let hub = cx.hub();
            if hub.read(cx).is_voice_playing() {
                hub.update(cx, |h, cx| h.pause_voice(cx));
            }
            let playing = tones::try_out(tone, call::own_ringtone(&hub.read(cx).root));
            let end = playing.end();
            let wait = cx.spawn_in(window, async move |this, cx| {
                let heard = end.await;
                this.update_in(cx, |this, window, cx| {
                    this.calls.trying = None;
                    if !heard {
                        nav::toast(Toast::error("That could not be played. Check the loudspeaker below."), window, cx)
                    }
                    cx.notify()
                })
                .ok();
            });
            self.calls.trying = Some((tone, playing, wait));
        }
        cx.notify();
    }

    /// Asks for a file and makes a ringtone of it, which then is the chosen one.
    fn choose_ringtone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use this sound".into()) });
        let own = call::own_ringtone(&cx.hub().read(cx).root);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let start = this.update(cx, |this, cx| {
                this.calls.hush();
                this.calls.reading = true;
                cx.notify()
            });
            if start.is_err() {
                return;
            }
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            let made = cx.background_executor().spawn(async move { tones::adopt(&path, &own) }).await;
            this.update(cx, |this, cx| {
                this.calls.reading = false;
                match made {
                    Ok(()) => {
                        this.calls.gone = false;
                        set(cx, |s| (s.ringtone_sound, s.ringtone_file) = (Ringtone::Custom, name))
                    }
                    Err(error) => {
                        log::info!("a file could not become the ringtone: {error:#}");
                        this.calls.refused = Some(error.to_string().into())
                    }
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the sound of one's own. Where it was the ringtone, that is the usual one again.
    fn remove_ringtone(&mut self, cx: &mut Context<Self>) {
        self.calls.hush();
        if let Err(error) = std::fs::remove_file(call::own_ringtone(&cx.hub().read(cx).root)) {
            log::info!("the ringtone of one's own: {error}");
        }
        set(cx, |s| {
            s.ringtone_file = None;
            if s.ringtone_sound == Ringtone::Custom {
                s.ringtone_sound = Ringtone::default()
            }
        });
        cx.notify();
    }

    /// The ringtones to choose from. One's own is among them once there is one.
    fn ringtones(&mut self, s: &Settings, cx: &mut Context<Self>) -> AnyElement {
        let own = s.ringtone_file.as_ref().map(|file| Path::new(file).file_stem().map_or_else(|| file.clone(), |n| n.to_string_lossy().into_owned()));
        let name = |tone: Ringtone| if tone == Ringtone::Custom { own.clone().map(SharedString::from) } else { Some(tone.label().into()) };
        let all: Vec<_> = Ringtone::ALL.iter().filter_map(|&tone| Some((tone, name(tone)?))).collect();
        // One's own without a file is the usual one, as it is when somebody calls.
        let now = all.iter().map(|(tone, _)| *tone).find(|tone| *tone == s.ringtone_sound).unwrap_or_default();
        self.calls.rows.resize_with(all.len(), || cx.focus_handle().tab_index(0).tab_stop(true));
        let rows: Vec<_> = all.into_iter().enumerate().map(|(i, (tone, name))| self.ringtone_row(i, tone, name, tone == now, cx)).collect();
        col().id("ringtones").p(px(6.)).gap(px(BEAT - 40.)).role(Role::RadioGroup).aria_label("Ringtone").children(rows).into_any_element()
    }

    fn ringtone_row(&self, i: usize, tone: Ringtone, name: SharedString, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let playing = self.calls.trying.as_ref().is_some_and(|now| now.0 == tone);
        let (glyph, verb) = if playing { ("stop-fill", "Stop") } else { ("play-fill", "Play") };
        let play = icon_button(("try-ringtone", i), glyph, format!("{verb} {name}"))
            // It would say what the row says, over the next one.
            .silent()
            .on_click(cx.listener(move |this, _, window, cx| this.try_ringtone(tone, window, cx)));
        let own = tone == Ringtone::Custom;
        let line = row()
            .id(("ringtone", i))
            .h(px(40.))
            // Names start and buttons end where those of the other settings do.
            .px(px(7.))
            .gap(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .track_focus(&self.calls.rows[i])
            .focus_visible(move |s| s.border_color(t.accent))
            .when(on, |el| el.bg(t.selected))
            .when(!on, |el| el.hover(move |s| s.bg(t.hover)))
            .role(Role::RadioButton)
            .aria_selected(on)
            .aria_label(if own { format!("{name}, your own").into() } else { name.clone() })
            .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().when(on, |el| el.font_weight(FontWeight::MEDIUM)).child(words(name)))
            .when(own, |el| el.child(div().flex_none().text_size(px(12.)).text_color(t.text3).child("Your own")))
            .child(grow())
            .when(on, |el| el.child(icon("check-bold", 12., t.accent_ink)))
            .child(flush(play))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                let to = match e.keystroke.key.as_str() {
                    "up" => i.checked_sub(1),
                    "down" => Some(i + 1),
                    _ => None,
                };
                if let Some(row) = to.and_then(|to| this.calls.rows.get(to)) {
                    row.focus(window, cx);
                    cx.stop_propagation()
                }
            }))
            .on_click(move |_, _, cx| set(cx, |s| s.ringtone_sound = tone));
        in_sight(line).into_any_element()
    }

    pub(super) fn calls_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut s = cx.settings().clone();
        let danger = cx.look().t.danger;
        if !s.ringtone {
            // The button that would stop it is not there either.
            self.calls.hush();
        }
        let list = self.ringtones(&s, cx);
        let own = s.ringtone_file.is_some();
        let gone = (own && self.calls.gone).then(|| "The copy of that sound is gone from Tern's folder, and Marimba rings in its place".into());
        let why = self.calls.refused.clone().or(gone).map(|why| hint(why, cx).text_color(danger).px(px(14.)).pb(px(10.)));
        let about = if own { "Tern keeps a copy, so the file itself can be moved or deleted" } else { "The first 30 seconds of an MP3, M4A, OGG, WAV or FLAC file" };
        let choose = button("own-ringtone", "Choose a sound file…")
            .icon("file-audio")
            .busy(self.calls.reading)
            .on_click(cx.listener(|this, _, window, cx| this.choose_ringtone(window, cx)));
        let remove = button("no-own-ringtone", "Remove").on_click(cx.listener(|this, _, _, cx| this.remove_ringtone(cx)));
        let buttons = row().flex_none().gap(px(8.)).child(choose).when(own, |el| el.child(remove));
        let volume = slider("ringtone-volume", "Ringtone volume", s.ringtone_volume, 0.0..1., 0.05, |v, _, cx| set(cx, |s| s.ringtone_volume = v));
        let sound = section("Ringtone", cx)
            .row(policy_toggle("ringtone", "Ringtone", "Off shows who is calling without a sound", s.ringtone, |s, on| s.ringtone = on, cx))
            .when(s.ringtone, |c| {
                c.row(list)
                    .row(col().child(setting("Your own ringtone", about, buttons, cx)).children(why))
                    .row(setting("Volume", "", slider_with_value(volume, format!("{:.0} %", s.ringtone_volume * 100.), cx), cx))
            });
        let found = self.calls.devices.clone();
        let mut devices = section("Devices", cx).note("Windows default follows what you choose in Windows, also when you plug in a headset.");
        for kind in &KINDS {
            let now = (kind.now)(&mut s).clone();
            let all = found.as_ref().map(|d| (kind.found)(d).clone());
            let (value, gone) = chosen(now.as_deref(), all.as_deref());
            devices = devices.row(setting(
                kind.label,
                if gone.is_empty() { kind.about } else { gone },
                chooser(kind.id, kind.label, value, move || menu(kind, now.clone(), all.clone()), false, cx),
                cx,
            ));
        }
        let again = button("find", "Look again").icon("arrow-clockwise").on_click(cx.listener(|this, _, _, cx| this.find_devices(cx)));
        let devices = devices.row(setting("Something missing?", "Plug it in, then look again", again, cx));
        vec![sound.into_any_element(), devices.into_any_element()]
    }
}

fn menu(kind: &'static Kind, now: Option<String>, all: Option<Vec<String>>) -> Menu {
    let pick = |to: Option<String>| move |_: &mut Window, cx: &mut App| set(cx, |s| *(kind.now)(s) = to.clone());
    let menu = Menu::new().item("desktop", WINDOWS, pick(None)).checked(now.is_none()).line();
    match all {
        None => menu.item("", "Looking for devices", |_, _| {}).disabled(true),
        Some(all) if all.is_empty() => menu.item("", kind.none, |_, _| {}).disabled(true),
        Some(all) => all.into_iter().fold(menu, |m, name| {
            let on = now.as_deref() == Some(name.as_str());
            m.item(kind.glyph, name.clone(), pick(Some(name))).checked(on)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_is_gone_says_so_and_stays_chosen() {
        let there = ["Headset".to_owned()];
        assert_eq!(chosen(None, Some(&there)), (WINDOWS.to_owned(), ""));
        assert_eq!(chosen(Some("Headset"), Some(&there)), ("Headset".to_owned(), ""));
        assert_eq!(chosen(Some("Webcam"), None).1, "", "nothing is said before Windows has answered");
        let (name, gone) = chosen(Some("Webcam"), Some(&there));
        assert!(name == "Webcam" && !gone.is_empty());
    }
}
