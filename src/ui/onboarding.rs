//! Linking an account: a code to scan, or a number to type.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, Entity, Focusable, FontWeight, InteractiveElement, IntoElement, ParentElement, Render,
    Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, fill, point, prelude::FluentBuilder, px, size,
};
use gpui_component::input::{InputEvent, InputState};

use super::nav;
use super::shell::window_buttons;
use crate::hub::{ActiveHub, HubEvent};
use crate::model::Connection;
use crate::motion;
use crate::theme::{ActiveLook, Effect};
use crate::ui::kit::*;
use crate::wa::Command;

/// Dark and light squares of a code, row by row.
struct Matrix {
    side: usize,
    dark: Vec<bool>,
}

fn matrix(data: &str) -> Option<Matrix> {
    // Level M forgives 15 percent, several times what the mark in the middle covers.
    let code = qrcode::QrCode::with_error_correction_level(data, qrcode::EcLevel::M).ok()?;
    Some(Matrix { side: code.width(), dark: code.to_colors().iter().map(|c| *c == qrcode::Color::Dark).collect() })
}

/// Runs of dark squares as (row, first, length). One quad per run leaves no seams and paints less.
fn runs(m: &Matrix) -> Vec<(usize, usize, usize)> {
    let mut out = vec![];
    for y in 0..m.side {
        let mut x = 0;
        while x < m.side {
            let n = m.dark[y * m.side + x..(y + 1) * m.side].iter().take_while(|d| **d).count();
            if n > 0 {
                out.push((y, x, n));
            }
            x += n.max(1);
        }
    }
    out
}

pub struct Onboarding {
    by_phone: bool,
    number: Entity<InputState>,
    /// The code last shown, so it is only computed when it changes.
    qr: Option<(String, Rc<Matrix>)>,
    /// A code was there and is gone: WhatsApp stopped offering new ones.
    had_qr: bool,
    since: Instant,
    /// The number a pairing code was asked for.
    asked: Option<String>,
    problem: Option<SharedString>,
    _subs: Vec<Subscription>,
}

/// After this without a code something is wrong, and trying again helps more than waiting.
const PATIENCE: Duration = Duration::from_secs(25);

/// The digits of an international number, or what is wrong with it.
fn read_number(text: &str) -> Result<String, &'static str> {
    if text.chars().any(|c| c.is_alphabetic()) {
        return Err("A phone number has only digits.");
    }
    let plain = text.trim();
    let digits: String = plain.chars().filter(char::is_ascii_digit).collect();
    // 00 is how many countries dial a plus.
    let digits = if plain.starts_with("00") { digits[2..].to_owned() } else { digits };
    if digits.starts_with('0') {
        return Err("Start with the country code, like 31 or 1, without the 0.");
    }
    if !(8..=15).contains(&digits.len()) {
        return Err("Type the whole number with its country code.");
    }
    Ok(digits)
}

