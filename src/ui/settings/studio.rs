//! Appearance: a live preview, whole styles to start from, and every part on its own.

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui::{
    AnyElement, App, Bounds, Context, Div, Focusable, Hsla, InteractiveElement, IntoElement, ObjectFit, ParentElement, PathBuilder, PathPromptOptions,
    Pixels, SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, canvas, div, img, point, prelude::FluentBuilder, px,
};

use super::looks;
use super::motion::{effects, typing_dots};
use super::{Cells, SettingsPane, entry, flush, room, slider_with_value, stepper, tile, tile_label};
use crate::motion;
use crate::settings::{ActiveSettings, change};
use crate::theme::*;
use crate::ui::chat::{self, wallpaper};
use crate::ui::glass::{self, Part};
use crate::ui::kit::*;
use crate::ui::nav::{self, Menu, Toast};
use crate::ui::{ZoomIn, ZoomOut, ZoomReset, keys, zoom};

/// Changes the appearance. Every control of the studio ends here.
pub(super) fn edit(cx: &mut App, f: impl FnOnce(&mut Appearance)) {
    change(cx, |s| f(&mut s.appearance))
}

/// Takes over a whole look and offers the old one back.
fn take_over(new: Appearance, said: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    let before = cx.settings().appearance.clone();
    if new == before {
        return;
    }
    edit(cx, |a| *a = new);
    let undo = Toast::new(said).icon("palette").lasts(Duration::from_secs(7)).action("Undo", move |_, cx| edit(cx, |a| *a = before.clone()));
    nav::toast(undo, window, cx);
}

/// A part of the look: its name, the app its current choice comes from, and its options below.
pub(super) fn part_row(label: &'static str, about: &'static str, from: Option<Style>, cx: &App) -> Div {
    titled(label, about, Some(tag(from, cx)), cx)
}
/// The same for what belongs to the person and not to a style.
pub(super) fn plain_row(label: &'static str, about: &'static str, cx: &App) -> Div {
    titled(label, about, None, cx)
}
fn titled(label: &'static str, about: &'static str, tag: Option<Div>, cx: &App) -> Div {
    col().px(px(14.)).pt(px(12.)).pb(px(8.)).gap(px(8.)).child(
        row()
            .gap(px(8.))
            .child(div().flex_none().text_size(px(13.)).line_height(px(18.)).child(label))
            .children(tag)
            .when(!about.is_empty(), |el| el.child(grow().child(hint(about, cx).text_right()))),
    )
}
fn tag(from: Option<Style>, cx: &App) -> Div {
    let t = &cx.look().t;
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(5.))
        .bg(t.field)
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(t.text2)
        .child(from.map_or("Custom", Style::label))
}
/// A part with a control at its end instead of tiles.
fn line(label: &'static str, about: &'static str, from: Option<Style>, control: impl IntoElement, cx: &App) -> Div {
    row()
        .flex_wrap()
        .min_h(px(46.))
        .px(px(14.))
        .py(px(9.))
        .gap_x(px(16.))
        .gap_y(px(8.))
        .child(
            div()
                .flex_1()
                .min_w(px(LABEL))
                .child(row().gap(px(8.)).child(div().text_size(px(13.)).line_height(px(18.)).child(label)).child(tag(from, cx)))
                .when(!about.is_empty(), |el| el.child(hint(about, cx))),
        )
        .child(control)
}

// ---- miniatures -----------------------------------------------------------------------------------

/// A message a few pixels high, with the outline the real one would have.
pub fn mini_bubble(look: &Look, own: bool, w: f32, h: f32) -> Div {
    let t = &look.t;
    let r = (look.a.radius * 0.6).min(h / 2.);
    let right = own && look.a.own_side == Side::Right;
    let base = div().flex_none().w(px(w)).h(px(h)).rounded(px(r));
    let base = match look.a.bubble {
        BubbleShape::Flat => {
            // Lines of text, with nothing around them.
            let ink = if own { t.accent_ink } else { t.text2 };
            return col()
                .flex_none()
                .w(px(w))
                .h(px(h))
                .justify_center()
                .gap(px(2.5))
                .child(div().w(px(w * 0.4)).h(px(2.5)).rounded(px(1.)).bg(ink))
                .child(div().w(px(w * 0.9)).h(px(2.5)).rounded(px(1.)).bg(t.text3));
        }
        BubbleShape::Outline => return base.border_1().border_color(if own { t.accent } else { t.text3 }),
        BubbleShape::TopTail | BubbleShape::Curl => base.relative().child(mini_tail(look, own, right, h)),
        BubbleShape::Notch if right => base.rounded_br(px(1.5)),
        BubbleShape::Notch => base.rounded_bl(px(1.5)),
        BubbleShape::Stack if right => base.rounded_tr(px(2.)).rounded_br(px(2.)),
        BubbleShape::Stack => base.rounded_tl(px(2.)).rounded_bl(px(2.)),
        BubbleShape::Round => base,
    };
    if own { base.bg(look.own_fill()) } else { base.bg(t.other) }
}

/// The tail of a miniature bubble, laid over the corner it grows out of.
fn mini_tail(look: &Look, own: bool, right: bool, h: f32) -> Div {
    const W: f32 = 12.;
    const H: f32 = 7.;
    const OUT: f32 = 3.5;
    let t = &look.t;
    let top = look.a.bubble == BubbleShape::TopTail;
    // The part of the bubble's own shading that is behind the tail.
    let shade = |at: f32| {
        let (a, b) = (gpui::Rgba::from(t.own), gpui::Rgba::from(t.own_to));
        let mix = |a: f32, b: f32| a + (b - a) * at.clamp(0., 1.);
        gpui::Rgba { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: 1. }
    };
    let from = if top { 0. } else { h - H };
    let ink: gpui::Background = match own {
        true if look.a.gradient => gpui::linear_gradient(180., gpui::linear_color_stop(shade(from / h), 0.), gpui::linear_color_stop(shade((from + H) / h), 1.)),
        true => t.own.into(),
        false => t.other.into(),
    };
    let paint = move |b: Bounds<Pixels>, _: (), window: &mut Window, _: &mut App| {
        // Drawn for the right; the left is its mirror.
        let at = |x: f32, y: f32| point(if right { b.left() + px(x) } else { b.right() - px(x) }, b.top() + px(y));
        let edge = W - OUT;
        let mut path = PathBuilder::fill();
        if top {
            path.move_to(at(0., 0.));
            path.line_to(at(W - 0.8, 0.));
            path.curve_to(at(W - 0.4, 1.), at(W + 0.4, 0.));
            path.line_to(at(edge, 5.));
            path.line_to(at(edge, H));
            path.line_to(at(0., H));
        } else {
            path.move_to(at(0., 0.));
            path.line_to(at(edge, 0.));
            path.cubic_bezier_to(at(W, H), at(edge, 5.), at(edge + 1., 7.));
            path.cubic_bezier_to(at(edge - 3., H - 1.8), at(W - 2., H + 0.2), at(edge - 1.4, H - 0.6));
            path.cubic_bezier_to(at(0., H), at(edge - 5., H - 0.4), at(2., H));
        }
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
    };
    let place = div().absolute().w(px(W)).h(px(H)).child(canvas(|_, _, _| {}, paint).size_full());
    let place = if top { place.top_0() } else { place.bottom_0() };
    if right { place.right(px(-OUT)) } else { place.left(px(-OUT)) }
}

