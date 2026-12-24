//! The part of the studio about movement. Every choice shows itself instead of describing itself.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, Context, Div, ElementId, Focusable, FontWeight, Hsla, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Role, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, canvas, div, fill, point, prelude::FluentBuilder, px, size,
};
use gpui_component::input::InputEvent;

use super::studio::{edit, ground, part_row, plain_row};
use super::{Cells, Section, SettingsPane, entry, steady, tile, tile_label};
use crate::motion;
use crate::settings::{ActiveSettings, change};
use crate::theme::*;
use crate::ui::kit::*;

/// Someone is typing, in one of the four manners. Stands still when motion is reduced.
pub fn typing_dots(style: TypingStyle, color: Hsla, id: impl Into<ElementId>, cx: &App) -> AnyElement {
    use gpui::AnimationExt;
    if style == TypingStyle::Text {
        return div().text_size(px(12.)).line_height(px(16.)).text_color(color).child("typing…").into_any_element();
    }
    let look = cx.look();
    let frame = || row().h(px(16.)).w(px(30.)).gap(px(4.)).justify_center();
    let dot = move || div().flex_none().size(px(6.)).rounded(px(3.)).bg(color);
    let Some(beat) = motion::beat(1200, look) else {
        return frame().children((0..3).map(|_| dot().opacity(0.7))).into_any_element();
    };
    frame()
        .with_animation(id, beat, move |el, t| {
            el.children((0..3).map(|i| {
                // Each dot is a little later than the one before it.
                let phase = (t - i as f32 * 0.14).rem_euclid(1.);
                let hill = if phase < 0.5 { (phase * std::f32::consts::TAU).sin().max(0.) } else { 0. };
                let swell = (0.5 + 0.5 * (phase * std::f32::consts::TAU).sin()).clamp(0., 1.);
                match style {
                    TypingStyle::Bounce => dot().relative().top(px(-5. * hill)).opacity(0.55 + 0.45 * hill),
                    TypingStyle::Pulse => dot().opacity(0.25 + 0.75 * swell),
                    _ => dot().w(px(4.)).h(px(4. + 10. * swell)).rounded(px(2.)),
                }
            }))
        })
        .into_any_element()
}

/// The ends of the slider and the names between them, evenly spaced. Between two names the speed grows
/// by the same factor with every step, which is how it is felt.
const STOPS: [(&str, f32); 5] = [("Slow", 0.25), ("Calm", 0.5), ("Normal", 1.), ("Quick", 1.75), ("Instant", 3.)];

/// The speed at a place on the slider, both ends being 0 and 1.
fn speed_at(share: f32) -> f32 {
    let along = share.clamp(0., 1.) * (STOPS.len() - 1) as f32;
    let i = (along as usize).min(STOPS.len() - 2);
    let (low, high) = (STOPS[i].1, STOPS[i + 1].1);
    let speed = low * (high / low).powf(along - i as f32);
    let grain = if speed < 1. { 100. } else { 20. };
    (speed * grain).round() / grain
}
fn share_of(speed: f32) -> f32 {
    let speed = speed.clamp(STOPS[0].1, STOPS[STOPS.len() - 1].1);
    let i = (0..STOPS.len() - 2).find(|&i| speed <= STOPS[i + 1].1).unwrap_or(STOPS.len() - 2);
    let (low, high) = (STOPS[i].1, STOPS[i + 1].1);
    (i as f32 + (speed / low).ln() / (high / low).ln()) / (STOPS.len() - 1) as f32
}

/// Curves to start one's own from: the ones designers know by name.
const STARTS: [(&str, [f32; 4]); 7] = [
    ("iOS sheet", [0.32, 0.72, 0., 1.]),
    ("Ease", [0.25, 0.1, 0.25, 1.]),
    ("Ease in", [0.42, 0., 1., 1.]),
    ("Ease out", [0., 0., 0.58, 1.]),
    ("Material", [0.2, 0., 0., 1.]),
    ("Overshoot", [0.34, 1.5, 0.64, 1.]),
    ("Step back", [0.36, -0.4, 0.3, 1.]),
];

/// Four tiles with their names stand beside each other from here.
const FOUR: f32 = 400.;

/// How far a handle may go up and down: beyond the end and before the start, which is what overshoots.
const LOW: f32 = -0.5;
const HIGH: f32 = 1.5;

