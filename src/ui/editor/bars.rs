//! The bars around the photo: leaving and undoing at the top, the tools and what they can be set to at the bottom.

use gpui::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, WindowControlArea, canvas, div, fill, point, prelude::FluentBuilder, px, size,
};

use super::marks::Ratio;
use super::{Drag, Editor, INKS, Tool};
use crate::theme::Tokens;
use crate::ui::kit::*;
use crate::ui::shell;

/// As far as a photo can be straightened, to both sides.
const MOST: f32 = 45.;
/// How long the scale is on which that is done.
const RULER: f32 = 216.;
/// Below this width of the window the two halves of the settings for cutting are below each other.
const NARROW: f32 = 720.;

/// A square button with an icon, for a dark ground whatever the theme is. `on` when it is what is being used.
fn tool(id: impl Into<SharedString>, glyph: &str, label: &'static str, keys: &str, on: bool, live: bool, t: &Tokens) -> Stateful<Div> {
    let (hover, press, ring) = (t.hover, t.press, t.accent);
    div()
        .id(id.into())
        .size(px(36.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .border_1()
        .border_color(gpui::transparent_black())
        .occlude()
        .role(Role::Button)
        .aria_label(label)
        .tooltip(tip(label, Some(keys)))
        .when(on, |el| el.bg(t.accent.opacity(0.24)))
        .child(icon(glyph, 20., if on { t.accent_ink } else { t.text }))
        .when(!live, |el| el.opacity(0.35))
        .when(live, |el| {
            el.cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring))
                .when(!on, |el| el.hover(move |s| s.bg(hover)))
                .active(move |s| s.bg(press))
                // The keyboard stays with the photo: the letters of the tools and Enter go on working.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        })
}

/// A button with words, for a dark ground.
pub(super) fn action(id: &'static str, label: &'static str, main: bool, busy: bool, t: &Tokens, cx: &App) -> Stateful<Div> {
    let (ground, hover, press, ink) = if main { (t.fill, t.fill.opacity(0.9), t.fill.opacity(0.78), t.accent_text) } else { (t.field, t.press, t.selected, t.text) };
    let ring = t.text;
    row()
        .id(id)
        .flex_none()
        .h(px(32.))
        .px(px(14.))
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(ground)
        .occlude()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .whitespace_nowrap()
        .role(Role::Button)
        .aria_label(label)
        .when(busy, |el| el.child(spinner(14., ink, cx)))
        .child(label)
        .when(!busy, |el| {
            el.cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring))
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        })
}

fn line(t: &Tokens) -> Div {
    div().flex_none().w(px(1.)).h(px(20.)).mx(px(6.)).bg(t.line)
}

/// Degrees as they are read: "3.5°", and no sign before nothing.
fn degrees(angle: f32) -> String {
    match angle {
        0. => "0°".into(),
        a if a.fract() == 0. => format!("{a:.0}°"),
        a => format!("{a:.1}°"),
    }
}

/// The angle at a share of the ruler. Around the middle it stays level, which is what is aimed at most.
fn angle_at(share: f32) -> f32 {
    let angle = (share.clamp(0., 1.) * 2. - 1.) * MOST;
    if angle.abs() < 0.9 { 0. } else { angle }
}