/// One line of a miniature conversation, on the side it belongs to.
fn mini_line(look: &Look, own: bool, w: f32, h: f32) -> Div {
    let right = own && look.a.own_side == Side::Right;
    row().w_full().when(right, |el| el.justify_end()).child(mini_bubble(look, own, w, h))
}

/// A conversation in a frame of a fixed height: it fills the frame, and what does not fit is above it,
/// as in a chat that was just opened.
pub fn settled(chat: AnyElement) -> Div {
    col().size_full().justify_end().child(div().flex().flex_none().min_h_full().child(chat))
}

/// The chat background without its pattern.
pub(super) fn ground(look: &Look) -> gpui::Background {
    let t = &look.t;
    if look.a.wallpaper == Wallpaper::Gradient {
        gpui::linear_gradient(160., gpui::linear_color_stop(t.chat, 0.), gpui::linear_color_stop(t.chat_to, 1.))
    } else {
        t.chat.into()
    }
}

/// A whole conversation, small. What is in it goes with its height, 96 being the size of a style.
fn mini_chat(look: &Look, w: f32, h: f32) -> Div {
    let t = &look.t;
    let k = h / 96.;
    let strip = (w * 0.26).round();
    let face = |id: &str, on: bool| {
        row().gap(px(3. * k)).px(px(4. * k)).py(px(3. * k)).when(on, |el| el.bg(t.selected)).child(
            div().flex_none().size(px(9. * k)).rounded(look.avatar_radius(px(9. * k))).bg(look.person(id, t.sidebar).opacity(0.75)),
        ).child(div().h(px((2.5 * k).max(1.5))).flex_1().rounded(px(1.)).bg(t.text3.opacity(0.35)))
    };
    let line = |own: bool, share: f32| mini_line(look, own, w * share, 13. * k);
    row()
        .items_start()
        .w(px(w))
        .h(px(h))
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(t.line)
        .child(col().flex_none().w(px(strip)).h_full().pt(px(6. * k)).rounded_l(px(7.)).bg(t.sidebar).child(face("a", false)).child(face("b", true)).child(face("c", false)))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .h_full()
                .rounded_r(px(7.))
                .bg(ground(look))
                .justify_end()
                .p(px(7. * k))
                .gap(px(4. * k))
                .child(line(false, 0.36))
                .child(line(true, 0.42))
                .child(line(false, 0.26)),
        )
}

/// A small stage for drawn options, on the chat's own background.
fn stage(look: &Look, w: f32, h: f32) -> Div {
    col().w(px(w)).h(px(h)).rounded(px(7.)).overflow_hidden().border_1().border_color(look.t.line).bg(ground(look)).p(px(6.)).gap(px(4.)).justify_center()
}

/// A wallpaper at half its size, for a tile.
pub fn wallpaper_tile(kind: Wallpaper, look: &Look, image: Option<&str>, w: f32, h: f32) -> Div {
    let mut shown = look.clone();
    shown.a.wallpaper = kind;
    // Turned down to nothing in the conversation, a pattern can still be told from the others here.
    shown.a.wallpaper_strength = shown.a.wallpaper_strength.max(0.4);
    let t = &look.t;
    let base = div().relative().flex_none().w(px(w)).h(px(h)).rounded(px(7.)).overflow_hidden().border_1().border_color(t.line).bg(ground(&shown));
    match (kind, image) {
        (Wallpaper::Image, Some(path)) => base.child(img(std::path::PathBuf::from(path)).size_full().object_fit(ObjectFit::Cover)),
        (Wallpaper::Image, None) => base.child(div().size_full().flex().items_center().justify_center().child(icon("image", 20., t.text3))),
        _ => base.children(wallpaper::pattern(&shown, 0.5)),
    }
}

/// Four colours that tell a palette apart at a glance.
pub fn swatch(p: Palette, dark: bool, w: f32) -> Div {
    let a = Appearance { palette: p, accent: None, mode: if dark { Mode::Dark } else { Mode::Light }, ..Appearance::default() };
    let look = Look::resolve(&a, dark, true);
    let t = &look.t;
    div()
        .relative()
        .flex_none()
        .w(px(w))
        .h(px(44.))
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(t.line)
        .bg(t.chat)
        .child(div().absolute().left_0().top_0().w(px(14.)).h_full().rounded_l(px(7.)).bg(t.rail))
        .child(div().absolute().left(px(21.)).top(px(9.)).w(px((w - 26.) * 0.55)).h(px(10.)).rounded(px(5.)).bg(t.other))
        .child(div().absolute().right(px(7.)).bottom(px(9.)).w(px((w - 26.) * 0.6)).h(px(10.)).rounded(px(5.)).bg(t.own))
        .child(div().absolute().left(px(4.)).bottom(px(6.)).size(px(6.)).rounded(px(3.)).bg(t.accent))
}

fn bar(w: f32, color: Hsla) -> Div {
    div().flex_none().w(px(w)).h(px(3.)).rounded(px(1.5)).bg(color)
}

// ---- options, drawn ----------------------------------------------------------------------------------

/// The options of one part as tiles. `draw` pictures an option at the width it is given.
fn options<T: Copy + PartialEq + 'static>(
    id: &'static str,
    cells: Cells,
    all: &'static [T],
    now: T,
    label: fn(T) -> &'static str,
    draw: impl Fn(T, f32) -> AnyElement,
    set: fn(&mut Appearance, T),
    cx: &App,
) -> Div {
    let cells = cells.holding(all.len());
    cells.grid(all.iter().enumerate().map(|(i, &v)| {
        let on = v == now;
        tile((id, i), label(v), on, cx)
            .child(draw(v, cells.picture))
            .child(tile_label(label(v), on, cx))
            .on_click(move |_, _, cx| edit(cx, |a| set(a, v)))
            .into_any_element()
    }))
}

