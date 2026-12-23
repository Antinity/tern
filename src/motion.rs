//! One vocabulary of movement for the whole app.

use std::time::Duration;

use gpui::{Animation, AnimationExt, AnyElement, ElementId, IntoElement, Styled, ease_out_quint, px};

use crate::theme::{Effect, Look};

impl Look {
    pub fn duration(&self, base_ms: u64) -> Duration {
        if self.still {
            return Duration::ZERO;
        }
        Duration::from_millis((base_ms as f32 / self.a.motion.speed.clamp(0.25, 4.0)) as u64)
    }

    /// Draws something part of the way in or out: `p` is 0 when it is away and 1 when it has arrived.
    pub fn place<E: IntoElement + Styled + 'static>(&self, el: E, effect: Effect, p: f32, toward: f32) -> AnyElement {
        if p >= 1. {
            return el.into_any_element();
        }
        let el = el.opacity(p);
        match effect {
            Effect::None | Effect::Fade | Effect::Unfold => el.into_any_element(),
            Effect::Rise => el.relative().top(px(8. * (1. - p))).into_any_element(),
            Effect::Slide => el.relative().left(px(20. * toward * (1. - p))).into_any_element(),
            Effect::Spring => el.relative().top(px(14. * (1. - overshoot(p)))).into_any_element(),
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
    let ms = if effect == Effect::Spring { ms * 2 } else { ms };
    let animation = Animation::new(look.duration(ms)).with_easing(move |t| t);
    el.with_animation(id, animation, move |el, t| {
        let out = ease_out_quint()(t);
        match effect {
            Effect::None => el,
            Effect::Fade => el.opacity(out),
            Effect::Rise => el.opacity(out).relative().top(px(14. * (1. - out))),
            Effect::Slide => el.opacity(out).relative().left(px(28. * toward * (1. - out))),
            Effect::Spring => el.opacity((t * 4.).min(1.)).relative().top(px(22. * (1. - overshoot(t)))),
            Effect::Unfold => el.opacity(out).overflow_hidden().max_h(px(8. + 1400. * out * out)),
        }
    })
    .into_any_element()
}

/// Repeating clock for loaders and typing dots; `None` when motion is reduced.
pub fn beat(ms: u64, look: &Look) -> Option<Animation> {
    (!look.still).then(|| Animation::new(look.duration(ms)).repeat().with_max_fps(40.))
}

#[cfg(test)]
mod tests {
    #[test]
    fn overshoot_starts_and_ends_exactly() {
        assert!(super::overshoot(0.).abs() < 1e-6);
        assert!((super::overshoot(1.) - 1.).abs() < 1e-6);
        assert!((0..100).any(|i| super::overshoot(i as f32 / 100.) > 1.01));
    }
}
