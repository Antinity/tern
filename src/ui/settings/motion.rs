//! The part of the studio about movement. Every choice shows itself instead of describing itself.

use gpui::{
    AnyElement, App, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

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

type Part = fn(&mut Motion) -> &mut Effect;

/// Where movement happens, what it means, and the side it enters from.
const PARTS: [(&str, &str, f32, Part); 8] = [
    ("Incoming messages", "A message someone sends you", -1., |m| &mut m.incoming),
    ("Outgoing messages", "A message you send", 1., |m| &mut m.outgoing),
    ("Opening a chat", "The conversation as you switch", 1., |m| &mut m.chat_open),
    ("Chat list", "Rows when a list appears", -1., |m| &mut m.chat_list),
    ("Menus and popovers", "Anything that opens beside a button", 1., |m| &mut m.popover),
    ("Side panels", "Chat info and message details", 1., |m| &mut m.panel),
    ("Photo viewer", "A picture opened large", 1., |m| &mut m.viewer),
    ("Reactions", "An emoji landing on a message", 1., |m| &mut m.reaction),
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
    } else {
        motion::enter(bubble, (id.clone(), played), effect, toward, 320, &look)
    };
    let (hover, ring) = (t.hover, t.accent);
    col()
        .id(ElementId::from(id))
        .items_center()
        .w(px(62.))
        .py(px(5.))
        .gap(px(3.))
        .rounded(px(9.))
        .border_1()
        .border_color(if on { t.accent } else { gpui::transparent_black() })
        .bg(if on { t.accent.opacity(0.1) } else { t.field })
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_color(ring))
        .when(!on, |el| el.hover(move |s| s.bg(hover)))
        .role(Role::RadioButton)
        .aria_selected(on)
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

fn typing_tile(style: TypingStyle, on: bool, cx: &App) -> AnyElement {
    let t = &cx.look().t;
    super::tile(("typing", style as usize), style.label(), on, cx)
        .w(px(96.))
        .child(
            div().h(px(34.)).flex().items_center().justify_center().child(
                div().px(px(10.)).py(px(4.)).rounded(px(12.)).bg(t.other).child(typing_dots(style, t.other_text2, ("typing-dots", style as usize), cx)),
            ),
        )
        .child(super::tile_label(style.label(), on, cx))
        .on_click(move |_, _, cx| change(cx, |s| s.appearance.motion.typing = style))
        .into_any_element()
}

pub fn section_card(window: &mut Window, cx: &mut App) -> AnyElement {
    let a = cx.settings().appearance.clone();
    let mut now = a.motion.clone();
    let still = cx.look().still;
    let note = if still {
        "Motion is reduced now, so the samples stand still. Point at an effect to play it when motion is on."
    } else {
        "Point at an effect to see it."
    };
    let mut card = section("Motion", cx).note(note);
    for (name, about, toward, part) in PARTS {
        let current = *part(&mut now);
        let tiles: Vec<_> = Effect::ALL
            .iter()
            .enumerate()
            .map(|(i, &e)| effect_tile(name, i, e, e == current, toward, part, window, cx))
            .collect();
        card = card.row(
            row()
                .flex_wrap()
                .px(px(14.))
                .py(px(9.))
                .gap_x(px(14.))
                .gap_y(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(170.))
                        .child(div().text_size(px(13.)).line_height(px(18.)).child(name))
                        .child(hint(about, cx)),
                )
                .child(row().gap(px(4.)).children(tiles)),
        );
    }
    let typing = TypingStyle::ALL.iter().map(|&s| typing_tile(s, s == a.motion.typing, cx)).collect::<Vec<_>>();
    let speed = a.motion.speed;
    let reduce = ReduceMotion::ALL.iter().position(|r| *r == a.motion.reduce).unwrap_or(0);
    card.row(super::studio::part_row("Someone is typing", "", super::looks::origin(&a, |a| a.motion.typing), cx).child(row().flex_wrap().gap(px(8.)).children(typing)))
        .row(setting(
            "Speed",
            "How quickly everything above plays",
            super::slider_with_value(
                slider("motion-speed", "Speed of motion", speed, 0.5..2., 0.1, |v, _, cx| change(cx, |s| s.appearance.motion.speed = v)),
                format!("{speed:.1}×"),
                cx,
            ),
            cx,
        ))
        .row(setting(
            "Reduce motion",
            "Nothing moves; things simply appear",
            segmented("motion-reduce", ReduceMotion::ALL.iter().map(|r| r.label()), reduce, |i, _, cx| {
                change(cx, |s| s.appearance.motion.reduce = ReduceMotion::ALL[i])
            }),
            cx,
        ))
        .into_any_element()
}