/// How high the pictures of options are.
pub const HIGH: f32 = 52.;

fn density_picture(d: Density, look: &Look, faces: bool, w: f32) -> AnyElement {
    let t = &look.t;
    let (n, gap) = match d {
        Density::Compact => (4, 2.),
        Density::Cozy => (3, 5.),
        Density::Roomy => (2, 10.),
    };
    stage(look, w, HIGH)
        .gap(px(gap))
        .when(faces, |el| el.bg(t.sidebar))
        .children((0..n).map(|i| {
            if faces {
                row().gap(px(4.)).child(div().size(px(7.)).rounded(look.avatar_radius(px(7.))).bg(t.text3)).child(bar(34., t.text3.opacity(0.4)))
            } else {
                mini_line(look, i % 2 == 1, 30. + 5. * (i % 3) as f32, 7.)
            }
        }))
        .into_any_element()
}

fn time_picture(v: TimePlace, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let bubble = || mini_bubble(look, true, 52., 20.);
    let stamp = |c: Hsla| div().text_size(px(8.)).line_height(px(10.)).text_color(c).child("9:41");
    let end = |el: Div| stage(look, w, HIGH).items_end().child(el);
    match v {
        TimePlace::Inside => end(bubble().flex().items_end().justify_end().px(px(4.)).pb(px(2.)).child(stamp(if look.a.bubble == BubbleShape::Outline || look.a.bubble == BubbleShape::Flat { t.text2 } else { t.own_text2 }))),
        TimePlace::Below => end(col().items_end().gap(px(2.)).child(bubble()).child(stamp(t.text2))),
        TimePlace::Hover => end(row().gap(px(4.)).child(stamp(t.text3)).child(bubble())),
    }
    .into_any_element()
}

fn ticks_picture(v: Ticks, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let sign = match v {
        Ticks::Checks => icon("checks-bold", 18., t.accent_ink).into_any_element(),
        Ticks::Circles => row().gap(px(1.)).child(icon("check-circle", 14., t.accent_ink)).child(icon("check-circle-fill", 14., t.accent_ink)).into_any_element(),
        Ticks::Words => div().text_size(px(11.)).font_weight(gpui::FontWeight::MEDIUM).text_color(t.accent_ink).child("Read").into_any_element(),
        Ticks::Hidden => icon("eye-slash", 16., t.text3).into_any_element(),
    };
    div().w(px(w)).h(px(HIGH)).rounded(px(7.)).bg(t.field).flex().items_center().justify_center().child(sign).into_any_element()
}

fn reactions_picture(v: ReactionPlace, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let mark = || {
        div().flex().items_center().justify_center().size(px(13.)).rounded(px(6.5)).bg(t.popover).border_1().border_color(t.line).child(icon("heart-fill", 7., t.danger))
    };
    let bubble = div().relative().child(mini_bubble(look, false, 50., 20.));
    let el = match v {
        ReactionPlace::Edge => bubble.child(div().absolute().left(px(8.)).bottom(px(-7.)).child(mark())),
        ReactionPlace::Corner => bubble.child(div().absolute().right(px(-5.)).top(px(-6.)).child(mark())),
        ReactionPlace::Row => col().gap(px(2.)).child(bubble).child(mark()),
    };
    stage(look, w, HIGH).child(row().child(el)).into_any_element()
}

fn avatars_picture(v: AvatarIn, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let face = |on: bool| div().flex_none().size(px(11.)).when(on, |el| el.rounded(look.avatar_radius(px(11.))).bg(look.person("maya", t.chat)));
    let (one, many) = match v {
        AvatarIn::Never => (false, false),
        AvatarIn::Groups => (false, true),
        AvatarIn::Always => (true, true),
    };
    let half = |glyph: &'static str, on: bool| {
        col().gap(px(4.)).items_center().child(icon(glyph, 11., t.text3)).child(row().gap(px(3.)).when(on, |el| el.child(face(true))).child(mini_bubble(look, false, 22., 11.)))
    };
    stage(look, w, HIGH).child(row().justify_around().child(half("user", one)).child(half("users-three", many))).into_any_element()
}

fn composer_picture(v: ComposerStyle, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let inside = |el: Div| el.flex().items_center().justify_between().px(px(6.)).child(bar(30., t.text3.opacity(0.5))).child(div().size(px(9.)).rounded(px(4.5)).bg(t.accent));
    let base = stage(look, w, HIGH).justify_end();
    match v {
        ComposerStyle::Capsule => base.child(inside(div().w_full().h(px(17.)).rounded(px(8.5)).bg(t.popover).border_1().border_color(t.line))),
        ComposerStyle::Boxed => base.child(inside(div().w_full().h(px(20.)).rounded(px(4.)).bg(t.popover).border_1().border_color(t.text3))),
        ComposerStyle::Flush => base.p(px(0.)).child(inside(div().w_full().h(px(18.)).bg(t.popover).border_t_1().border_color(t.line))),
    }
    .into_any_element()
}

/// A message field over two bubbles that can be seen through it, or not.
fn material_picture(v: Material, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let bubble = |left: f32, top: f32, width: f32, own: bool| {
        div().absolute().left(px(left)).top(px(top)).w(px(width)).h(px(17.)).rounded(px(6.)).bg(if own { t.accent } else { t.other })
    };
    // The real thing, only small.
    let mut of = look.clone();
    of.a.material = v;
    let field = div().absolute().left(px(6.)).right(px(6.)).bottom(px(6.)).h(px(20.)).child(glass::sheet(Part::Field, 10., &of));
    stage(look, w, HIGH)
        .relative()
        .child(bubble(10., 9., w * 0.42, false))
        .child(bubble(w * 0.48, 21., w * 0.4, true))
        .child(field.flex().items_center().px(px(7.)).child(bar(30., t.text3.opacity(0.6)).relative()))
        .into_any_element()
}