/// One number of a curve as it is typed. The first and third are times, which cannot leave 0 to 1.
fn read_number(i: usize, text: &str) -> Option<f32> {
    let v: f32 = text.trim().replace(',', ".").parse().ok()?;
    v.is_finite().then(|| tidy(i, v))
}
/// Within reach, and with two decimals: more cannot be seen.
fn tidy(i: usize, v: f32) -> f32 {
    let v = if i.is_multiple_of(2) { v.clamp(0., 1.) } else { v.clamp(LOW, HIGH) };
    (v * 100.).round() / 100. + 0.
}
fn number(v: f32) -> String {
    let text = format!("{v:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}
fn same(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.004)
}

/// Where time and position are inside a drawing of a curve.
#[derive(Clone, Copy)]
struct Plot {
    pad: f32,
    low: f32,
    high: f32,
}
impl Plot {
    fn at(self, b: Bounds<Pixels>, t: f32, v: f32) -> Point<Pixels> {
        let pad = px(self.pad);
        let (w, h) = (b.size.width - pad * 2., b.size.height - pad * 2.);
        point(b.left() + pad + w * t, b.bottom() - pad - h * ((v - self.low) / (self.high - self.low)))
    }
    fn back(self, b: Bounds<Pixels>, p: Point<Pixels>) -> (f32, f32) {
        let pad = px(self.pad);
        let (w, h) = (b.size.width - pad * 2., b.size.height - pad * 2.);
        ((p.x - b.left() - pad) / w, self.low + (b.bottom() - pad - p.y) / h * (self.high - self.low))
    }
}

/// Position against time, between a line where it starts and one where it should end. `run` puts a dot
/// where something moving this way is after that share of the time.
fn curve(easing: Easing, points: [f32; 4], plot: Plot, run: Option<f32>, ink: Hsla, rest: Hsla) -> Div {
    let paint = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
        for v in [0., 1.] {
            let from = plot.at(b, 0., v);
            window.paint_quad(fill(Bounds::new(point(from.x, from.y.round()), size(plot.at(b, 1., v).x - from.x, px(1.))), rest));
        }
        let mut path = gpui::PathBuilder::stroke(px(2.));
        for i in 0..=96 {
            let t = i as f32 / 96.;
            let p = plot.at(b, t, easing.at(t, points));
            if i == 0 { path.move_to(p) } else { path.line_to(p) }
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
        if let Some(t) = run {
            let p = plot.at(b, t, easing.at(t, points));
            window.paint_quad(fill(Bounds::new(point(p.x - px(5.), p.y - px(5.)), size(px(10.), px(10.))), ink).corner_radii(px(5.)));
        }
    };
    div().absolute().top_0().left_0().size_full().child(canvas(|_, _, _| {}, paint).size_full())
}

/// The same with the dot running along it, again and again with a rest at the end.
fn running(id: impl Into<ElementId>, easing: Easing, points: [f32; 4], plot: Plot, ink: Hsla, rest: Hsla) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .with_animation(id, Animation::new(Duration::from_millis(1700)).repeat(), move |el, t| {
            el.child(curve(easing, points, plot, Some((t * 1.5).min(1.)), ink, rest))
        })
        .into_any_element()
}

/// One easing, drawn as what it does. The dot runs while it is pointed at or has the keyboard.
fn easing_tile(i: usize, e: Easing, m: &Motion, w: f32, window: &mut Window, cx: &mut App) -> AnyElement {
    const PLOT: Plot = Plot { pad: 12., low: -0.06, high: 1.14 };
    let look = cx.look().clone();
    let t = look.t.clone();
    let on = e == m.easing;
    let over = window.use_keyed_state(("easing-over", i), cx, |_, _| false);
    let focus = window.use_keyed_state(("easing-focus", i), cx, |_, cx| cx.focus_handle().tab_index(0).tab_stop(true)).read(cx).clone();
    let runs = !look.still && (*over.read(cx) || focus.is_focused(window) && window.last_input_was_keyboard());
    let (ink, rest) = (if on { t.accent } else { t.text2 }, t.line);
    let points = m.curve;
    tile(("easing", i), e.label(), on, cx)
        .track_focus(&focus)
        .on_hover(move |now, _, cx| {
            over.update(cx, |o, cx| {
                *o = *now;
                cx.notify()
            })
        })
        .child(div().relative().w(px(w)).h(px(92.)).rounded(px(7.)).overflow_hidden().bg(t.field).child(if runs {
            running(("easing-run", i), e, points, PLOT, ink, rest)
        } else {
            curve(e, points, PLOT, None, ink, rest).into_any_element()
        }))
        .child(tile_label(e.label(), on, cx))
        .on_click(move |_, _, cx| edit(cx, |a| a.motion.easing = e))
        .into_any_element()
}

