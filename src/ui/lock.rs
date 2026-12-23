//! The passcode screen.

use std::time::Duration;

use gpui::{
    AnimationExt, AppContext, Context, Entity, Focusable, FontWeight, IntoElement, ObjectFit, ParentElement, Render, Styled, StyledImage,
    Subscription, Window, div, img, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use super::nav;
use super::onboarding::window_frame;
use crate::hub::ActiveHub;
use crate::model::now;
use crate::settings::{ActiveSettings, check_code};
use crate::theme::ActiveLook;
use crate::ui::kit::*;

/// Wrong codes in a row, and when the next may be tried. Kept in the archive, so starting Tern
/// again does not start the count again.
const TRIES: &str = "lock_tries";
const FREE_TRIES: u32 = 5;

/// How long to wait after the `n`th wrong code: nothing at first, then doubling up to five minutes.
fn wait_after(n: u32) -> i64 {
    if n < FREE_TRIES { 0 } else { (5i64 << (n - FREE_TRIES).min(6)).min(300) }
}

fn parse_tries(text: &str) -> (u32, i64) {
    let (n, until) = text.split_once(' ').unwrap_or_default();
    (n.parse().unwrap_or(0), until.parse().unwrap_or(0))
}

pub struct Lock {
    code: Entity<InputState>,
    wrong: u32,
    until: i64,
    /// The last attempt failed, and nothing was typed since.
    refused: bool,
    checking: bool,
    _sub: Subscription,
}

impl Lock {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Passcode"));
        let sub = cx.subscribe_in(&code, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.check(window, cx),
            InputEvent::Change => {
                if !this.code.read(cx).value().is_empty() {
                    this.refused = false;
                }
                cx.notify()
            }
            _ => {}
        });
        let field = code.clone();
        window.defer(cx, move |window, cx| field.read(cx).focus_handle(cx).focus(window, cx));
        let (wrong, until) = parse_tries(&cx.hub().read(cx).store.get(TRIES).unwrap_or_default());
        // A clock set back must not lock anyone out for longer than the longest wait.
        let until = until.min(now() + 300);
        let mut this = Self { code, wrong, until, refused: false, checking: false, _sub: sub };
        this.count_down(cx);
        this
    }

    /// Draws again every second while the next try has to wait.
    fn count_down(&mut self, cx: &mut Context<Self>) {
        if self.until <= now() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let waiting = this.update(cx, |this, cx| {
                    cx.notify();
                    this.until > now()
                });
                if !waiting.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.code.read(cx).value().to_string();
        if typed.is_empty() || self.checking || self.until > now() {
            return;
        }
        let Some(stored) = cx.settings().lock_code.clone() else {
            return nav::shell(window, cx, |s, window, cx| s.unlock(window, cx));
        };
        self.checking = true;
        cx.notify();
        let verify = cx.background_spawn(async move { check_code(&typed, &stored) });
        cx.spawn_in(window, async move |this, cx| {
            let right = verify.await;
            this.update_in(cx, |this, window, cx| {
                this.checking = false;
                this.code.update(cx, |c, cx| c.set_value("", window, cx));
                if right {
                    (this.wrong, this.until) = (0, 0);
                    nav::shell(window, cx, |s, window, cx| s.unlock(window, cx));
                } else {
                    this.wrong += 1;
                    this.refused = true;
                    this.until = now() + wait_after(this.wrong);
                    this.count_down(cx);
                }
                if let Err(error) = cx.hub().read(cx).store.set(TRIES, &format!("{} {}", this.wrong, this.until)) {
                    log::warn!("passcode tries: {error}");
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }
}

impl Render for Lock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let wait = (self.until - now()).max(0);
        let bad = self.refused || wait > 0;
        let frame = div()
            .w(px(260.))
            .rounded(px(10.))
            .border_1()
            .border_color(if bad { t.danger } else { gpui::transparent_black() })
            .child(field(&self.code, Some("lock-key"), cx));
        let frame = if self.refused && !look.still {
            let shake = gpui::Animation::new(look.duration(380));
            frame
                .relative()
                .with_animation(("wrong", self.wrong as usize), shake, |el, p| el.left(px(9. * (1. - p) * (p * std::f32::consts::TAU * 3.).sin())))
                .into_any_element()
        } else {
            frame.into_any_element()
        };
        let line = match () {
            _ if wait > 0 => format!("Too many wrong codes. Try again in {}.", crate::model::clock(wait as u32)),
            _ if self.refused => "That is not the passcode.".to_owned(),
            _ => String::new(),
        };
        let empty = self.code.read(cx).value().is_empty();
        window_frame(window, cx).child(
            col()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .pb(px(BAR))
                .child(img("app/tern.png").size(px(72.)).object_fit(ObjectFit::Contain))
                .child(div().text_size(px(18.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).child("Tern is locked"))
                .child(frame)
                .child(
                    // As wide as the field above it.
                    col().w(px(260.)).child(
                        button("unlock", "Unlock")
                            .primary()
                            .busy(self.checking)
                            .disabled(empty || wait > 0)
                            .on_click(cx.listener(|this, _, window, cx| this.check(window, cx))),
                    ),
                )
                .child(hint(line, cx).h(px(18.)).when(bad, |el| el.text_color(t.danger))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_stop_growing() {
        assert_eq!((wait_after(4), wait_after(5), wait_after(6), wait_after(7)), (0, 5, 10, 20));
        assert_eq!(wait_after(11), 300);
        assert_eq!(wait_after(u32::MAX), 300);
    }

    #[test]
    fn tries_are_read_back() {
        assert_eq!(parse_tries("6 1700000000"), (6, 1_700_000_000));
        assert_eq!(parse_tries("nonsense"), (0, 0));
        assert_eq!(parse_tries(""), (0, 0));
    }
}
