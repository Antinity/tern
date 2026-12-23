//! Calls: the sound of somebody calling, and what Tern hears, speaks and sees with.

use std::time::Duration;

use gpui::{AnyElement, App, AppContext, Context, IntoElement, Task};

use super::{SettingsPane, chooser, toggle};
use crate::call::{self, Devices, Sound};
use crate::settings::{ActiveSettings, Settings, change};
use crate::ui::kit::*;
use crate::ui::nav::Menu;

#[derive(Default)]
pub struct Calls {
    /// `None` until Windows has been asked.
    devices: Option<Devices>,
    /// The ringtone, while it is tried out.
    ringing: Option<(Sound, Task<()>)>,
}
impl Calls {
    pub fn hush(&mut self) {
        self.ringing = None;
    }
}

/// Long enough to know the melody.
const TRY_OUT: Duration = Duration::from_secs(5);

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

impl SettingsPane {
    /// Asks Windows what is plugged in, away from the interface.
    pub(super) fn find_devices(&mut self, cx: &mut Context<Self>) {
        let look = cx.background_spawn(async { call::devices() });
        cx.spawn(async move |this, cx| {
            let found = look.await;
            this.update(cx, |this, cx| {
                this.calls.devices = Some(found);
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    fn try_ringtone(&mut self, cx: &mut Context<Self>) {
        if self.calls.ringing.take().is_none() {
            let stop = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TRY_OUT).await;
                this.update(cx, |this, cx| {
                    this.calls.hush();
                    cx.notify()
                })
                .ok();
            });
            self.calls.ringing = Some((call::ring(), stop));
        }
        cx.notify();
    }

    pub(super) fn calls_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut s = cx.settings().clone();
        let playing = self.calls.ringing.is_some();
        let sound = section("Ringing", cx)
            .row(toggle("ringtone", "Ringtone", "Off shows who is calling without a sound", s.ringtone, |s, on| s.ringtone = on, cx))
            .row(setting(
                "Listen to it",
                "Plays for a few seconds, whether the ringtone is on or off",
                button("try-ringtone", if playing { "Stop" } else { "Play" })
                    .icon(if playing { "stop-fill" } else { "play-fill" })
                    .on_click(cx.listener(|this, _, _, cx| this.try_ringtone(cx))),
                cx,
            ));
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
    let set = |to: Option<String>| move |_: &mut gpui::Window, cx: &mut App| change(cx, |s| *(kind.now)(s) = to.clone());
    let menu = Menu::new().item("desktop", WINDOWS, set(None)).checked(now.is_none()).line();
    match all {
        None => menu.item("", "Looking for devices", |_, _| {}).disabled(true),
        Some(all) if all.is_empty() => menu.item("", kind.none, |_, _| {}).disabled(true),
        Some(all) => all.into_iter().fold(menu, |m, name| {
            let on = now.as_deref() == Some(name.as_str());
            m.item(kind.glyph, name.clone(), set(Some(name))).checked(on)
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
