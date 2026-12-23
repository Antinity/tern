//! One vocabulary of movement for the whole app.
//!
//! Nothing else decides how long something takes or how it settles: every animation asks the look for
//! its duration, curve or spring, so the speed and easing in the settings reach all of them.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, BoxShadow, ContentMask, Corners, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, IntoElement, LayoutId, Pixels, Point, Styled, Window, point, px,
};
use gpui_renderer_d3d11::Glass;

use crate::theme::{Easing, Effect, Look};
use crate::ui::glass::HELD;

impl Easing {
    /// How far along something is at `t`, both from 0 to 1. Springs may pass 1 on the way.
    pub fn at(self, t: f32, custom: [f32; 4]) -> f32 {
        let t = t.clamp(0., 1.);
        if t == 0. || t == 1. {
            return t;
        }
        match self {
            // A critically damped spring: what iOS uses unless told otherwise.
            Easing::Apple => {
                let settle = |t: f32| 1. - (1. + 9. * t) * (-9. * t).exp();
                settle(t) / settle(1.)
            }
            Easing::Snappy => ring(t, 0.85, 8.5),
            Easing::Bouncy => ring(t, 0.62, 9.5),
            Easing::Soft => 1. - (1. - t).powi(5),
            Easing::Standard => bezier([0.2, 0., 0., 1.], t),
            Easing::EaseInOut => bezier([0.42, 0., 0.58, 1.], t),
            Easing::Linear => t,
            Easing::Custom => bezier(custom, t),
        }
    }

    /// Springs have a long, quiet tail; given the same time as a plain curve they would look rushed.
    fn stretch(self) -> f32 {
        match self {
            Easing::Apple => 1.6,
            Easing::Snappy => 1.45,
            Easing::Bouncy => 1.9,
            Easing::Standard => 1.35,
            _ => 1.,
        }
    }

    /// The damping of things that follow a moving target, such as the thumb of a switch.
    fn damping(self) -> f32 {
        match self {
            Easing::Snappy => 0.85,
            Easing::Bouncy => 0.62,
            _ => 1.,
        }
    }
}

/// An underdamped spring scaled to be at rest at `t = 1`.
fn ring(t: f32, damping: f32, speed: f32) -> f32 {
    let wave = speed * (1. - damping * damping).sqrt();
    let decay = speed * damping;
    let at = |t: f32| 1. - (-decay * t).exp() * ((wave * t).cos() + decay / wave * (wave * t).sin());
    // The last trace of the swing is spread over the whole way, so that it ends exactly at 1.
    at(t) + (1. - at(1.)) * t
}

/// `cubic-bezier(x1, y1, x2, y2)` as in CSS.
fn bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    let (x1, x2) = (x1.clamp(0., 1.), x2.clamp(0., 1.));
    let along = |a: f32, b: f32, s: f32| {
        let r = 1. - s;
        3. * r * r * s * a + 3. * r * s * s * b + s * s * s
    };
    // `x` rises steadily with `s`, so halving finds it; sixteen steps are finer than a pixel.
    let (mut low, mut high) = (0., 1.);
    for _ in 0..16 {
        let mid = (low + high) / 2.;
        if along(x1, x2, mid) < x { low = mid } else { high = mid }
    }
    along(y1, y2, (low + high) / 2.)
}

impl Look {
    /// How long something of `base_ms` takes at the chosen speed; nothing when motion is reduced.
    pub fn duration(&self, base_ms: u64) -> Duration {
        if self.still {
            return Duration::ZERO;
        }
        let m = &self.a.motion;
        Duration::from_millis((base_ms as f32 * m.easing.stretch() / m.speed.clamp(0.1, 5.)) as u64)
    }

    pub fn ease(&self, t: f32) -> f32 {
        self.a.motion.easing.at(t, self.a.motion.curve)
    }

    /// For a value that goes from one state to another once: a fade, a bar growing.
    pub fn transition(&self, base_ms: u64) -> gpui_base::Transition {
        let (easing, curve) = (self.a.motion.easing, self.a.motion.curve);
        gpui_base::Transition::new(self.duration(base_ms)).ease(move |t| easing.at(t, curve))
    }

    /// For a value whose target can change while it moves: thumbs, selections, panels.
    pub fn spring(&self, base_ms: u64) -> gpui_base::Spring {
        gpui_base::Spring::new(self.duration(base_ms)).with_damping(self.a.motion.easing.damping())
    }

