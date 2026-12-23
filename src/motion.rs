//! One vocabulary of movement for the whole app.
//!
//! Nothing else decides how long something takes or how it settles: every animation asks the look for
//! its duration, curve or spring, so the speed and easing in the settings reach all of them.

use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, ElementId, IntoElement, Styled, px};

use crate::theme::{Easing, Effect, Look};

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
            Effect::None | Effect::Fade | Effect::Unfold => el.into_any_element(),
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
            Effect::Fade => el.opacity(out.clamp(0., 1.)),
            Effect::Rise => el.opacity(solid).relative().top(px(14. * (1. - out))),
            Effect::Slide => el.opacity(solid).relative().left(px(28. * toward * (1. - out))),
            Effect::Spring => el.opacity((t * 4.).min(1.)).relative().top(px(22. * (1. - overshoot(t)))),
            Effect::Unfold => el.opacity(solid).overflow_hidden().max_h(px(8. + 1400. * (out * out).max(0.))),
        }
    })
    .into_any_element()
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
    fn overshoot_starts_and_ends_exactly() {
        assert!(overshoot(0.).abs() < 1e-6);
        assert!((overshoot(1.) - 1.).abs() < 1e-6);
        assert!((0..100).any(|i| overshoot(i as f32 / 100.) > 1.01));
    }
}