fn list_picture(v: ListStyle, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let line = |on: bool| {
        row()
            .h(px(13.))
            .px(px(5.))
            .gap(px(4.))
            .when(on, |el| el.bg(t.selected))
            .child(div().flex_none().size(px(8.)).rounded(look.avatar_radius(px(8.))).bg(t.text3))
            .child(bar(36., t.text3.opacity(0.45)))
    };
    let base = stage(look, w, HIGH).bg(t.sidebar).gap(px(1.));
    match v {
        ListStyle::Inset => base.child(line(false).rounded(px(4.))).child(line(true).rounded(px(4.))).child(line(false).rounded(px(4.))),
        ListStyle::Edge => base.p(px(0.)).children((0..3).map(|i| line(i == 1).h(px(16.)).when(i > 0, |el| el.border_t_1().border_color(t.line)))),
        ListStyle::Cards => base.gap(px(3.)).children((0..3).map(|i| line(i == 1).rounded(px(4.)).border_1().border_color(t.line))),
    }
    .into_any_element()
}

fn nav_picture(v: NavStyle, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let spot = |on: bool| div().flex_none().size(px(6.)).rounded(px(3.)).bg(if on { t.accent } else { t.text3 });
    let base = div().flex_none().w(px(w)).h(px(HIGH)).rounded(px(7.)).overflow_hidden().border_1().border_color(t.line).bg(t.sidebar).flex();
    match v {
        NavStyle::Rail => base.child(col().h_full().w(px(14.)).rounded_l(px(6.)).bg(t.rail).items_center().pt(px(8.)).gap(px(5.)).children([spot(true), spot(false), spot(false)])),
        NavStyle::Labels => base.child(col().h_full().w(px(38.)).rounded_l(px(6.)).bg(t.rail).pl(px(5.)).pt(px(8.)).gap(px(5.)).children(
            [true, false, false].map(|on| row().gap(px(3.)).child(spot(on)).child(bar(18., t.text3.opacity(0.5)))),
        )),
        NavStyle::Bottom => base.flex_col().justify_end().child(row().w(px(44.)).h(px(14.)).rounded_bl(px(6.)).bg(t.rail).justify_around().children([spot(true), spot(false), spot(false)])),
    }
    .into_any_element()
}

fn controls_picture(v: Controls, look: &Look, w: f32) -> AnyElement {
    let t = &look.t;
    let base = div().flex_none().w(px(w)).h(px(HIGH)).rounded(px(7.)).overflow_hidden().border_1().border_color(t.line).bg(t.sidebar).flex().px(px(7.)).pt(px(7.));
    match v {
        // The colours of the buttons themselves, the same in every palette.
        Controls::Mac => base.child(row().h(px(8.)).gap(px(4.)).children([0xff5f57, 0xfebc2e, 0x28c840].map(|c| div().size(px(8.)).rounded(px(4.)).bg(gpui::rgb(c))))),
        Controls::Windows => base.justify_end().child(row().h(px(10.)).gap(px(8.)).children(["minus", "square", "x"].map(|n| icon(n, 10., t.text2)))),
    }
    .into_any_element()
}

fn face_picture(v: AvatarShape, look: &Look, w: f32) -> AnyElement {
    let mut l = look.clone();
    l.a.avatar_shape = v;
    let ink = l.person("maya", l.t.sidebar);
    let face = div()
        .size(px(36.))
        .rounded(l.avatar_radius(px(36.)))
        .bg(ink.opacity(0.24))
        .flex()
        .items_center()
        .justify_center()
        .child(icon("user-fill", 18., ink));
    div().w(px(w)).h(px(HIGH)).rounded(px(7.)).bg(l.t.field).flex().items_center().justify_center().child(face).into_any_element()
}

// ---- the page -------------------------------------------------------------------------------------------

impl SettingsPane {
    pub(super) fn studio(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let room = room(window, cx);
        // One set of columns for the whole page, so that the tiles of all parts stand below each other.
        let cells = Cells::fit(room, 100.);
        vec![
            self.preview(cx),
            self.styles(room, cx),
            self.colours(cells, cx),
            bubbles(cells, cx),
            details(cells, cx),
            self.emoji_section(room, cx),
            background(cells, cx),
            layout(cells, cx),
            self.easing(room, window, cx),
            effects(room, window, cx),
            self.saved(cx),
            super::icon::app_icon(cells, cx),
        ]
    }