impl Onboarding {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let number = cx.new(|cx| InputState::new(window, cx).placeholder("+31 6 1234 5678"));
        let hub = cx.hub();
        let subs = vec![
            cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, _, cx| match event {
                HubEvent::Connection => this.refresh(cx),
                HubEvent::Error(text) if this.by_phone => {
                    this.asked = None;
                    this.problem = Some(text.clone().into());
                    cx.notify()
                }
                _ => {}
            }),
            cx.subscribe_in(&number, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.ask_code(cx),
                InputEvent::Change => {
                    this.problem = None;
                    cx.notify()
                }
                _ => {}
            }),
        ];
        let mut this =
            Self { by_phone: false, number, qr: None, had_qr: false, since: Instant::now(), asked: None, problem: None, _subs: subs };
        this.refresh(cx);
        this.be_patient(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let qr = match &cx.hub().read(cx).connection {
            Connection::Pairing { qr, .. } => qr.clone(),
            _ => None,
        };
        match qr {
            Some(data) if self.qr.as_ref().is_none_or(|(old, _)| *old != data) => {
                self.qr = matrix(&data).map(|m| (data, Rc::new(m)));
                self.had_qr = true;
            }
            Some(_) => {}
            None => self.qr = None,
        }
        cx.notify();
    }

    /// Draws once more when waiting has gone on for too long.
    fn be_patient(&mut self, cx: &mut Context<Self>) {
        self.since = Instant::now();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PATIENCE + Duration::from_millis(100)).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    fn again(&mut self, cx: &mut Context<Self>) {
        (self.had_qr, self.asked, self.problem) = (false, None, None);
        cx.hub().read(cx).send(Command::Reconnect);
        self.be_patient(cx);
        cx.notify();
    }

    fn ask_code(&mut self, cx: &mut Context<Self>) {
        match read_number(&self.number.read(cx).value()) {
            Ok(digits) => {
                cx.hub().read(cx).send(Command::PairWithPhone(digits.clone()));
                self.asked = Some(digits);
                self.problem = None;
            }
            Err(why) => self.problem = Some(why.into()),
        }
        cx.notify();
    }

    fn switch_way(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.by_phone = !self.by_phone;
        (self.asked, self.problem) = (None, None);
        if self.by_phone {
            self.number.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn scan(&self, side: f32, trouble: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        // The card is white in every look: phones read dark on light best.
        let (paper, ink) = (gpui::white(), gpui::rgb(0x111b21));
        let faded = gpui::Hsla::from(ink).opacity(0.62);
        let waited = self.since.elapsed() > PATIENCE;
        let stuck = trouble.is_some() || self.had_qr || waited;
        let inside = match &self.qr {
            Some((data, m)) => {
                let id = data.bytes().fold(7usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
                let mark = side * 0.15;
                motion::enter(
                    div().relative().size(px(side)).child(draw(m.clone(), ink.into())).child(
                        div()
                            .absolute()
                            .left(px((side - mark) / 2. - 3.))
                            .top(px((side - mark) / 2. - 3.))
                            .p(px(3.))
                            .rounded(px(9.))
                            .bg(paper)
                            .child(crate::icon::mark(mark)),
                    ),
                    ("qr", id),
                    Effect::Fade,
                    1.,
                    260,
                    &look,
                )
            }
            None if stuck => {
                let text = trouble.unwrap_or_else(|| {
                    if self.had_qr { "This code is no longer valid.".into() } else { "WhatsApp has not answered yet. Check your internet connection.".into() }
                });
                col()
                    .items_center()
                    .gap(px(14.))
                    .px(px(16.))
                    .child(icon(if self.had_qr { "qr-code" } else { "warning-circle" }, 32., faded))
                    .child(aloud(read("trouble", text.clone()), true).text_center().line_height(px(19.)).text_color(faded).child(text))
                    .child(
                        button("again", if self.had_qr { "Get a new code" } else { "Try again" })
                            .primary()
                            .icon("arrow-clockwise")
                            .on_click(cx.listener(|this, _, _, cx| this.again(cx))),
                    )
                    .into_any_element()
            }
            None => col().items_center().gap(px(12.)).child(spinner(26., faded, cx)).child(aloud(read("waiting", "Getting a code"), false).text_color(faded).child("Getting a code")).into_any_element(),
        };
        div()
            .id("qr-card")
            .when(self.qr.is_some(), |el| {
                el.role(Role::Image).aria_label("QR code that links this computer. Without a camera, choose Link with a phone number instead.")
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(side + 40.))
            .rounded(px(16.))
            .bg(paper)
            .border_1()
            .border_color(look.t.line)
            .shadow_md()
            .child(inside)
            .into_any_element()
    }

    fn phone(&self, code: Option<String>, trouble: Option<String>, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let card = col().w(px(width)).p(px(24.)).gap(px(14.)).rounded(px(16.)).bg(t.popover).border_1().border_color(t.line).shadow_md();
        if let Some(code) = code.filter(|_| self.asked.is_some()) {
            let clean: Vec<char> = code.chars().filter(|c| c.is_alphanumeric()).collect();
            let cell = (((width - 48. - 14.) / 8.) - 4.).clamp(22., 34.);
            let cells = clean.iter().enumerate().map(|(i, c)| {
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(cell))
                    .h(px(cell * 1.3))
                    .when(i == 4, |el| el.ml(px(12.)))
                    .rounded(px(8.))
                    .bg(t.field)
                    .text_size(px(cell * 0.62))
                    .line_height(px(cell * 0.8))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(c.to_string())
            });
            let cells: Vec<_> = cells.collect();
            let what = "On your phone choose Link with phone number instead, then type this code:";
            return card
                .items_center()
                .child(div().w_full().text_color(t.text2).line_height(px(19.)).child(what))
                // Letter by letter, and as soon as it is there.
                .child(aloud(read("pairing-code", format!("{what} {}", clean.iter().map(|c| format!("{c} ")).collect::<String>())), false).flex().gap(px(4.)).children(cells))
                .child(
                    row()
                        .gap(px(8.))
                        .child(button("copy-code", "Copy code").icon("copy").on_click(move |_, window, cx| nav::copy(code.clone(), "Code", window, cx)))
                        .child(button("other-number", "Another number").quiet().on_click(cx.listener(|this, _, _, cx| {
                            this.asked = None;
                            cx.notify()
                        }))),
                )
                .into_any_element();
        }
        let busy = self.asked.is_some() && trouble.is_none();
        card.child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(14.)).child("Your phone number"))
            .child(named_field(&self.number, "Your phone number, with the country code", Some("phone"), cx).h(px(40.)).text_size(px(15.)))
            .child(match self.problem.clone().or(trouble.clone().map(Into::into)) {
                Some(p) => aloud(hint(p.clone(), cx).id("problem").role(Role::Alert).aria_label(p), true).text_color(t.danger).into_any_element(),
                None => hint("With the country code, as on your WhatsApp account.", cx).into_any_element(),
            })
            .child(
                row()
                    .gap(px(8.))
                    .child(button("ask-code", if busy { "Asking WhatsApp" } else { "Get code" }).primary().busy(busy).on_click(cx.listener(|this, _, _, cx| this.ask_code(cx))))
                    .when(trouble.is_some(), |el| el.child(button("retry", "Try again").on_click(cx.listener(|this, _, _, cx| this.again(cx))))),
            )
            .into_any_element()
    }
}