/// Changes a curve of one's own, `i` being its first or second handle.
fn move_handle(i: usize, x: f32, y: f32, cx: &mut App) {
    edit(cx, |a| (a.motion.curve[i * 2], a.motion.curve[i * 2 + 1]) = (tidy(0, x), tidy(1, y)));
}

/// The curve with its two handles, to drag or to nudge with the arrow keys.
fn curve_editor(points: [f32; 4], window: &mut Window, cx: &mut App) -> AnyElement {
    const SIDE: f32 = 220.;
    const PLOT: Plot = Plot { pad: 16., low: LOW, high: HIGH };
    let look = cx.look().clone();
    let t = look.t.clone();
    let held = window.use_keyed_state("curve-held", cx, |_, _| None::<usize>);
    let over = window.use_keyed_state("curve-over", cx, |_, _| false);
    let handles = window
        .use_keyed_state("curve-focus", cx, |_, cx| [0, 1].map(|_| cx.focus_handle().tab_index(0).tab_stop(true)))
        .read(cx)
        .clone();
    let at = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let unit = Bounds::new(point(px(0.), px(0.)), size(px(SIDE), px(SIDE)));
    let spot = |i: usize| PLOT.at(unit, points[i * 2], points[i * 2 + 1]);
    let (start, end) = (PLOT.at(unit, 0., 0.), PLOT.at(unit, 1., 1.));
    let (set, drag) = (at.clone(), held.clone());
    let arm = t.text2;
    let arms = canvas(
        move |b, _, _| set.set(b),
        move |b, _, window, cx| {
            for i in 0..2 {
                let mut line = gpui::PathBuilder::stroke(px(1.5));
                line.move_to(PLOT.at(b, i as f32, i as f32));
                line.line_to(PLOT.at(b, points[i * 2], points[i * 2 + 1]));
                if let Ok(line) = line.build() {
                    window.paint_path(line, arm);
                }
            }
            if drag.read(cx).is_none() {
                return;
            }
            let (moved, up) = (drag.clone(), drag.clone());
            window.on_mouse_event(move |e: &MouseMoveEvent, _, _, cx| {
                if let Some(i) = *moved.read(cx) {
                    let (x, y) = PLOT.back(b, e.position);
                    move_handle(i, x, y, cx)
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                up.update(cx, |h, cx| {
                    *h = None;
                    cx.notify()
                })
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let grips = [0usize, 1].map(|i| {
        let p = spot(i);
        let (x, y) = (points[i * 2], points[i * 2 + 1]);
        div()
            .id(("handle", i))
            .track_focus(&handles[i])
            .absolute()
            .left(p.x - px(8.))
            .top(p.y - px(8.))
            .size(px(16.))
            .rounded(px(8.))
            .bg(t.accent)
            .border_2()
            .border_color(t.popover)
            .shadow_sm()
            .cursor(gpui::CursorStyle::OpenHand)
            .focus_visible(move |s| s.border_color(t.text))
            .role(Role::Slider)
            .aria_label(if i == 0 { "First handle" } else { "Second handle" })
            .aria_value(format!("{}, {}", number(x), number(y)))
            .on_key_down(move |e: &KeyDownEvent, _, cx| {
                let by = if e.keystroke.modifiers.shift { 0.1 } else { 0.01 };
                let (dx, dy) = match e.keystroke.key.as_str() {
                    "left" => (-by, 0.),
                    "right" => (by, 0.),
                    "up" => (0., by),
                    "down" => (0., -by),
                    _ => return,
                };
                cx.stop_propagation();
                move_handle(i, x + dx, y + dy, cx)
            })
    });
    let press = {
        let (held, handles) = (held.clone(), handles.clone());
        move |e: &gpui::MouseDownEvent, window: &mut Window, cx: &mut App| {
            cx.stop_propagation();
            // Whichever handle is nearer comes along, so there is no small circle to hit.
            let far = |i: usize| (PLOT.at(at.get(), points[i * 2], points[i * 2 + 1]) - e.position).magnitude();
            let i = usize::from(far(1) < far(0));
            held.update(cx, |h, cx| {
                *h = Some(i);
                cx.notify()
            });
            handles[i].focus(window, cx);
            let (x, y) = PLOT.back(at.get(), e.position);
            move_handle(i, x, y, cx)
        }
    };
    let runs = !look.still && *over.read(cx) && held.read(cx).is_none();
    div()
        .id("curve-editor")
        .relative()
        .flex_none()
        .size(px(SIDE))
        .rounded(px(10.))
        .bg(t.field)
        .overflow_hidden()
        .cursor(gpui::CursorStyle::Crosshair)
        .on_hover(move |now, _, cx| {
            over.update(cx, |o, cx| {
                *o = *now;
                cx.notify()
            })
        })
        .on_mouse_down(MouseButton::Left, press)
        // The way from start to end; outside it is where a curve overshoots.
        .child(div().absolute().left(start.x).top(end.y).w(end.x - start.x).h(start.y - end.y).bg(t.field))
        .child(if runs {
            running("curve-run", Easing::Custom, points, PLOT, t.accent, t.line)
        } else {
            curve(Easing::Custom, points, PLOT, None, t.accent, t.line).into_any_element()
        })
        .child(arms)
        .children(grips)
        .into_any_element()
}

// ---- the stage ----------------------------------------------------------------------------------------

/// A small window in which the chosen movement plays: a message arrives, a panel slides in, a menu opens.
pub struct Stage {
    round: usize,
    step: u8,
    /// What it last played with, to notice when something changes.
    seen: Motion,
    run: Option<Task<()>>,
}
impl Stage {
    pub fn new(seen: Motion) -> Self {
        Self { round: 0, step: 3, seen, run: None }
    }
}

fn stage(s: &Stage, look: &Look, w: f32) -> AnyElement {
    const H: f32 = 164.;
    let t = &look.t;
    let m = &look.a.motion;
    let round = s.round;
    // Before anything was played everything is simply there.
    let come = |el: Div, id: &'static str, effect: Effect, toward: f32, ms: u64| {
        motion::enter(el, (id, round), if round == 0 { Effect::None } else { effect }, toward, ms, look)
    };
    let line = |w: f32, color: Hsla| div().flex_none().h(px(4.)).w(px(w)).rounded(px(2.)).bg(color);
    let bubble = |own: bool, w: f32| {
        let el = div().h(px(22.)).w(px(w)).rounded(px((look.a.radius * 0.7).min(11.)));
        if own { el.bg(look.own_fill()) } else { el.bg(t.other) }
    };
    let right = look.a.own_side == Side::Right;
    let older = col().gap(px(6.)).child(row().child(bubble(false, 92.))).child(row().when(right, |el| el.justify_end()).child(bubble(true, 74.)));
    // Older messages glide up by the height of the new one, or jump there.
    let glides = s.step == 1 && m.flow && !look.still && round > 0;
    let older = if glides {
        let look = look.clone();
        let ms = look.duration(240);
        older.relative().with_animation(("stage-flow", round), Animation::new(ms), move |el, t| el.top(px(28. * (1. - look.ease(t))))).into_any_element()
    } else {
        older.into_any_element()
    };
    div()
        .relative()
        .flex_none()
        .w(px(w))
        .h(px(H))
        .rounded(px(10.))
        .overflow_hidden()
        .border_1()
        .border_color(t.line)
        .bg(ground(look))
        .child(
            col()
                .absolute()
                .bottom(px(12.))
                .left(px(12.))
                .w(px(w * 0.56))
                .gap(px(6.))
                .child(older)
                .when(s.step >= 1, |el| el.child(row().child(come(bubble(false, 108.), "stage-message", m.incoming, -1., 220)))),
        )
        .when(s.step >= 2, |el| {
            let panel = col()
                .size_full()
                .bg(t.panel)
                .border_l_1()
                .border_color(t.line)
                .items_center()
                .pt(px(16.))
                .gap(px(8.))
                .child(div().size(px(30.)).rounded(look.avatar_radius(px(30.))).bg(t.accent.opacity(0.3)))
                .child(line(44., t.text3))
                .child(line(30., t.line));
            el.child(div().absolute().top_0().right_0().w(px(w * 0.32)).h_full().child(come(panel, "stage-panel", m.panel, 1., 220)))
        })
        .when(s.step >= 3, |el| {
            let menu = div().child(surface(look).rounded(px(8.)).w(px(96.)).p(px(9.)).gap(px(9.)).child(line(58., t.text3)).child(line(72., t.text3)).child(line(44., t.text3)));
            el.child(div().absolute().top(px(12.)).left(px(12.)).child(come(menu, "stage-menu", m.popover, 1., 180)))
        })
        .into_any_element()
}

impl SettingsPane {
    /// Something in the preferences changed. A change of movement shows itself on the stage.
    pub(super) fn motion_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.settings().appearance.motion.clone();
        if now == self.stage.seen {
            return;
        }
        self.stage.seen = now;
        self.show_curve(window, cx);
        if self.section == Section::Appearance {
            // Dragging changes it many times a second; it plays when the hand rests.
            self.play_stage(Duration::from_millis(160), cx);
        }
    }

    fn play_stage(&mut self, after: Duration, cx: &mut Context<Self>) {
        if cx.look().still {
            (self.stage.step, self.stage.run) = (3, None);
            return cx.notify();
        }
        self.stage.run = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(after).await;
            for step in 0..=3u8 {
                let next = this.update(cx, |this, cx| {
                    if step == 0 {
                        this.stage.round += 1;
                    }
                    this.stage.step = step;
                    cx.notify();
                    // The next part begins when this one has nearly settled.
                    cx.look().duration(if step == 0 { 160 } else { 250 })
                });
                let Ok(wait) = next else { return };
                cx.background_executor().timer(wait).await;
            }
        }));
    }

    /// Puts the numbers of the curve into their fields, except the one being typed into.
    pub(super) fn show_curve(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let points = cx.settings().appearance.motion.curve;
        for (i, (field, v)) in self.fields.curve.iter().zip(points).enumerate() {
            let typing = field.read(cx).focus_handle(cx).is_focused(window);
            if !typing && read_number(i, &field.read(cx).value()) != Some(v) {
                field.update(cx, |f, cx| f.set_value(number(v), window, cx));
            }
        }
    }

    pub(super) fn curve_typed(&mut self, i: usize, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.fields.curve[i].clone();
        match event {
            InputEvent::Change => {
                if let Some(v) = read_number(i, &field.read(cx).value()) {
                    cx.defer(move |cx| edit(cx, |a| a.motion.curve[i] = v))
                }
            }
            // What could not be read, or was out of reach, becomes what is in use.
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                let v = number(cx.settings().appearance.motion.curve[i]);
                if field.read(cx).value().as_ref() != v {
                    field.update(cx, |f, cx| f.set_value(v, window, cx))
                }
            }
            _ => {}
        }
    }

    fn own_curve(&self, points: [f32; 4], room: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let pair = |label: &'static str, i: usize| {
            row()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().whitespace_nowrap().child(label))
                .children([i, i + 1].map(|i| div().flex_none().w(px(68.)).child(entry(&self.fields.curve[i], None, cx).font_features(steady()))))
        };
        let head = |text: &'static str| div().w(px(68.)).pl(px(10.)).text_size(px(11.)).line_height(px(14.)).text_color(t.text3).child(text);
        let starts = STARTS.iter().enumerate().map(|(i, (name, curve))| {
            chip(("start", i), *name, same(points, *curve), cx).on_click(move |_, _, cx| edit(cx, |a| a.motion.curve = *curve))
        });
        let starts: Vec<_> = starts.collect();
        let side = col()
            .flex_1()
            .min_w_0()
            .gap(px(8.))
            .child(hint("Drag a handle, or reach it with Tab and use the arrow keys; Shift moves further. Up is where things end, right is later.", cx))
            .child(
                col()
                    .gap(px(4.))
                    .child(row().gap(px(8.)).justify_end().child(head("Time")).child(head("Position")))
                    .child(col().gap(px(8.)).child(pair("First handle", 0)).child(pair("Second handle", 2))),
            )
            .child(div().pt(px(4.)).child(heading("Start from", cx)))
            .child(row().flex_wrap().gap(px(6.)).children(starts));
        let editor = curve_editor(points, window, cx);
        if room >= 460. {
            row().items_start().gap(px(20.)).child(editor).child(side).into_any_element()
        } else {
            col().gap(px(12.)).child(row().justify_center().child(editor)).child(side).into_any_element()
        }
    }

    /// How things move: the easing, how fast, and a stage that shows it.
    pub(super) fn easing(&mut self, room: f32, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let m = look.a.motion.clone();
        let cells = Cells::of(room, if room < FOUR { 2 } else { 4 });
        let tiles: Vec<_> = Easing::ALL.iter().enumerate().map(|(i, &e)| easing_tile(i, e, &m, cells.picture, window, cx)).collect();
        let mut card = section("Movement", cx).note("Used by everything that moves, from a switch to a new message.");
        if look.still {
            let windows = m.reduce == ReduceMotion::System;
            card = card.row(
                row()
                    .min_h(px(46.))
                    .px(px(14.))
                    .py(px(9.))
                    .gap(px(12.))
                    .child(icon("person-simple-run", 18., t.warning))
                    .child(grow().child("Motion is reduced, so nothing moves").child(hint(
                        if windows { "Windows has its animation effects turned off, and Tern follows. What you choose here is kept for when they are on." } else { "You turned it off below. What you choose here is kept for when it is on." },
                        cx,
                    )))
                    .child(button("allow-motion", "Move anyway").on_click(|_, _, cx| edit(cx, |a| a.motion.reduce = ReduceMotion::Never))),
            );
        }
        card = card.row(plain_row("Easing", "How things speed up and settle", cx).child(cells.grid(tiles)));
        if m.easing == Easing::Custom {
            card = card.row(plain_row("Your curve", "", cx).child(self.own_curve(m.curve, room, window, cx)));
        }

        let wide = room >= 520.;
        let stage_width = if wide { 268. } else { room };
        let share = share_of(m.speed);
        let stops = STOPS.iter().enumerate().map(|(i, (name, speed))| {
            let on = (m.speed - speed).abs() < 0.005;
            let speed = *speed;
            // Below its place on the track; the first and the last end where the track does.
            let last = STOPS.len() - 1;
            let place = div().absolute().top_0().w(px(64.)).flex();
            let place = match i {
                0 => place.left(px(-6.)),
                _ if i == last => place.right(px(-6.)).justify_end(),
                _ => place.left(gpui::relative(i as f32 / last as f32)).ml(px(-32.)).justify_center(),
            };
            place.child(
                div()
                    .id(("stop", i))
                    .px(px(5.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                    .text_color(if on { t.accent_ink } else { t.text2 })
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(ring(t.accent_ink))
                    .hover(move |s| s.text_color(t.text))
                    .role(Role::Button)
                    .aria_label(format!("Speed: {name}"))
                    .child(*name)
                    .on_click(move |_, _, cx| edit(cx, |a| a.motion.speed = speed)),
            )
        });
        let stops: Vec<_> = stops.collect();
        let speed = col()
            .flex_1()
            .min_w_0()
            .child(
                row()
                    .child(grow().child(div().line_height(px(18.)).child("Speed")).child(hint("How quickly everything plays", cx)))
                    .child(div().flex_none().text_size(px(20.)).line_height(px(26.)).font_weight(FontWeight::SEMIBOLD).font_features(steady()).child(format!("{:.2}×", m.speed))),
            )
            .child(
                // The track is 9 inside the slider; it, not the slider, is on the edges of the content.
                col()
                    .pt(px(16.))
                    .gap(px(4.))
                    .child(div().mx(px(-9.)).child(slider("motion-speed", "Speed of motion", share, 0.0..1., 0.025, |v, _, cx| edit(cx, |a| a.motion.speed = speed_at(v))).said(format!("{:.2} times", m.speed))))
                    .child(div().relative().h(px(18.)).children(stops)),
            )
            .child(div().flex_1().min_h(px(12.)))
            .child(row().child(
                button("replay-stage", "Replay").icon("play").disabled(look.still).on_click(cx.listener(|this, _, _, cx| this.play_stage(Duration::ZERO, cx))),
            ));
        let scene = stage(&self.stage, &look, stage_width);
        card = card.row(
            if wide { row().items_stretch().gap(px(24.)).child(speed).child(scene) } else { col().gap(px(14.)).child(speed).child(scene) }.px(px(14.)).py(px(14.)),
        );
        let reduce = ReduceMotion::ALL.iter().position(|r| *r == m.reduce).unwrap_or(0);
        card.row(setting(
            "Messages glide up when a new one arrives",
            "The conversation makes room smoothly. Off lets it jump.",
            switch("flow", "Messages glide up when a new one arrives", m.flow, |on, _, cx| edit(cx, |a| a.motion.flow = on)),
            cx,
        ))
        .row(setting(
            "Reduce motion",
            "Nothing moves; things simply appear",
            segmented("motion-reduce", ReduceMotion::ALL.iter().map(|r| r.label()), reduce, |i, _, cx| edit(cx, |a| a.motion.reduce = ReduceMotion::ALL[i])).label("Reduce motion"),
            cx,
        ))
        .into_any_element()
    }
}

// ---- effects ------------------------------------------------------------------------------------------

type Part = fn(&mut Motion) -> &mut Effect;

/// Where movement happens, what it means, and the side it enters from.
const PARTS: [(&str, &str, f32, Part); 10] = [
    ("Incoming messages", "A message someone sends you", -1., |m| &mut m.incoming),
    ("Outgoing messages", "A message you send", 1., |m| &mut m.outgoing),
    ("Opening a chat", "The conversation as you switch", 1., |m| &mut m.chat_open),
    ("Chat list", "Rows when a list appears", -1., |m| &mut m.chat_list),
    ("Menus and popovers", "Anything that opens beside a button", 1., |m| &mut m.popover),
    ("Dialogs", "What opens in the middle of the window", 1., |m| &mut m.dialog),
    ("Side panels", "Chat info and message details", 1., |m| &mut m.panel),
    ("Photo viewer", "A picture opened large", 1., |m| &mut m.viewer),
    ("Reactions", "An emoji landing on a message", 1., |m| &mut m.reaction),
    ("Indicators", "Short messages in the top corner", 1., |m| &mut m.toast),
];

/// One effect, played on a small bubble when it is pointed at or chosen.
fn effect_tile(row_id: &'static str, i: usize, effect: Effect, on: bool, toward: f32, part: Part, window: &mut Window, cx: &mut App) -> AnyElement {
    let look = cx.look().clone();
    let t = look.t.clone();
    let id = SharedString::from(format!("{row_id}-{i}"));
    let plays = window.use_keyed_state(ElementId::from((id.clone(), 0usize)), cx, |_, _| 0usize);
    let played = *plays.read(cx);
    let bubble = div().w(px(26.)).h(px(13.)).rounded(px(6.5)).bg(if on { t.accent } else { t.text3 });
    let shown = if played == 0 {
        bubble.into_any_element()
    } else if effect == Effect::Grow {
        let grown = move |el: gpui::Div, p: f32| el.w(px(26. * p)).h(px(13. * p));
        let ease = look.clone();
        bubble.with_animation((id.clone(), played), Animation::new(look.duration(320)), move |el, t| grown(el, ease.ease(t).max(0.))).into_any_element()
    } else {
        motion::enter(bubble, (id.clone(), played), effect, toward, 320, &look)
    };
    let hover = t.hover;
    col()
        .id(ElementId::from(id))
        .min_w_0()
        .items_center()
        .py(px(5.))
        .gap(px(3.))
        .rounded(px(9.))
        .border_1()
        .border_color(if on { t.accent } else { gpui::transparent_black() })
        .bg(if on { t.accent.opacity(0.1) } else { t.field })
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(t.accent_ink))
        .when(!on, |el| el.hover(move |s| s.bg(hover)))
        .role(Role::RadioButton)
        .aria_toggled(on.into())
        .aria_label(effect.label())
        .on_hover(move |over, _, cx| {
            if *over {
                plays.update(cx, |n, cx| {
                    *n += 1;
                    cx.notify()
                })
            }
        })
        .on_click(move |_, _, cx| change(cx, |s| *part(&mut s.appearance.motion) = effect))
        .child(div().h(px(24.)).w_full().overflow_hidden().flex().items_center().justify_center().child(shown))
        .child(
            div()
                .text_size(px(11.))
                .line_height(px(14.))
                .text_color(if on { t.accent_ink } else { t.text2 })
                .child(effect.label()),
        )
        .into_any_element()
}