    fn preview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let mode = Mode::ALL.iter().position(|m| *m == look.a.mode).unwrap_or(0);
        let (round, step) = self.replay;
        let chat = chat::preview(&look, cx);
        let chat = motion::enter(settled(chat), ("preview", round), if round == 0 { Effect::None } else { look.a.motion.chat_open }, 1., 240, &look);
        col()
            .gap(px(10.))
            .child(
                div()
                    .relative()
                    .h(px(372.))
                    .w_full()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(t.line)
                    .bg(ground(&look))
                    .child(chat)
                    .when_some(step, |el, step| el.child(replay_stage(&look, round, step, cx))),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(segmented("mode", Mode::ALL.iter().map(|m| m.label()), mode, |i, _, cx| edit(cx, |a| a.mode = Mode::ALL[i])).label("Light or dark"))
                    .child(div().flex_1())
                    .child(
                        button("replay", "Replay motion")
                            .icon("play")
                            .disabled(step.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.replay_motion(window, cx))),
                    ),
            )
            .into_any_element()
    }

    /// Someone types, their message arrives, an answer goes out, and a reaction lands on it.
    fn replay_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.look().still {
            nav::toast(Toast::new("Motion is reduced, so there is nothing to replay").icon("person-simple-run"), window, cx);
            return;
        }
        self.replay = (self.replay.0 + 1, Some(0));
        cx.notify();
        let speed = cx.look().a.motion.speed.clamp(0.25, 4.);
        cx.spawn(async move |this, cx| {
            for (step, ms) in [(Some(1), 1100.), (Some(2), 900.), (Some(3), 800.), (None, 1700.)] {
                cx.background_executor().timer(Duration::from_millis((ms / speed) as u64)).await;
                let alive = this.update(cx, |this, cx| {
                    this.replay.1 = step;
                    cx.notify()
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn styles(&self, room: f32, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let active = looks::active_style(&look.a);
        let cells = Cells::of(room, 3);
        let high = (cells.picture * 0.62).min(96.);
        let cards = Style::ALL.iter().enumerate().map(|(i, &style)| {
            let on = active == Some(style);
            let a = looks::keep_personal(style.appearance(), &look.a);
            let small = Look::resolve(&a, look.dark, true);
            tile(("style", i), style.label(), on, cx)
                .child(mini_chat(&small, cells.picture, high))
                .child(tile_label(style.label(), on, cx))
                .on_click(move |_, window, cx| take_over(a.clone(), format!("{} style", style.label()), window, cx))
                .into_any_element()
        });
        section("Start from a style", cx)
            .row(
                col()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(12.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap_x(px(16.))
                            .gap_y(px(8.))
                            .child(div().flex_1().min_w(px(200.)).child(hint("Everything below can then be changed on its own. Light or dark, text size, window buttons, emoji and movement stay as they are.", cx)))
                            .child(button("surprise", "Surprise me").icon("shuffle").on_click(|_, window, cx| {
                                let now = cx.settings().appearance.clone();
                                take_over(looks::surprise(rand::random(), &now), "A new mix", window, cx)
                            })),
                    )
                    .child(cells.grid(cards)),
            )
            .into_any_element()
    }

    fn colours(&self, cells: Cells, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let a = &look.a;
        let cells = cells.holding(Palette::ALL.len());
        let own = Look::resolve(&Appearance { accent: None, ..a.clone() }, look.dark, true).t.accent;
        let palettes = Palette::ALL.iter().enumerate().map(|(i, &p)| {
            let on = p == a.palette;
            tile(("palette", i), p.label(), on, cx)
                .child(swatch(p, look.dark, cells.picture))
                .child(tile_label(p.label(), on, cx))
                .on_click(move |_, _, cx| edit(cx, |a| a.palette = p))
                .into_any_element()
        });
        let typed = Self::text(&self.fields.accent, cx);
        let bad = !typed.is_empty() && looks::parse_hex(&typed).is_none();
        section("Colours", cx)
            .row(part_row("Palette", "", looks::origin(a, |a| a.palette), cx).child(cells.grid(palettes)))
            .row(
                part_row("Accent", "Also colours your own messages", if a.accent.is_none() { looks::origin(a, |a| a.palette) } else { None }, cx).child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(row().flex_wrap().min_w_0().ml(px(-4.)).gap(px(3.)).children(accents(a.accent, ("From the palette", own), cx, |v, _, cx| edit(cx, |a| a.accent = v))))
                        .child(div().flex_1())
                        // The field and its button stay together, whatever is beside them.
                        .child(
                            row()
                                .flex_none()
                                .gap(px(8.))
                                .child(div().w(px(108.)).child(entry(&self.fields.accent, Some("hash"), cx)))
                                .child(button("hex", "Use").disabled(looks::parse_hex(&typed).is_none()).on_click(cx.listener(|this, _, window, cx| this.apply_hex(window, cx)))),
                        ),
                )
                .when(bad, |el| el.child(hint("A colour is three or six of 0 to 9 and A to F, like 1DAA61.", cx).text_color(look.t.danger))),
            )
            .into_any_element()
    }

    pub(super) fn apply_hex(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(v) = looks::parse_hex(&Self::text(&self.fields.accent, cx)) {
            cx.defer(move |cx| edit(cx, |a| a.accent = Some(v)));
        }
    }

    // ---- saved looks ------------------------------------------------------------------------------

    fn saved(&self, cx: &mut Context<Self>) -> AnyElement {
        let look = cx.look().clone();
        let saved = cx.settings().looks.clone();
        let name = Self::text(&self.fields.look, cx);
        let known = looks::find(&name, &saved).is_some();
        let mut card = section("Your looks", cx)
            .note("Light or dark, text size, window buttons, emoji and movement stay as they are. Exported, a look is a small file others can import; a picture used as wallpaper is not in it.");
        for (i, (label, a)) in saved.iter().enumerate() {
            // What applying it would give, which is also what its picture shows.
            let mixed = looks::keep_personal(a.clone(), &look.a);
            let on = mixed == look.a;
            let small = Look::resolve(&mixed, look.dark, true);
            let line = row().flex_wrap().px(px(14.)).py(px(9.)).gap(px(12.)).child(mini_chat(&small, 96., 60.));
            if self.renaming.as_ref() == Some(label) {
                let new = self.new_name(cx);
                let taken = new.as_ref().is_some_and(|new| looks::find(new, &saved).is_some_and(|other| other != i));
                let why = taken.then(|| hint("Another look has this name.", cx).text_color(look.t.danger).pt(px(4.)));
                card = card.row(
                    line.child(div().flex_1().min_w(px(150.)).child(entry(&self.fields.rename, None, cx)).children(why))
                        .child(button("rename", "Rename").primary().disabled(taken || new.is_none()).on_click(cx.listener(|this, _, window, cx| this.rename_look(window, cx))))
                        .child(button("keep-name", "Cancel").on_click(cx.listener(|this, _, window, cx| {
                            this.escape(window, cx);
                        }))),
                );
                continue;
            }
            let said = format!("{label} applied");
            let (view, label, a) = (cx.weak_entity(), label.clone(), a.clone());
            let more = {
                let label = label.clone();
                move |at: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
                    let (view, new, update, delete, name, a) = (view.clone(), label.clone(), label.clone(), label.clone(), label.clone(), a.clone());
                    let menu = Menu::new()
                        .item("pencil-simple", "Rename…", move |window, cx| {
                            view.update(cx, |this, cx| this.start_renaming(new.clone(), window, cx)).ok();
                        })
                        .item("arrow-clockwise", "Update to the current look", move |window, cx| update_look(&update, window, cx))
                        .disabled(on)
                        .item("export", "Export to a file…", move |window, cx| export_look(name.clone(), a.clone(), window, cx))
                        .line()
                        .item("trash", "Delete", move |window, cx| delete_look(delete.clone(), window, cx))
                        .danger();
                    nav::menu(menu, at, window, cx)
                }
            };
            card = card.row(
                line.child(grow().child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(label))).when(on, |el| el.child(hint("In use", cx))))
                    .child(button(("apply", i), "Apply").disabled(on).on_click(move |_, window, cx| take_over(mixed.clone(), said.clone(), window, cx)))
                    .child(flush(icon_button(("look-menu", i), "dots-three-vertical", "Rename, update, export or delete").on_open(more))),
            );
        }
        if saved.is_empty() {
            card = card.row(row().px(px(14.)).py(px(12.)).gap(px(10.)).child(icon("swatches", 18., look.t.text3)).child(grow().child(hint("Nothing saved yet. Mix something you like, give it a name and keep it.", cx))));
        }
        card.row(
            row()
                .flex_wrap()
                .px(px(14.))
                .py(px(10.))
                .gap(px(8.))
                .child(div().flex_1().min_w(px(160.)).child(entry(&self.fields.look, None, cx)))
                .child(button("save-look", if known { "Replace" } else { "Save current look" }).primary().disabled(name.is_empty()).on_click(cx.listener(|this, _, window, cx| this.save_look(window, cx))))
                .child(button("import-look", "Import…").icon("download-simple").on_click(import_look)),
        )
        .into_any_element()
    }

    pub(super) fn save_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name: String = Self::text(&self.fields.look, cx).chars().take(looks::NAME_LIMIT).collect();
        if name.is_empty() {
            return;
        }
        self.fields.look.update(cx, |s, cx| s.set_value("", window, cx));
        window.defer(cx, move |window, cx| match looks::find(&name, &cx.settings().looks) {
            Some(_) => update_look(&name, window, cx),
            None => {
                let said = Toast::new(format!("Saved as {name}")).icon("swatches");
                change(cx, |s| s.looks.push((name, s.appearance.clone())));
                nav::toast(said, window, cx)
            }
        });
    }

    fn start_renaming(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.fields.rename.update(cx, |f, cx| {
            f.set_value(name.clone(), window, cx);
            f.set_selected_range(0..name.len(), cx)
        });
        self.fields.rename.read(cx).focus_handle(cx).focus(window, cx);
        self.renaming = Some(name);
        cx.notify()
    }
    fn new_name(&self, cx: &App) -> Option<String> {
        let name: String = Self::text(&self.fields.rename, cx).chars().take(looks::NAME_LIMIT).collect();
        (!name.is_empty()).then_some(name)
    }
    pub(super) fn rename_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(old), Some(new)) = (self.renaming.clone(), self.new_name(cx)) else { return };
        let saved = &cx.settings().looks;
        let at = saved.iter().position(|(n, _)| *n == old);
        // A name another look has stays in the field to be changed.
        if looks::find(&new, saved).is_some_and(|other| Some(other) != at) {
            return;
        }
        self.escape(window, cx);
        cx.defer(move |cx| {
            change(cx, |s| {
                if let Some(look) = at.and_then(|i| s.looks.get_mut(i)) {
                    look.0 = new
                }
            })
        });
    }
}