    /// Draws something part of the way in or out: `p` is 0 when it is away and 1 when it has arrived.
    /// `toward` is the side it comes from: -1 left, 1 right.
    pub fn place<E: IntoElement + Styled + 'static>(&self, el: E, effect: Effect, p: f32, toward: f32) -> AnyElement {
        if p == 1. {
            return el.into_any_element();
        }
        // Half way there it is already solid: what one follows is the movement, not the fade.
        let el = el.opacity((p * 2.).clamp(0., 1.));
        match effect {
            Effect::None | Effect::Fade | Effect::Unfold | Effect::Grow => el.into_any_element(),
            Effect::Rise => el.relative().top(px(10. * (1. - p))).into_any_element(),
            Effect::Slide => el.relative().left(px(28. * toward * (1. - p))).into_any_element(),
            Effect::Spring => el.relative().top(px(18. * (1. - overshoot(p)))).into_any_element(),
        }
    }
}

/// A gentle overshoot that settles at 1; the shape of a spring with damping 0.6.
pub fn overshoot(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (-6.5 * t).exp() * (t * 9.0).cos() * (1. - t)
}

/// Plays `effect` once when `id` first appears. `toward` is the side it enters from: -1 left, 1 right.
pub fn enter<E>(el: E, id: impl Into<ElementId>, effect: Effect, toward: f32, ms: u64, look: &Look) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    if effect == Effect::None || look.still {
        return el.into_any_element();
    }
    let ms = if effect == Effect::Spring { ms * 3 / 2 } else { ms };
    let (easing, curve) = (look.a.motion.easing, look.a.motion.curve);
    el.with_animation(id, Animation::new(look.duration(ms)), move |el, t| {
        let out = easing.at(t, curve);
        let solid = (out * 2.).clamp(0., 1.);
        match effect {
            Effect::None => el,
            Effect::Fade | Effect::Grow => el.opacity(out.clamp(0., 1.)),
            Effect::Rise => el.opacity(solid).relative().top(px(14. * (1. - out))),
            Effect::Slide => el.opacity(solid).relative().left(px(28. * toward * (1. - out))),
            Effect::Spring => el.opacity((t * 4.).min(1.)).relative().top(px(22. * (1. - overshoot(t)))),
            Effect::Unfold => el.opacity(solid).overflow_hidden().max_h(px(8. + 1400. * (out * out).max(0.))),
        }
    })
    .into_any_element()
}

// ---- growing out of a place ---------------------------------------------------------------------

/// Part of the way from one place and size to another; a little beyond for an easing that overshoots.
pub fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, p: f32) -> Bounds<Pixels> {
    let mix = |a: Pixels, b: Pixels| a + (b - a) * p;
    Bounds::from_corners(
        point(mix(from.left(), to.left()), mix(from.top(), to.top())),
        point(mix(from.right(), to.right()), mix(from.bottom(), to.bottom())),
    )
}

/// How far what is in the frame has to move so that it stays with the frame: the spot nearest to where it
/// all began is the one that does not move.
fn held(from: Bounds<Pixels>, to: Bounds<Pixels>, now: Bounds<Pixels>) -> Point<Pixels> {
    let along = |at: Pixels, start: Pixels, length: Pixels| if length > px(0.) { ((at - start) / length).clamp(0., 1.) } else { 0.5 };
    let (x, y) = (along(from.center().x, to.left(), to.size.width), along(from.center().y, to.top(), to.size.height));
    point(
        now.left() + now.size.width * x - (to.left() + to.size.width * x),
        now.top() + now.size.height * y - (to.top() + to.size.height * y),
    )
}

/// What the card is drawn with while it is still growing.
#[derive(Clone, Copy)]
pub struct Frame {
    pub radius: f32,
    pub ground: Hsla,
    pub line: Hsla,
    /// What it is made of instead, when that is glass.
    pub pane: Option<Glass>,
}

/// Lets a card grow out of `from`, the place it was asked for, to its own place and size. `p` is 0 when it
/// is away and 1 when it has arrived. Without a place it comes out of its own middle.
///
/// The toolkit cannot draw a part of the window at another scale, so it is the frame that grows, with the
/// content laid out at full size and uncovered on the way.
pub fn grow(card: impl IntoElement, from: Option<Bounds<Pixels>>, p: f32, frame: Frame) -> Grow {
    Grow { card: card.into_any_element(), from, p, frame }
}

pub struct Grow {
    card: AnyElement,
    from: Option<Bounds<Pixels>>,
    p: f32,
    frame: Frame,
}

