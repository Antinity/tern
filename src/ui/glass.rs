//! What the parts that float over others are made of: solid, frosted glass or liquid glass.
//!
//! The glass itself is drawn by the renderer, which shows what lies below a pane blurred and, at the rim, bent
//! (`vendor/gpui_renderer_d3d11/src/glass.rs`). Here is decided which glass each part gets.

use std::cell::Cell;

use gpui::{
    A11ySubtreeBuilder, AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, InspectorElementId, InteractiveElement, Interactivity,
    IntoElement, LayoutId, ParentElement, Pixels, Role, StyleRefinement, Styled, Window, canvas, div, px,
};
use gpui_renderer_d3d11::{Glass, Kind};

use crate::theme::{GLASS_DARK, GLASS_LIGHT, Look, Material, ON_GLASS};

/// What floats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The message field and what else is small over the conversation.
    Field,
    /// Menus, popovers, notices and tooltips.
    Menu,
    /// Dialogs, which hold more and are looked at for longer.
    Dialog,
    /// The header, and what else goes from one side of the conversation to the other.
    Strip,
    /// Controls over a photo or a film, which are dark on every look.
    Over,
}

thread_local! {
    /// While a card grows out of its button, its frame is the pane, and the card must not draw its own.
    pub static HELD: Cell<bool> = const { Cell::new(false) };
}

/// The pane a part gets, or nothing where it is solid.
pub fn pane(part: Part, radius: f32, look: &Look) -> Option<Glass> {
    let kind = match look.a.material {
        Material::Solid => return None,
        _ if part == Part::Strip => Kind::Strip,
        Material::Frosted => Kind::Frosted,
        Material::Liquid => Kind::Liquid,
    };
    let dark = look.dark || part == Part::Over;
    let clarity = look.a.clarity.clamp(0., 1.);
    Some(Glass {
        radius,
        tint: if part == Part::Over { gpui::rgb(0x101214) } else { look.t.popover.into() },
        dark,
        kind,
        clarity: match part {
            Part::Dialog => clarity * 0.5,
            Part::Over => clarity.max(0.6),
            _ => clarity,
        },
        limit: if dark { GLASS_DARK } else { GLASS_LIGHT },
    })
}

/// Whether anything is made of glass, and what is below can go on behind it.
pub fn is_on(look: &Look) -> bool {
    look.a.material != Material::Solid
}

/// Runs what makes something that lies on glass, whose quiet colours have to be stronger there.
pub fn on<R>(glass: bool, make: impl FnOnce() -> R) -> R {
    let before = ON_GLASS.replace(glass);
    let made = make();
    ON_GLASS.set(before);
    made
}

/// Something that lies on glass, or on a ground of its own when `glass` is false.
pub fn lying(content: impl IntoElement, glass: bool) -> Lying {
    Lying { content: content.into_any_element(), glass }
}

pub struct Lying {
    content: AnyElement,
    glass: bool,
}

impl Element for Lying {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (on(self.glass, || self.content.request_layout(window, cx)), ())
    }
    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) {
        // Lists make their rows only now.
        on(self.glass, || self.content.prepaint(window, cx));
    }
    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, _: Bounds<Pixels>, _: &mut (), _: &mut (), window: &mut Window, cx: &mut App) {
        self.content.paint(window, cx);
    }
}

/// The ground of a floating part as an element of its own, which fills its parent.
pub fn sheet(part: Part, radius: f32, look: &Look) -> Div {
    let base = div().absolute().inset_0();
    match pane(part, radius, look) {
        None => solid(base.rounded(px(radius)), part, look),
        Some(pane) => base.child(canvas(|_, _, _| {}, move |bounds, _, window, _| pane.paint(bounds, 1., window)).size_full()),
    }
}

/// Gives controls over a photo or a film their ground, below everything that is put into them afterwards: glass, or
/// `plain` where nothing is of glass.
pub fn over<E: Styled + ParentElement>(el: E, radius: f32, plain: gpui::Hsla, look: &Look) -> E {
    let el = el.rounded(px(radius));
    if is_on(look) { el.child(sheet(Part::Over, radius, look)) } else { el.bg(plain) }
}

/// Makes a card of `el`: something that floats, and has everything else in it.
pub fn card(el: Div, part: Part, radius: f32, look: &Look) -> Card {
    let el = el.rounded(px(radius));
    match pane(part, radius, look) {
        None => Card { inner: solid(el, part, look), pane: None },
        // Glass has no line around it, but what is in the card stays where it is.
        pane => Card { inner: el.border_1().border_color(gpui::transparent_black()), pane },
    }
}

fn solid(el: Div, part: Part, look: &Look) -> Div {
    let el = el.bg(look.t.popover).border_1().border_color(look.t.line);
    match part {
        Part::Field | Part::Over => el.shadow_sm(),
        Part::Menu => el.shadow_lg(),
        Part::Dialog => el.shadow_xl(),
        Part::Strip => el,
    }
}

/// A `Div` whose ground can be a pane of glass. The pane is not in it but below it, so that it neither scrolls
/// with what is in it nor is cut off where that is.
pub struct Card {
    inner: Div,
    pane: Option<Glass>,
}

impl Styled for Card {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}
impl ParentElement for Card {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements)
    }
}
impl InteractiveElement for Card {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}
impl Element for Card {
    type RequestLayoutState = <Div as Element>::RequestLayoutState;
    type PrepaintState = <Div as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.inner)
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.inner.source_location()
    }
    fn a11y_role(&self) -> Option<Role> {
        self.inner.a11y_role()
    }
    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.inner.write_a11y_info(node);
    }
    fn a11y_synthetic_children(&mut self, prepaint: &mut Self::PrepaintState, builder: &mut A11ySubtreeBuilder) {
        self.inner.a11y_synthetic_children(prepaint, builder);
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // The shader draws the shadow, around the pane. One below it would show through.
        if self.pane.is_some() {
            self.inner.style().box_shadow = None;
        }
        self.inner.request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner.prepaint(id, inspector, bounds, state, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(mut pane) = self.pane.filter(|_| !HELD.get()) {
            let style = self.inner.style();
            if let Some(radius) = style.corner_radii.top_left {
                pane.radius = radius.to_pixels(window.rem_size()).into();
            }
            pane.paint(bounds, style.opacity.unwrap_or(1.), window);
        }
        self.inner.paint(id, inspector, bounds, state, prepaint, window, cx);
    }
}