/// The accents, with none first: what it is called and which colour is there then. Used here and for
/// single chats.
pub fn accents(now: Option<u32>, none: (&'static str, Hsla), cx: &App, set: impl Fn(Option<u32>, &mut Window, &mut App) + 'static) -> Vec<AnyElement> {
    let look = cx.look();
    let set = Rc::new(set);
    let (nothing, own) = none;
    let custom = now.filter(|v| !ACCENTS.iter().any(|(_, a)| a == v));
    let choices = std::iter::once((nothing, None))
        .chain(ACCENTS.iter().map(|(name, v)| (*name, Some(*v))))
        .chain(custom.map(|v| ("Your colour", Some(v))));
    choices
        .enumerate()
        .map(|(i, (name, value))| {
            let color: Hsla = value.map_or(own, |v| gpui::rgb(v).into());
            let on = value == now;
            let set = set.clone();
            let ring = look.t.text;
            div()
                .id(("accent", i))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(30.))
                .rounded(px(15.))
                .border_2()
                .border_color(if on { color } else { gpui::transparent_black() })
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring))
                .role(gpui::Role::RadioButton)
                .aria_toggled(on.into())
                .aria_label(name)
                .tooltip(tip(name, None))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.))
                        .rounded(px(11.))
                        .bg(color)
                        .when(value.is_none(), |el| el.child(icon("palette", 13., ink_on(color)))),
                )
                .on_click(move |_, window, cx| set(value, window, cx))
                .into_any_element()
        })
        .collect()
}

fn replay_stage(look: &Look, round: usize, step: u8, cx: &App) -> AnyElement {
    let t = &look.t;
    let m = &look.a.motion;
    let right = look.a.own_side == Side::Right;
    let bubble = |own: bool, text: &'static str| {
        let radius = px(look.a.radius);
        let flat = look.a.bubble == BubbleShape::Flat;
        let ink = if own && !flat { t.own_text } else { t.other_text };
        let el = div().px(px(12.)).py(px(7.)).rounded(radius).text_size(px(look.a.text_size)).line_height(px(look.a.text_size * 1.4)).text_color(ink).child(text);
        match (flat, own) {
            (true, _) => el,
            (_, true) => el.bg(look.own_fill()),
            _ => el.bg(t.other),
        }
    };
    let react = || div().flex().items_center().justify_center().size(px(22.)).rounded(px(11.)).bg(t.popover).border_1().border_color(t.line).child(icon("heart-fill", 12., t.danger));
    let typing = div().px(px(12.)).py(px(8.)).rounded(px(14.)).bg(t.other).child(typing_dots(m.typing, t.other_text2, ("replay-typing", round), cx));
    motion::enter(
        col()
            .absolute()
            .inset_0()
            .bg(ground(look))
            .p(px(20.))
            .gap(px(8.))
            .justify_end()
            .when(step == 0, |el| el.child(row().child(typing)))
            .when(step >= 1, |el| el.child(row().child(motion::enter(bubble(false, "Shall we take the early train?"), ("replay-in", round), m.incoming, -1., 220, look))))
            .when(step >= 2, |el| {
                el.child(row().when(right, |el| el.justify_end()).child(
                    row()
                        .gap(px(6.))
                        .when(step >= 3, |el| el.child(motion::enter(react(), ("replay-react", round), m.reaction, 1., 220, look)))
                        .child(motion::enter(bubble(true, "Yes, I will bring coffee"), ("replay-out", round), m.outgoing, 1., 220, look)),
                ))
            }),
        ("replay", round),
        Effect::Fade,
        1.,
        120,
        look,
    )
}

