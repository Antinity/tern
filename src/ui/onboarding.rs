//! Linking an account: a code to scan, or a number to type.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, Entity, Focusable, FontWeight, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, Window, WindowControlArea, canvas, div, fill, img,
    point, prelude::FluentBuilder, px, size,
};
use gpui_component::input::{InputEvent, InputState};

use super::nav;
use super::shell::BAR;
use crate::hub::{ActiveHub, HubEvent};
use crate::model::Connection;
use crate::motion;
use crate::theme::{ActiveLook, Controls, Effect};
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
                            .child(img("app/tern.png").size(px(mark)).object_fit(ObjectFit::Contain)),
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
                    .child(div().text_center().line_height(px(19.)).text_color(faded).child(text))
                    .child(
                        button("again", if self.had_qr { "Get a new code" } else { "Try again" })
                            .primary()
                            .icon("arrow-clockwise")
                            .on_click(cx.listener(|this, _, _, cx| this.again(cx))),
                    )
                    .into_any_element()
            }
            None => col().items_center().gap(px(12.)).child(spinner(26., faded, cx)).child(div().text_color(faded).child("Getting a code")).into_any_element(),
        };
        div()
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
            return card
                .items_center()
                .child(div().w_full().text_color(t.text2).line_height(px(19.)).child("On your phone choose Link with phone number instead, then type this code:"))
                .child(row().id("pairing-code").role(Role::Label).aria_label(clean.iter().map(|c| format!("{c} ")).collect::<String>()).gap(px(4.)).children(cells))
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
            .child(field(&self.number, Some("phone"), cx).h(px(40.)).text_size(px(15.)))
            .child(match (&self.problem, &trouble) {
                (Some(p), _) => hint(p.clone(), cx).text_color(t.danger),
                (None, Some(p)) => hint(p.clone(), cx).text_color(t.danger),
                _ => hint("With the country code, as on your WhatsApp account.", cx),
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
        let stacked = view.width < px(720.);
        let side = ((f32::from(view.height) - BAR - 120.).min(264.)).max(180.);
        let step = |n: usize, text: AnyElement| {
            row()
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
        let left = col()
            .when(!stacked, |el| el.flex_1().min_w_0().max_w(px(400.)))
            .when(stacked, |el| el.w_full().max_w(px(400.)))
            .gap(px(14.))
            .child(div().mb(px(6.)).text_size(px(28.)).line_height(px(34.)).font_weight(FontWeight::BOLD).child("Link your phone"))
            .child(step(1, "Open WhatsApp on your phone".into_any_element()))
            .child(step(2, path.into_any_element()))
            .child(step(3, last.into_any_element()))
            .child(
                row().mt(px(4.)).ml(px(24.)).child(
                    button("way", if self.by_phone { "Scan a code instead" } else { "Link with a phone number instead" })
                        .quiet()
                        .on_click(cx.listener(|this, _, window, cx| this.switch_way(window, cx))),
                ),
            )
            .child(
                hint("Tern is an unofficial client, not made or endorsed by WhatsApp or Meta. Using one can put an account at risk.", cx)
                    .text_color(t.text3)
                    .mt(px(10.)),
            );
        let right = if self.by_phone { self.phone(code, trouble, side + 60., cx) } else { self.scan(side, trouble, cx) };
        window_frame(window, cx).child(
            div()
                .id("onboarding")
                .flex()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .items_center()
                .justify_center()
                .when(stacked, |el| el.flex_col())
                .gap(px(if stacked { 28. } else { 56. }))
                .px(px(40.))
                .pb(px(BAR))
                .child(left)
                .child(div().flex_none().child(right)),
        )
    }
}

/// A whole window with nothing of the app in it: a strip that drags it, and its buttons on the
/// side the look puts them. The shell draws none while linking or locked.
pub fn window_frame(window: &Window, cx: &App) -> Div {
    let look = cx.look();
    let t = &look.t;
    let mac = look.a.controls == Controls::Mac;
    let close = |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| nav::shell(window, cx, |s, window, cx| s.close_window(window, cx));
    let light = |id: &'static str, label: &'static str, color: u32, glyph: &'static str| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(12.))
            .rounded(px(6.))
            .bg(gpui::rgb(color))
            .border_1()
            .border_color(gpui::black().opacity(0.14))
            .role(Role::Button)
            .aria_label(label)
            .child(div().opacity(0.).group_hover("lights", |s| s.opacity(1.)).child(icon(glyph, 8., gpui::black().opacity(0.62))))
    };
    let press = t.press;
    let caption = |id: &'static str, label: &'static str, glyph: &'static str, area: WindowControlArea| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(46.))
            .h(px(34.))
            .occlude()
            .window_control_area(area)
            .role(Role::Button)
            .aria_label(label)
            .hover(move |s| if area == WindowControlArea::Close { s.bg(gpui::rgb(0xc42b1c)) } else { s.bg(press) })
            .child(icon(glyph, 13., t.text2))
    };
    let bar = row().h(px(BAR)).flex_none().window_control_area(WindowControlArea::Drag);
    let bar = if mac {
        bar.px(px(20.)).child(
            row()
                .group("lights")
                .gap(px(8.))
                .occlude()
                .child(light("close", "Close", 0xff5f57, "x-bold").on_click(close))
                .child(light("minimise", "Minimise", 0xfebc2e, "minus-bold").on_click(|_, window, _| window.minimize_window()))
                .child(light("zoom", "Zoom", 0x28c840, "arrows-out-simple-bold").on_click(|_, window, _| window.zoom_window())),
        )
    } else {
        let max = if window.is_maximized() { "copy-simple" } else { "square" };
        bar.items_start().justify_end().child(
            row()
                .child(caption("minimise", "Minimise", "minus", WindowControlArea::Min).on_click(|_, window, _| window.minimize_window()))
                .child(caption("maximise", "Maximise", max, WindowControlArea::Max).on_click(|_, window, _| window.zoom_window()))
                .child(caption("close", "Close", "x", WindowControlArea::Close).on_click(close)),
        )
    };
    col().size_full().bg(t.window).child(bar)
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
