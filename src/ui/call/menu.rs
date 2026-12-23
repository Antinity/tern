//! The two short menus of a call. A call's window is only as large as its card, so a menu is a second card
//! beside it and the window grows to hold both.

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};

use super::view::CallView;
use crate::call::Devices;
use crate::hub::ActiveHub;
use crate::settings::{ActiveSettings, Settings, change};
use crate::theme::ActiveLook;
use crate::ui::kit::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    /// What to say to somebody instead of answering.
    Answers,
    Devices,
}

pub const ANSWERS: [&str; 3] = ["Can't talk now", "I'll call you back", "What's up?"];

const ROW: f32 = 32.;
const LABEL: f32 = 28.;
const PAD: f32 = 5.;
const TALLEST: f32 = 296.;

type Slot = fn(&mut Settings) -> &mut Option<String>;

/// The kinds of device there is something to choose about, with the names Windows has for them.
fn kinds(devices: &Devices, video: bool) -> Vec<(&'static str, &Vec<String>, Slot)> {
    let mut out: Vec<(_, _, Slot)> = vec![
        ("Microphone", &devices.microphones, |s| &mut s.microphone),
        ("Loudspeaker", &devices.speakers, |s| &mut s.speaker),
    ];
    if video {
        out.push(("Camera", &devices.cameras, |s| &mut s.camera));
    }
    out
}

/// How high the menu is, border included, so that the window can be made to fit before it is drawn.
pub fn height(which: Which, devices: Option<&Devices>, video: bool) -> f32 {
    let inside = match (which, devices) {
        (Which::Answers, _) => ROW * (ANSWERS.len() + 1) as f32,
        (Which::Devices, None) => ROW,
        (Which::Devices, Some(d)) => kinds(d, video).iter().map(|(_, names, _)| LABEL + ROW * (names.len() + 1) as f32).sum(),
    };
    (inside + 2. * (PAD + 1.)).min(TALLEST)
}

fn choice(id: impl Into<gpui::ElementId>, glyph: Option<&str>, label: SharedString, on: Option<bool>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let t = cx.look().t.clone();
    row()
        .id(id)
        .flex_none()
        .h(px(ROW))
        .px(px(9.))
        .gap(px(9.))
        .rounded(px(7.))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_color(t.accent))
        .hover(move |s| s.bg(t.hover))
        .active(move |s| s.bg(t.press))
        .role(if on.is_some() { Role::MenuItemRadio } else { Role::MenuItem })
        .aria_label(label.clone())
        .when_some(on, |el, on| el.aria_selected(on))
        .child(row().size(px(16.)).flex_none().justify_center().when_some(glyph, |el, g| {
            el.child(icon(g, if on.is_some() { 12. } else { 16. }, if on.is_some() { t.accent_ink } else { t.text2 }))
        }))
        .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
}

impl CallView {
    pub(super) fn menu(&self, which: Which, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let rows: Vec<AnyElement> = match which {
            Which::Answers => {
                let answer = |i: usize, text: Option<&'static str>, cx: &mut Context<Self>| {
                    let (glyph, label) = text.map_or(("pencil-simple", "Write a message"), |t| ("chat-circle", t));
                    choice(("answer", i), Some(glyph), label.into(), None, cx)
                        .on_click(cx.listener(move |this, _, window, cx| this.answer_with(text, window, cx)))
                        .into_any_element()
                };
                let mut rows: Vec<_> = ANSWERS.iter().enumerate().map(|(i, a)| answer(i, Some(a), cx)).collect();
                rows.push(answer(ANSWERS.len(), None, cx));
                rows
            }
            Which::Devices => self.device_rows(cx),
        };
        surface(&look)
            .id("menu")
            .occlude()
            .w(px(width))
            .h(px(height(which, self.devices.as_ref(), self.sees())))
            .p(px(PAD))
            .overflow_y_scroll()
            .role(Role::Menu)
            .aria_label(if which == Which::Answers { "Answer with a message" } else { "Microphone and loudspeaker" })
            .on_key_down(|e, window, cx| {
                match e.keystroke.key.as_str() {
                    "down" => window.focus_next(cx),
                    "up" => window.focus_prev(cx),
                    _ => return,
                }
                cx.stop_propagation()
            })
            .children(rows)
            .into_any_element()
    }

    fn device_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.look().t.clone();
        let Some(devices) = &self.devices else {
            let wait = row().h(px(ROW)).px(px(10.)).gap(px(9.)).text_color(t.text2);
            return vec![wait.child(spinner(16., t.text2, cx)).child("Looking for devices").into_any_element()];
        };
        let mut rows = vec![];
        let mut settings = cx.settings().clone();
        for (label, names, slot) in kinds(devices, self.sees()) {
            rows.push(row().flex_none().h(px(LABEL)).px(px(10.)).child(heading(label, cx)).into_any_element());
            let chosen = slot(&mut settings).clone().filter(|c| names.contains(c));
            for name in std::iter::once(None).chain(names.iter().cloned().map(Some)) {
                let on = name == chosen;
                let text: SharedString = name.clone().map_or("Same as Windows".into(), Into::into);
                let id = SharedString::from(format!("{label}/{text}"));
                rows.push(
                    choice(id, on.then_some("check-bold"), text, Some(on), cx)
                        .on_click(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                            let name = name.clone();
                            cx.defer(move |cx| {
                                change(cx, |s| *slot(s) = name);
                                cx.hub().read(cx).sync_policy(cx)
                            })
                        })
                        .into_any_element(),
                );
            }
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_is_as_high_as_its_rows() {
        let devices = Devices { microphones: vec!["Headset".into()], speakers: vec![], cameras: vec!["Webcam".into()] };
        assert_eq!(height(Which::Answers, None, false), 4. * ROW + 12.);
        assert_eq!(height(Which::Devices, None, false), ROW + 12.);
        assert_eq!(height(Which::Devices, Some(&devices), false), 2. * LABEL + 3. * ROW + 12.);
        assert_eq!(height(Which::Devices, Some(&devices), true), 3. * LABEL + 5. * ROW + 12.);
        let many = Devices { microphones: vec![String::new(); 30], ..devices };
        assert_eq!(height(Which::Devices, Some(&many), false), TALLEST);
    }
}