impl Element for Grow {
    type RequestLayoutState = ();
    type PrepaintState = Bounds<Pixels>;

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.card.request_layout(window, cx), ())
    }
    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, to: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Bounds<Pixels> {
        let from = self.from.unwrap_or_else(|| Bounds::new(to.center(), gpui::size(px(0.), px(0.))));
        let now = between(from, to, self.p);
        window.with_element_offset(held(from, to, now), |window| self.card.prepaint(window, cx));
        now
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), now: &mut Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let solid = (self.p * 3.).clamp(0., 1.);
        let round = px(self.frame.radius).min(now.size.width / 2.).min(now.size.height / 2.);
        let shadow = |drop: f32, blur: f32, dark: f32| BoxShadow {
            color: gpui::black().opacity(dark * solid),
            offset: point(px(0.), px(drop)),
            blur_radius: px(blur),
            spread_radius: px(0.),
            inset: false,
        };
        if let Some(pane) = self.frame.pane {
            pane.paint(*now, solid, window);
        } else {
            window.paint_drop_shadows(*now, Corners::all(round), &[shadow(8., 24., 0.14), shadow(2., 6., 0.1)]);
            let ground = self.frame.ground.opacity(self.frame.ground.a * solid);
            window.paint_quad(gpui::fill(*now, ground).corner_radii(round).border_widths(px(1.)).border_color(self.frame.line.opacity(self.frame.line.a * solid)));
        }
        // Far enough inside for the corners of the content, which is cut square, not to show in the round ones.
        let inside = now.inset(px(1.) + round * 0.3);
        if inside.size.width > px(0.) && inside.size.height > px(0.) {
            // The frame is the pane of glass, so the card must not lay its own over it.
            let before = HELD.replace(true);
            window.with_content_mask(Some(ContentMask { bounds: inside }), |window| self.card.paint(window, cx));
            HELD.set(before);
        }
    }
}

/// Repeating clock for loaders and typing dots; `None` when motion is reduced.
pub fn beat(ms: u64, look: &Look) -> Option<Animation> {
    let length = Duration::from_millis((ms as f32 / look.a.motion.speed.clamp(0.25, 4.)) as u64);
    (!look.still).then(|| Animation::new(length).repeat().with_max_fps(40.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_easing_starts_and_ends_exactly() {
        for &e in Easing::ALL {
            let at = |t| e.at(t, [0.32, 0.72, 0., 1.]);
            assert_eq!((at(0.), at(1.)), (0., 1.), "{e:?}");
            // No jump at the end: the last frame before it must already be there.
            assert!((at(0.985) - 1.).abs() < 0.02, "{e:?} jumps by {}", 1. - at(0.985));
            // And never a jump on the way.
            for i in 0..200 {
                let step = at((i + 1) as f32 / 200.) - at(i as f32 / 200.);
                assert!(step.abs() < 0.08, "{e:?} at {i}: {step}");
            }
        }
    }

    #[test]
    fn only_springs_overshoot() {
        let peak = |e: Easing| (0..=100).map(|i| e.at(i as f32 / 100., [0.3, 0.3, 0.6, 1.])).fold(0., f32::max);
        assert!(peak(Easing::Bouncy) > 1.05);
        assert!(peak(Easing::Snappy) > 1.001 && peak(Easing::Snappy) < 1.03);
        for e in [Easing::Apple, Easing::Soft, Easing::Standard, Easing::EaseInOut, Easing::Linear] {
            assert!(peak(e) <= 1.0001, "{e:?}");
        }
    }

    #[test]
    fn beziers_match_css() {
        assert!((bezier([0., 0., 1., 1.], 0.3) - 0.3).abs() < 1e-3);
        // The value browsers compute for `ease` at 0.5.
        assert!((bezier([0.25, 0.1, 0.25, 1.], 0.5) - 0.8024).abs() < 2e-3);
    }

    #[test]
    fn a_card_grows_from_its_button_and_its_content_stays_with_it() {
        let b = |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), gpui::size(px(w), px(h)));
        let (button, menu) = (b(100., 40., 32., 32.), b(100., 78., 210., 300.));
        assert_eq!((between(button, menu, 0.), between(button, menu, 1.)), (button, menu));
        // It arrives where it belongs, wherever it came from.
        for from in [button, b(900., 900., 0., 0.), b(150., 200., 0., 0.)] {
            assert_eq!(held(from, menu, menu), point(px(0.), px(0.)));
        }
        // Opened from a spot inside its own bounds, the content under that spot never moves.
        let inside = b(205., 228., 0., 0.);
        let moved = held(inside, menu, between(inside, menu, 0.3));
        assert!(f32::from(moved.x).abs() < 1e-3 && f32::from(moved.y).abs() < 1e-3, "{moved:?}");
        // From above, the top of the content comes down with the top of the frame.
        let half = between(button, menu, 0.5);
        assert_eq!(held(button, menu, half).y, half.top() - menu.top());
    }

    #[test]
    fn overshoot_starts_and_ends_exactly() {
        assert!(overshoot(0.).abs() < 1e-6);
        assert!((overshoot(1.) - 1.).abs() < 1e-6);
        assert!((0..100).any(|i| overshoot(i as f32 / 100.) > 1.01));
    }
}