fn bubbles(cells: Cells, cx: &App) -> AnyElement {
    let look = cx.look().clone();
    let a = look.a.clone();
    let shapes = options(
        "shape",
        cells,
        BubbleShape::ALL,
        a.bubble,
        BubbleShape::label,
        |v, w| {
            let mut l = look.clone();
            (l.a.bubble, l.a.radius) = (v, 14.);
            stage(&l, w, HIGH).child(mini_line(&l, false, w * 0.48, 14.)).child(mini_line(&l, true, w * 0.54, 14.)).into_any_element()
        },
        |a, v| a.bubble = v,
        cx,
    );
    let side = Side::ALL.iter().position(|s| *s == a.own_side).unwrap_or(0);
    let density = options("density", cells, Density::ALL, a.density, Density::label, |v, w| density_picture(v, &look, false, w), |a, v| a.density = v, cx);
    let drawn = !matches!(a.bubble, BubbleShape::Flat | BubbleShape::Outline);
    section("Bubbles", cx)
        .row(part_row("Bubble shape", "", looks::origin(&a, |a| a.bubble), cx).child(shapes))
        .row(line("My messages", "The side your own messages are on", looks::origin(&a, |a| a.own_side), segmented("side", ["Left", "Right"], side, |i, _, cx| edit(cx, |a| a.own_side = Side::ALL[i])).label("The side of my messages"), cx))
        .row(line(
            "Gradient",
            if drawn { "Your bubbles shade from top to bottom" } else { "Only shows on filled bubbles" },
            looks::origin(&a, |a| a.gradient),
            switch("gradient", "Gradient", a.gradient, |on, _, cx| edit(cx, |a| a.gradient = on)),
            cx,
        ))
        .row(line(
            "Corner radius",
            "",
            looks::origin(&a, |a| a.radius),
            slider_with_value(slider("radius", "Corner radius", a.radius, 0.0..22., 1., |v, _, cx| edit(cx, |a| a.radius = v)), format!("{:.0} px", a.radius), cx),
            cx,
        ))
        .row(line(
            "Bubble width",
            "The widest a message gets",
            looks::origin(&a, |a| a.width),
            slider_with_value(slider("width", "Bubble width", a.width, 0.45..0.95, 0.01, |v, _, cx| edit(cx, |a| a.width = v)), format!("{:.0} %", a.width * 100.), cx),
            cx,
        ))
        .row(part_row("Message spacing", "", looks::origin(&a, |a| a.density), cx).child(density))
        .into_any_element()
}

fn details(cells: Cells, cx: &App) -> AnyElement {
    let look = cx.look().clone();
    let a = look.a.clone();
    section("Messages", cx)
        .row(setting(
            "Text size",
            "Of messages. Interface size, below, makes everything larger",
            slider_with_value(slider("text", "Text size", a.text_size, 11.0..22., 1., |v, _, cx| edit(cx, |a| a.text_size = v)), format!("{:.0} px", a.text_size), cx),
            cx,
        ))
        .row(part_row("Avatar shape", "", looks::origin(&a, |a| a.avatar_shape), cx).child(options("face", cells, AvatarShape::ALL, a.avatar_shape, AvatarShape::label, |v, w| face_picture(v, &look, w), |a, v| a.avatar_shape = v, cx)))
        .row(part_row("Avatars in chats", "One person, and a group", looks::origin(&a, |a| a.avatars), cx).child(options("avatars", cells, AvatarIn::ALL, a.avatars, AvatarIn::label, |v, w| avatars_picture(v, &look, w), |a, v| a.avatars = v, cx)))
        .row(part_row("Time", "", looks::origin(&a, |a| a.time), cx).child(options("time", cells, TimePlace::ALL, a.time, TimePlace::label, |v, w| time_picture(v, &look, w), |a, v| a.time = v, cx)))
        .row(part_row("Ticks", "", looks::origin(&a, |a| a.ticks), cx).child(options("ticks", cells, Ticks::ALL, a.ticks, Ticks::label, |v, w| ticks_picture(v, &look, w), |a, v| a.ticks = v, cx)))
        .row(part_row("Reactions", "", looks::origin(&a, |a| a.reactions), cx).child(options("reactions", cells, ReactionPlace::ALL, a.reactions, ReactionPlace::label, |v, w| reactions_picture(v, &look, w), |a, v| a.reactions = v, cx)))
        .row(line("Coloured names", "In groups everyone's name has its own colour", looks::origin(&a, |a| a.coloured_names), switch("names", "Coloured names", a.coloured_names, |on, _, cx| edit(cx, |a| a.coloured_names = on)), cx))
        .row(line("Big emoji", "Messages of only a few emoji are shown large", looks::origin(&a, |a| a.big_emoji), switch("big-emoji", "Big emoji", a.big_emoji, |on, _, cx| edit(cx, |a| a.big_emoji = on)), cx))
        .into_any_element()
}

fn background(cells: Cells, cx: &App) -> AnyElement {
    let look = cx.look().clone();
    let a = look.a.clone();
    let cells = cells.holding(Wallpaper::ALL.len());
    let papers = Wallpaper::ALL.iter().enumerate().map(|(i, &w)| {
        let on = w == a.wallpaper;
        tile(("wallpaper", i), w.label(), on, cx)
            .child(wallpaper_tile(w, &look, a.wallpaper_image.as_deref(), cells.picture, HIGH))
            .child(tile_label(w.label(), on, cx))
            .on_click(move |_, window, cx| match (w, cx.settings().appearance.wallpaper_image.is_some()) {
                (Wallpaper::Image, false) => choose_picture(window, cx),
                _ => edit(cx, |a| a.wallpaper = w),
            })
            .into_any_element()
    });
    let patterned = !matches!(a.wallpaper, Wallpaper::Plain);
    section("Wallpaper", cx)
        .row(
            part_row("Wallpaper", "", looks::origin(&a, |a| a.wallpaper), cx).child(cells.grid(papers)).when(a.wallpaper == Wallpaper::Image, |el| {
                el.child(row().child(button("picture", "Choose another picture…").small().icon("image").on_click(|_, window, cx| choose_picture(window, cx))))
            }),
        )
        .row(line(
            "Wallpaper strength",
            if patterned { "" } else { "A plain background has nothing to strengthen" },
            looks::origin(&a, |a| a.wallpaper_strength),
            slider_with_value(slider("strength", "Wallpaper strength", a.wallpaper_strength, 0.0..1., 0.05, |v, _, cx| edit(cx, |a| a.wallpaper_strength = v)), format!("{:.0} %", a.wallpaper_strength * 100.), cx),
            cx,
        ))
        .into_any_element()
}