/// The code in whole device pixels, so every square is sharp at any display scale.
fn draw(m: Rc<Matrix>, ink: gpui::Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b: Bounds<gpui::Pixels>, _, window, _| {
            let scale = window.scale_factor();
            let cell = (f32::from(b.size.width) * scale / m.side as f32).floor().max(1.) / scale;
            let snap = |v: f32| (v * scale).round() / scale;
            let (x0, y0) = (
                snap(f32::from(b.origin.x) + (f32::from(b.size.width) - cell * m.side as f32) / 2.),
                snap(f32::from(b.origin.y) + (f32::from(b.size.height) - cell * m.side as f32) / 2.),
            );
            for (y, x, n) in runs(&m) {
                let at = point(px(x0 + x as f32 * cell), px(y0 + y as f32 * cell));
                window.paint_quad(fill(Bounds::new(at, size(px(n as f32 * cell), px(cell))), ink));
            }
        },
    )
    .size_full()
}

impl Render for Onboarding {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let (code, trouble) = match &cx.hub().read(cx).connection {
            Connection::Pairing { code, .. } => (code.clone(), None),
            Connection::Offline(why) if why.is_empty() => (None, Some("No connection to WhatsApp.".to_owned())),
            Connection::Offline(why) => (None, Some(format!("No connection to WhatsApp: {why}"))),
            Connection::LoggedOut(why) if why.is_empty() => (None, Some("This computer was unlinked.".to_owned())),
            Connection::LoggedOut(why) => (None, Some(why.clone())),
            _ => (None, None),
        };
        let view = window.viewport_size();
        let stacked = view.width < px(640.);
        // Beside the steps the code leaves them enough room for a line.
        let across = if stacked { 264. } else { f32::from(view.width) * 0.32 };
        let side = (f32::from(view.height) - BAR - 120.).min(across).clamp(180., 264.);
        let step = |n: usize, text: AnyElement, said: &'static str| {
            read(("step", n), format!("{n}. {said}"))
                .flex()
                .items_start()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(24.))
                        .rounded(px(12.))
                        .bg(t.accent.opacity(0.16))
                        .text_color(t.accent_ink)
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(n.to_string()),
                )
                .child(grow().pt(px(1.)).text_size(px(14.)).line_height(px(22.)).child(text))
        };
        let strong = |text: &'static str| div().font_weight(FontWeight::SEMIBOLD).child(text);
        let path = row().flex_wrap().gap_x(px(5.)).child("Go to").child(strong("Settings")).child(icon("caret-right", 12., t.text3)).child(strong("Linked devices")).child(icon("caret-right", 12., t.text3)).child(strong("Link a device"));
        let last = if self.by_phone { "Choose Link with phone number instead and type the code shown here" } else { "Point your phone at this code" };
        let first = "Open WhatsApp on your phone";
        let warning = "Tern is an unofficial client, not made or endorsed by WhatsApp or Meta. Using one can put an account at risk.";
        let left = col()
            .when(!stacked, |el| el.flex_1().min_w_0().max_w(px(400.)))
            .when(stacked, |el| el.w_full().max_w(px(400.)))
            .gap(px(14.))
            .child(div().id("title").role(Role::Heading).aria_label("Link your phone").mb(px(6.)).text_size(px(28.)).line_height(px(34.)).font_weight(FontWeight::BOLD).child("Link your phone"))
            .child(step(1, first.into_any_element(), first))
            .child(step(2, path.into_any_element(), "Go to Settings, Linked devices, Link a device"))
            .child(step(3, last.into_any_element(), last))
            .child(
                row().mt(px(4.)).ml(px(36. - 15.)).child(
                    button("way", if self.by_phone { "Scan a code instead" } else { "Link with a phone number instead" })
                        .quiet()
                        .on_click(cx.listener(|this, _, window, cx| this.switch_way(window, cx))),
                ),
            )
            .child(
                read("warning", warning).mt(px(10.)).ml(px(36.)).child(hint(warning, cx).text_color(t.text3)),
            );
        let right = if self.by_phone { self.phone(code, trouble, side + 60., cx) } else { self.scan(side, trouble, cx) };
        window_frame(window, cx).child(
            div()
                .id("onboarding")
                .flex()
                .flex_col()
                .items_center()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(if view.width < px(800.) { 24. } else { 40. }))
                .child(
                    // Centred by its margins: what is higher than the window starts at the top and scrolls.
                    div()
                        .flex()
                        .flex_none()
                        .max_w_full()
                        .my_auto()
                        .pb(px(BAR))
                        .items_center()
                        .when(stacked, |el| el.flex_col())
                        .gap(px(if stacked { 28. } else if view.width < px(800.) { 32. } else { 56. }))
                        .child(left)
                        .child(div().flex_none().child(right)),
                ),
        )
    }
}

/// A whole window with nothing of the app in it: a strip that drags it, and its buttons where they are
/// in the rest of the app, so that they stay put when it opens.
pub fn window_frame(window: &Window, cx: &App) -> Div {
    col().size_full().relative().bg(cx.look().t.window).child(bar()).child(window_buttons(false, window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_the_way_people_write_them() {
        assert_eq!(read_number("+31 6 1234-5678").as_deref(), Ok("31612345678"));
        assert_eq!(read_number("0031612345678").as_deref(), Ok("31612345678"));
        assert_eq!(read_number("(1) 555 123 4567").as_deref(), Ok("15551234567"));
        for bad in ["0612345678", "", "123", "+31 6 CALL ME", "00", "1234567890123456"] {
            assert!(read_number(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn runs_cover_exactly_the_dark_squares() {
        let m = matrix("2@abc,def,ghi").unwrap();
        let mut dark = vec![false; m.side * m.side];
        for (y, x, n) in runs(&m) {
            for i in x..x + n {
                assert!(!dark[y * m.side + i], "no square is painted twice");
                dark[y * m.side + i] = true;
            }
        }
        assert_eq!(dark, m.dark);
    }
}
