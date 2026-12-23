//! The size of the whole interface: Ctrl+Plus, Ctrl+Minus and Ctrl+0, as in a browser.

use std::time::Duration;

use gpui::{App, Window};

use super::nav::{self, Toast};
use crate::platform;
use crate::settings::{ActiveSettings, change};

const STEPS: [f32; 11] = [0.7, 0.8, 0.9, 1., 1.1, 1.2, 1.3, 1.45, 1.6, 1.8, 2.];

/// The step after `now` in the direction of `by`; 0 goes back to the actual size.
fn step(now: f32, by: i32) -> f32 {
    let next = match by {
        0 => Some(&1.),
        1.. => STEPS.iter().find(|s| **s > now + 0.01),
        _ => STEPS.iter().rev().find(|s| **s < now - 0.01),
    };
    next.copied().unwrap_or(now)
}

pub fn by(direction: i32, window: &mut Window, cx: &mut App) {
    let zoom = step(cx.settings().zoom, direction);
    set(zoom, window, cx);
    let glyph = match direction {
        0 => "magnifying-glass",
        1.. => "magnifying-glass-plus",
        _ => "magnifying-glass-minus",
    };
    // One indicator that changes, however often the key is pressed.
    let mut toast = Toast::new(format!("{:.0}%", zoom * 100.)).icon(glyph).slot("zoom").lasts(Duration::from_millis(1600));
    if zoom != 1. {
        toast = toast.action("Reset", |window, cx| by(0, window, cx));
    }
    nav::toast(toast, window, cx);
}

pub fn set(zoom: f32, window: &mut Window, cx: &mut App) {
    cx.defer(move |cx| change(cx, |s| s.zoom = zoom.clamp(STEPS[0], STEPS[STEPS.len() - 1])));
    apply(zoom, window, cx);
}

/// Draws the window at `zoom`, after the current update: the toolkit re-enters the app to do it.
fn apply(zoom: f32, window: &Window, cx: &App) {
    if let Some(handle) = platform::handle(window) {
        cx.spawn(async move |_| platform::announce_scale(handle, zoom)).detach();
    }
}

/// Windows announces a scale of its own when the window moves to another monitor; ours comes back then.
pub fn keep(window: &Window, cx: &App) {
    let zoom = cx.settings().zoom;
    let Some(handle) = platform::handle(window) else { return };
    if (window.scale_factor() - platform::system_scale(handle) * zoom).abs() > 0.02 {
        apply(zoom, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_go_both_ways_and_stop_at_the_ends() {
        assert_eq!(step(1., 1), 1.1);
        assert_eq!(step(1., -1), 0.9);
        assert_eq!(step(1.13, 1), 1.2, "a size set by hand joins the steps");
        assert_eq!(step(2., 1), 2.);
        assert_eq!(step(0.7, -1), 0.7);
        assert_eq!(step(1.6, 0), 1.);
    }
}