fn layout(cells: Cells, cx: &App) -> AnyElement {
    let look = cx.look().clone();
    let a = look.a.clone();
    let size = cx.settings().zoom;
    let zooming = [(keys::of::<ZoomIn>(cx), "larger"), (keys::of::<ZoomOut>(cx), "smaller"), (keys::of::<ZoomReset>(cx), "the normal size")];
    let zooming: Vec<_> = zooming.iter().filter(|(keys, _)| !keys.is_empty()).map(|(keys, what)| format!("{keys} for {what}")).collect();
    section("Layout", cx)
        .row(setting(
            "Interface size",
            zooming.join(", "),
            stepper("zoom", "Interface size", ["smaller", "larger"], format!("{:.0} %", size * 100.), zoom::by, cx),
            cx,
        ))
        .row(part_row("Composer", "", looks::origin(&a, |a| a.composer), cx).child(options("composer", cells, ComposerStyle::ALL, a.composer, ComposerStyle::label, |v, w| composer_picture(v, &look, w), |a, v| a.composer = v, cx)))
        .row(plain_row("Surface", if PLAIN.load(Ordering::Relaxed) { "Stays solid on this computer, which draws without a graphics card" } else { "What menus, dialogs, the message field and everything else that floats are made of" }, cx).child(options("material", cells, Material::ALL, a.material, Material::label, |v, w| material_picture(v, &look, w), |a, v| a.material = v, cx)))
        .when(a.material == Material::Liquid, |el| {
            el.row(setting(
                "Clarity",
                "How much can be seen through the glass",
                slider_with_value(slider("clarity", "Clarity", a.clarity, 0.0..1., 0.05, |v, _, cx| edit(cx, |a| a.clarity = v)), format!("{:.0}%", a.clarity * 100.), cx),
                cx,
            ))
        })
        .row(part_row("Chat list", "", looks::origin(&a, |a| a.list), cx).child(options("list", cells, ListStyle::ALL, a.list, ListStyle::label, |v, w| list_picture(v, &look, w), |a, v| a.list = v, cx)))
        .row(part_row("Chat list spacing", "", looks::origin(&a, |a| a.list_density), cx).child(options("list-density", cells, Density::ALL, a.list_density, Density::label, |v, w| density_picture(v, &look, true, w), |a, v| a.list_density = v, cx)))
        .row(part_row("Navigation", "", looks::origin(&a, |a| a.nav), cx).child(options("nav", cells, NavStyle::ALL, a.nav, NavStyle::label, |v, w| nav_picture(v, &look, w), |a, v| a.nav = v, cx)))
        .row(plain_row("Window buttons", "", cx).child(options("controls", cells, Controls::ALL, a.controls, Controls::label, |v, w| controls_picture(v, &look, w), |a, v| a.controls = v, cx)))
        .into_any_element()
}

// ---- files ------------------------------------------------------------------------------------------

/// Asks for a picture and hands over its path.
pub fn pick_picture(then: impl FnOnce(String, &mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
    let asked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose picture".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let probe = path.clone();
            let fine = cx.background_executor().spawn(async move { image::image_dimensions(&probe).is_ok() }).await;
            cx.update(|window, cx| {
                if fine {
                    then(path.to_string_lossy().into_owned(), window, cx)
                } else {
                    nav::toast(Toast::error("That file is not a picture Tern can show. Try a JPEG, PNG or WebP."), window, cx)
                }
            })
            .ok();
        })
        .detach();
}

fn choose_picture(window: &mut Window, cx: &mut App) {
    let set = |path: String, _: &mut Window, cx: &mut App| edit(cx, |a| (a.wallpaper, a.wallpaper_image) = (Wallpaper::Image, Some(path)));
    pick_picture(set, window, cx)
}

/// Puts the look in use in the place of a saved one.
fn update_look(name: &str, window: &mut Window, cx: &mut App) {
    let before = cx.settings().looks.clone();
    let Some(at) = looks::find(name, &before) else { return };
    change(cx, |s| s.looks[at].1 = s.appearance.clone());
    let said = Toast::new(format!("{} updated", before[at].0)).icon("swatches").lasts(Duration::from_secs(7));
    nav::toast(said.action("Undo", move |_, cx| change(cx, |s| s.looks = before.clone())), window, cx);
}

fn delete_look(name: String, window: &mut Window, cx: &mut App) {
    let before = cx.settings().looks.clone();
    change(cx, |s| s.looks.retain(|(n, _)| *n != name));
    nav::toast(Toast::new(format!("{name} deleted")).icon("trash").action("Undo", move |_, cx| change(cx, |s| s.looks = before.clone())), window, cx);
}

/// A name Windows accepts for a file.
pub fn file_name(text: &str) -> String {
    let clean: String = text.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.trim_matches('.').chars().take(80).collect();
    if clean.is_empty() { "Tern".into() } else { clean }
}

/// Where exports are offered to go.
pub fn documents() -> std::path::PathBuf {
    directories::UserDirs::new().and_then(|d| d.document_dir().map(Into::into)).unwrap_or_default()
}

fn export_look(name: String, a: Appearance, window: &mut Window, cx: &mut App) {
    let asked = cx.prompt_for_new_path(&documents(), Some(&format!("{}.tern-look.json", file_name(&name))));
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let to = path.clone();
            let done = cx.background_executor().spawn(async move { anyhow::Ok(std::fs::write(&to, looks::write_look(&name, &a)?)?) }).await;
            cx.update(|window, cx| match done {
                Ok(()) => nav::toast(Toast::new("Look exported").icon("export").action("Show in folder", move |_, cx| cx.reveal_path(&path)), window, cx),
                Err(error) => nav::toast(Toast::error(format!("The look could not be saved: {error}")), window, cx),
            })
            .ok();
        })
        .detach();
}

fn import_look(_: &gpui::ClickEvent, window: &mut Window, cx: &mut App) {
    let asked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import look".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let read = cx
                .background_executor()
                .spawn(async move {
                    // A look is about a kilobyte; anything huge is some other file.
                    let small = std::fs::metadata(&path).is_ok_and(|m| m.len() < 1_000_000);
                    let text = if small { std::fs::read_to_string(&path).unwrap_or_default() } else { String::new() };
                    looks::read_look(&text)
                })
                .await;
            cx.update(|window, cx| match read {
                Ok((name, a)) => {
                    let name = looks::free_name(&name, &cx.settings().looks);
                    let a = looks::keep_personal(a, &cx.settings().appearance);
                    change(cx, |s| s.looks.push((name.clone(), a.clone())));
                    take_over(a, format!("{name} imported and applied"), window, cx)
                }
                Err(sentence) => nav::toast(Toast::error(sentence), window, cx),
            })
            .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_names_are_ones_windows_takes() {
        assert_eq!(super::file_name("Mine: a/b?"), "Mine a b");
        assert_eq!(super::file_name("..."), "Tern");
        assert_eq!(super::file_name(""), "Tern");
    }
}