impl Editor {
    pub(super) fn top(&self, t: &Tokens, cx: &mut Context<Self>) -> AnyElement {
        let (ready, h) = (self.photo.is_some() && !self.saving, &self.history);
        row()
            .h(px(BAR))
            .pl(px(GUTTER) + shell::lights_width(true, cx))
            .pr(shell::captions_width(cx) + px(GUTTER))
            .gap(px(2.))
            .window_control_area(WindowControlArea::Drag)
            .child(action("cancel", "Cancel", false, false, t, cx).tooltip(tip("Leave the photo as it was", Some("Esc"))).on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx))))
            .child(grow())
            .child(
                tool("undo", "arrow-u-up-left", "Undo", "Ctrl+Z", false, ready && h.can_undo(), t)
                    .when(ready && h.can_undo(), |el| el.on_click(cx.listener(|this, _, window, cx| this.undo(true, window, cx)))),
            )
            .child(
                tool("redo", "arrow-u-up-right", "Redo", "Ctrl+Y", false, ready && h.can_redo(), t)
                    .when(ready && h.can_redo(), |el| el.on_click(cx.listener(|this, _, window, cx| this.undo(false, window, cx)))),
            )
            .child(
                tool("again", "arrow-counter-clockwise", "Start again", "Ctrl+Backspace", false, ready && h.is_changed(), t)
                    .when(ready && h.is_changed(), |el| el.on_click(cx.listener(|this, _, window, cx| this.start_again(window, cx)))),
            )
            .child(div().flex_none().w(px(8.)))
            .child(
                action("done", "Done", true, self.saving, t, cx)
                    .when(!ready && !self.saving, |el| el.opacity(0.45))
                    .when(ready, |el| el.tooltip(tip("Use the photo like this", Some("Enter"))).on_click(cx.listener(|this, _, window, cx| this.done(window, cx)))),
            )
            .into_any_element()
    }

    pub(super) fn bottom(&self, t: &Tokens, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = match self.tool {
            Tool::Crop => self.cutting(window.viewport_size().width < px(NARROW), t, cx),
            Tool::Hide => row().gap(px(4.)).child(self.widths(t, cx)).child(line(t)).child(div().text_size(px(12.)).text_color(t.text2).child("Nobody can uncover this in the photo you send")),
            _ => self.inks(t, cx),
        };
        let tools = Tool::ALL.into_iter().map(|which| {
            let (glyph, label, keys) = which.about();
            tool(label, glyph, label, keys, which == self.tool, true, t).role(Role::RadioButton).aria_selected(which == self.tool).on_click(cx.listener(move |this, _, window, cx| this.take(which, window, cx)))
        });
        col()
            .items_center()
            .when(self.photo.is_none() || self.saving, |el| el.opacity(0.35))
            .child(settings.min_h(px(BEAT)).justify_center())
            .child(
                row().h(px(FOOT)).pb(px(6.)).child(
                    row().id("tools").gap(px(2.)).p(px(4.)).rounded(px(13.)).bg(t.popover).border_1().border_color(t.line).role(Role::RadioGroup).aria_label("Tools").children(tools),
                ),
            )
            .into_any_element()
    }

    /// Colours and widths, and what there is for text.
    fn inks(&self, t: &Tokens, cx: &mut Context<Self>) -> Div {
        let (now, ring) = (self.ink(), t.text);
        let inks = INKS.iter().enumerate().map(|(i, (label, ink))| {
            let on = now == *ink;
            div()
                .id(*label)
                .size(px(28.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(if on { t.text } else { gpui::transparent_black() })
                .when(!on, |el| el.hover(move |s| s.border_color(ring.opacity(0.35))))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring.opacity(0.6)))
                .role(Role::RadioButton)
                .aria_label(*label)
                .aria_selected(on)
                .tooltip(tip(*label, Some(&(i + 1).to_string())))
                // Black would not be seen on black.
                .child(div().size(px(if on { 18. } else { 20. })).rounded_full().bg(gpui::rgb(*ink)).border_1().border_color(gpui::white().opacity(0.28)))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| this.colour(i, cx)))
        });
        let text = self.tool == Tool::Text;
        let this = cx.weak_entity();
        row()
            .gap(px(1.))
            .child(row().id("colours").role(Role::RadioGroup).aria_label("Colour").children(inks))
            .child(line(t))
            .child(self.widths(t, cx))
            .when(text, |el| {
                let (at, track) = anchor();
                let smile = tool("emoji", "smiley", "Emoji", "", false, true, t).relative().child(track);
                el.child(line(t)).child(smile.on_click(move |_, window, cx| {
                    this.update(cx, |this, cx| this.pick_emoji(at.get(), window, cx)).ok();
                }))
                .child(
                    tool("delete", "trash", "Delete text", "Del", false, self.chosen.is_some(), t)
                        .when(self.chosen.is_some(), |el| el.on_click(cx.listener(|this, _, _, cx| this.delete_text(cx)))),
                )
            })
    }

    /// How large the photo is shown when that is larger than it fits, and the way back.
    pub(super) fn closer(&self, t: &Tokens, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (hover, ring) = (t.press, t.accent);
        (self.near > 1.).then(|| {
            row()
                .id("closer")
                .absolute()
                .right(px(GUTTER))
                .bottom(px(10.))
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .rounded(px(14.))
                .bg(t.popover)
                .border_1()
                .border_color(t.line)
                .occlude()
                .text_size(px(12.))
                .cursor_pointer()
                .tab_index(0)
                .role(Role::Button)
                .aria_label("Show all of the photo")
                .tooltip(tip("Show all of it. Drag with the right button to move the photo", Some("0")))
                .focus_visible(move |s| s.border_color(ring))
                .hover(move |s| s.bg(hover))
                .child(icon("magnifying-glass-minus", 15., t.text2))
                .child(format!("{:.0}%", self.scale() * 100.))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default()
                })
                .on_click(cx.listener(|this, _, _, cx| this.fit(cx)))
                .into_any_element()
        })
    }

    /// The colour that would be drawn with, or that of the text in hand.
    fn ink(&self) -> u32 {
        let text = self.chosen.and_then(|i| self.history.now.text(i)).map(|t| t.ink);
        self.typing.as_ref().map(|t| t.ink).or(text).unwrap_or(INKS[self.choice().ink].1)
    }

    fn widths(&self, t: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (hover, ring, now) = (t.hover, t.accent, self.choice().width);
        let names = if self.tool == Tool::Text { ["Small", "Medium", "Large"] } else { ["Thin", "Medium", "Thick"] };
        let dots = names.into_iter().enumerate().map(|(i, label)| {
            let keys = match i {
                0 => "-",
                2 => "+",
                _ => "",
            };
            let side = [5., 9., 14.][i];
            div()
                .id(("width", i))
                .size(px(28.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::transparent_black())
                .when(i == now, |el| el.bg(t.selected))
                .hover(move |s| s.bg(hover))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring))
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(i == now)
                .tooltip(tip(label, Some(keys)))
                .child(div().size(px(side)).rounded_full().bg(if i == now { t.text } else { t.text2 }))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| this.width(i, cx)))
        });
        row().id("widths").gap(px(1.)).role(Role::RadioGroup).aria_label("Width").children(dots)
    }

    /// Turning and straightening, and the shape of the frame.
    fn cutting(&self, narrow: bool, t: &Tokens, cx: &mut Context<Self>) -> Div {
        let (now, hover, ring) = (&self.history.now, t.press, t.accent);
        let ruler = self.ruler(t, cx);
        let shapes = Ratio::ALL.into_iter().enumerate().map(|(i, ratio)| {
            let on = now.ratio == ratio;
            let label = ratio.label(on && now.tall);
            let again = on && matches!(ratio, Ratio::Photo | Ratio::Wide);
            div()
                .id(("shape", i))
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .rounded(px(14.))
                .border_1()
                .border_color(gpui::transparent_black())
                .when(on, |el| el.bg(t.accent.opacity(0.24)).text_color(t.accent_ink).font_weight(FontWeight::MEDIUM))
                .when(!on, |el| el.text_color(t.text2).hover(move |s| s.bg(hover)))
                .text_size(px(13.))
                .line_height(px(26.))
                .whitespace_nowrap()
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring))
                .role(Role::RadioButton)
                .aria_label(label)
                .aria_selected(on)
                .tooltip(tip(if again { "Turn this shape" } else { "Shape of the frame" }, Some(&(i + 1).to_string())))
                .child(label)
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(move |this, _, _, cx| this.shape(ratio, cx)))
        });
        let shapes = row().id("shapes").gap(px(2.)).role(Role::RadioGroup).aria_label("Shape").children(shapes);
        let turns = row()
            .gap(px(2.))
            .child(tool("rotate", "arrow-clockwise", "Rotate", "R", false, true, t).on_click(cx.listener(|this, _, window, cx| this.rotate(window, cx))))
            .child(tool("flip", "flip-horizontal", "Flip", "F", false, true, t).on_click(cx.listener(|this, _, window, cx| this.flip(window, cx))))
            .child(div().w(px(6.)).flex_none())
            .child(ruler);
        if narrow { col().items_center().gap(px(4.)).child(turns).child(shapes) } else { row().child(turns).child(line(t)).child(shapes) }
    }

    /// A scale from 45 degrees to the left to 45 to the right.
    fn ruler(&self, t: &Tokens, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let angle = self.history.now.pose.angle;
        let (place, quiet, loud, accent, ring) = (self.ruler.clone(), t.text.opacity(0.28), t.text.opacity(0.6), t.accent, t.accent);
        let level = angle == 0.;
        let ticks = canvas(
            move |b, _, _| place.set(b),
            move |b, _, window, _| {
                let at = |angle: f32| b.left() + b.size.width * ((angle / MOST + 1.) / 2.);
                for tick in -9i32..=9 {
                    let angle = tick as f32 * 5.;
                    let high = px(if tick == 0 { 14. } else if tick % 3 == 0 { 10. } else { 6. });
                    let place = gpui::Bounds::new(point(at(angle) - px(0.5), b.center().y - high / 2.), size(px(1.), high));
                    window.paint_quad(fill(place, if tick % 3 == 0 { loud } else { quiet }));
                }
                // From the level to where it stands.
                let (from, to) = (at(0f32.min(angle)), at(0f32.max(angle)));
                window.paint_quad(fill(gpui::Bounds::new(point(from, b.center().y - px(1.)), size(to - from, px(2.))), accent));
                let knob = gpui::Bounds::new(point(at(angle) - px(2.), b.center().y - px(10.)), size(px(4.), px(20.)));
                window.paint_quad(fill(knob, if level { gpui::white() } else { accent }).corner_radii(px(2.)));
            },
        );
        row()
            .flex_none()
            .child(
                div()
                    .id("straighten")
                    .w(px(RULER + 12.))
                    .h(px(28.))
                    .px(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(ring))
                    .role(Role::Slider)
                    .aria_label("Straighten")
                    .aria_numeric_value(angle as f64)
                    .aria_min_numeric_value(-MOST as f64)
                    .aria_max_numeric_value(MOST as f64)
                    .tooltip(tip("Straighten", Some("Arrow keys")))
                    .child(ticks.size_full())
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        if this.photo.is_none() || this.saving {
                            return;
                        }
                        this.history.settle();
                        if e.click_count > 1 {
                            return this.lean(0., cx);
                        }
                        this.drag = Some(Drag::Angle);
                        this.lean_to(e.position.x.into(), cx)
                    }))
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                        let (now, step) = (this.history.now.pose.angle, if e.keystroke.modifiers.shift { 5. } else { 0.5 });
                        let to = match e.keystroke.key.as_str() {
                            "left" | "down" => now - step,
                            "right" | "up" => now + step,
                            "home" => -MOST,
                            "end" => MOST,
                            "delete" | "backspace" => 0.,
                            _ => return,
                        };
                        cx.stop_propagation();
                        this.lean(to, cx)
                    })),
            )
            .child(div().flex_none().w(px(44.)).pl(px(4.)).text_size(px(12.)).text_color(if level { t.text3 } else { t.text }).child(degrees(angle)))
    }

    /// Straightens to where the pointer is on the ruler.
    pub(super) fn lean_to(&mut self, x: f32, cx: &mut Context<Self>) {
        let ruler = self.ruler.get();
        self.lean(angle_at((x - f32::from(ruler.left())) / f32::from(ruler.size.width).max(1.)), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ruler_is_level_in_its_middle() {
        assert_eq!((angle_at(0.), angle_at(0.5), angle_at(1.), angle_at(9.)), (-45., 0., 45., 45.));
        assert_eq!((angle_at(0.507), angle_at(0.75)), (0., 22.5));
    }

    #[test]
    fn degrees_read_like_degrees() {
        assert_eq!([0., -0., 3., -12.5].map(degrees), ["0°", "0°", "3°", "-12.5°"]);
    }

    #[test]
    fn every_tool_has_a_letter_of_its_own() {
        let mut keys: Vec<_> = Tool::ALL.iter().map(|t| t.about().2).chain(["R", "F"]).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Tool::ALL.len() + 2);
        for name in Tool::ALL.iter().map(|t| t.about().0).chain(["arrow-u-up-left", "arrow-u-up-right", "arrow-counter-clockwise", "arrow-clockwise", "flip-horizontal", "smiley", "trash"]) {
            assert!(crate::assets::Assets::get(&format!("icons/{name}.svg")).is_some(), "{name}");
        }
    }
}