fn typing_tile(style: TypingStyle, on: bool, w: f32, cx: &App) -> AnyElement {
    let t = &cx.look().t;
    tile(("typing", style as usize), style.label(), on, cx)
        .child(
            div().w(px(w)).h(px(40.)).rounded(px(7.)).bg(t.field).flex().items_center().justify_center().child(
                div().px(px(10.)).py(px(4.)).rounded(px(12.)).bg(t.other).child(typing_dots(style, t.other_text2, ("typing-dots", style as usize), cx)),
            ),
        )
        .child(tile_label(style.label(), on, cx))
        .on_click(move |_, _, cx| edit(cx, |a| a.motion.typing = style))
        .into_any_element()
}

/// What each thing does when it appears.
pub(super) fn effects(room: f32, window: &mut Window, cx: &mut App) -> AnyElement {
    let a = cx.settings().appearance.clone();
    let mut now = a.motion.clone();
    let mut card = section("Effects", cx).note(if cx.look().still { "Motion is reduced now, so the samples stand still." } else { "Point at an effect to see it." });
    let wide = room >= 570.;
    for (name, about, toward, part) in PARTS {
        let current = *part(&mut now);
        // Only what is opened from somewhere can come out of that place.
        let opened = matches!(name, "Menus and popovers" | "Dialogs" | "Photo viewer");
        let tiles: Vec<_> = Effect::ALL
            .iter()
            .enumerate()
            .filter(|(_, e)| opened || **e != Effect::Grow)
            .map(|(i, &e)| effect_tile(name, i, e, e == current, toward, part, window, cx))
            .collect();
        let tiles = div().grid().grid_cols(Effect::ALL.len() as u16).gap(px(4.)).children(tiles);
        let text = div().child(div().text_size(px(13.)).line_height(px(18.)).child(name)).child(hint(about, cx));
        card = card.row(
            if wide {
                row().gap(px(14.)).child(text.flex_1().min_w_0()).child(tiles.flex_none().w(px(7. * 56. + 6. * 4.)))
            } else {
                col().gap(px(8.)).child(text).child(tiles)
            }
            .px(px(14.))
            .py(px(9.)),
        );
    }
    let cells = Cells::of(room, if room < FOUR { 2 } else { 4 });
    let typing: Vec<_> = TypingStyle::ALL.iter().map(|&s| typing_tile(s, s == a.motion.typing, cells.picture, cx)).collect();
    card.row(part_row("Someone is typing", "", super::looks::origin(&a, |a| a.motion.typing), cx).child(cells.grid(typing))).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speed_slider_goes_there_and_back() {
        for (i, (name, speed)) in STOPS.iter().enumerate() {
            let share = i as f32 / 4.;
            assert_eq!(speed_at(share), *speed, "{name}");
            assert!((share_of(*speed) - share).abs() < 1e-4, "{name}");
        }
        assert_eq!((speed_at(-1.), speed_at(2.)), (0.25, 3.));
        assert_eq!((share_of(0.1), share_of(9.)), (0., 1.));
        // One press of an arrow key always gets somewhere.
        for i in 0..40 {
            assert!(speed_at((i + 1) as f32 * 0.025) > speed_at(i as f32 * 0.025), "{i}");
        }
    }

    #[test]
    fn numbers_of_a_curve_stay_within_reach() {
        assert_eq!(read_number(0, " 0,3 "), Some(0.3));
        assert_eq!(read_number(0, "7"), Some(1.));
        assert_eq!(read_number(1, "7"), Some(HIGH));
        assert_eq!(read_number(3, "-2"), Some(LOW));
        for bad in ["", "-", "x", "NaN", "inf"] {
            assert_eq!(read_number(1, bad), None, "{bad}");
        }
        for v in [0., 0.32, 1., -0.5, 0.1] {
            assert_eq!(read_number(1, &number(v)), Some(v));
        }
        assert_eq!(number(tidy(1, -0.001)), "0");
        for (name, c) in STARTS {
            assert!(c.iter().enumerate().all(|(i, v)| tidy(i, *v) == *v), "{name}");
        }
    }

    #[test]
    fn a_plot_reads_back_what_it_draws() {
        let plot = Plot { pad: 16., low: LOW, high: HIGH };
        let b = Bounds::new(point(px(40.), px(90.)), size(px(220.), px(220.)));
        let (t, v) = plot.back(b, plot.at(b, 0.34, 1.2));
        assert!((t - 0.34).abs() < 1e-4 && (v - 1.2).abs() < 1e-4);
        assert!(plot.at(b, 0., 1.).y < plot.at(b, 0., 0.).y, "up is further");
    }
}
