//! Writing on a photo: a text field without a frame, in the size and the colour the text is going to have.

use std::sync::Arc;

use gpui::{AnyElement, App, AppContext, Bounds, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, Subscription, Window, div, px};
use gpui_base::input::InputEditorStyle;
use gpui_component::input::{Enter, IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};

use super::marks::{Mark, Text};
use super::place::P;
use super::{Editor, INKS, letters};
use crate::ui::chat::composer::{Tinted, mark_emoji};
use crate::ui::nav;
use crate::ui::picker::{Picked, Picker};

pub(super) struct Typing {
    /// Which text is changed; `None` for a new one.
    pub at: Option<usize>,
    pub input: Entity<TextareaState>,
    pub ink: u32,
    /// The size of the letters and the upper left corner of the text, in the photo.
    pub size: f32,
    corner: P,
    _sub: Subscription,
}

impl Editor {
    /// Begins a text at a spot of the window, or changes one that is there.
    pub(super) fn write(&mut self, at: Option<usize>, spot: P, window: &mut Window, cx: &mut Context<Self>) {
        let Some(map) = self.here(cx) else { return };
        let (words, size, ink, corner) = match at.and_then(|i| self.history.now.text(i)) {
            Some(text) => {
                let ((w, h), c) = (letters::measure(&text.words, &cx.svg_renderer()), map.to(text.middle));
                let size = text.size * map.scale();
                (text.words.clone(), text.size, text.ink, (c.0 - w * size / 2., c.1 - h * size / 2.))
            }
            None => {
                let size = self.tool.widths()[self.choice().width];
                (String::new(), size / map.scale(), INKS[self.choice().ink].1, (spot.0, spot.1 - size * letters::LINE / 2.))
            }
        };
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_auto_grow(1, 40, cx);
            state.set_soft_wrap(false, window, cx);
            state.set_value(words, window, cx);
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
            state
        });
        mark_emoji(&input, cx);
        input.read(cx).focus_handle(cx).focus(window, cx);
        let sub = cx.subscribe_in(&input, window, |_, input, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                mark_emoji(input, cx);
                warm(&input.read(cx).value(), cx);
                cx.notify();
            }
        });
        self.chosen = None;
        self.typing = Some(Typing { at, input, ink, size, corner: map.from(corner), _sub: sub });
        cx.notify();
    }

    /// The keyboard has no place to point at: the text that is chosen is changed, or a new one begins in the middle.
    pub(super) fn write_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.stage.get().center();
        self.write(self.chosen, (f32::from(c.x) - 40., c.y.into()), window, cx);
    }

    /// Puts what was written on the photo. False when nothing was being written.
    pub(super) fn finish_typing(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(typing) = self.typing.take() else { return false };
        self.focus.focus(window, cx);
        cx.notify();
        let words = typing.input.read(cx).value().trim_end().to_owned();
        if words.trim().is_empty() {
            if let Some(i) = typing.at {
                self.history.change(None, |e| {
                    e.marks.remove(i);
                });
            }
            return true;
        }
        let old = typing.at.and_then(|i| self.history.now.text(i));
        if old.is_some_and(|t| t.words == words && t.ink == typing.ink && t.size == typing.size) {
            self.chosen = typing.at;
            return true;
        }
        let map = self.map(self.view(self.seen()));
        let (w, h) = letters::measure(&words, &cx.svg_renderer());
        let (corner, size) = (map.to(typing.corner), typing.size * map.scale());
        let middle = map.from((corner.0 + w * size / 2., corner.1 + h * size / 2.));
        let text = Arc::new(Mark::Text(Text { words, middle, size: typing.size, ink: typing.ink, pose: self.seen().pose }));
        let i = typing.at.unwrap_or(self.history.now.marks.len());
        self.history.change(None, |e| if typing.at.is_some() { e.marks[i] = text } else { e.marks.push(text) });
        self.chosen = Some(i);
        true
    }

    /// The field, where the text will be.
    pub(super) fn field(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let typing = self.typing.as_ref()?;
        let map = self.map(self.view(self.seen()));
        let (corner, size) = (map.to(typing.corner), typing.size * map.scale());
        // The field keeps some room around its text, which has to begin exactly where it will stay.
        let (stage, room) = (self.stage.get().origin, gpui_component::Size::default());
        let wide = letters::measure(&typing.input.read(cx).value(), &cx.svg_renderer()).0 * size;
        let ink = gpui::Hsla::from(gpui::rgb(typing.ink));
        let style = InputEditorStyle { foreground: ink, muted_foreground: ink.opacity(0.5), caret: ink, selection: ink.opacity(0.3), ..Default::default() };
        let field = Textarea::new(&typing.input)
            .appearance(false)
            .bordered(false)
            .text_color(ink)
            .text_size(px(size))
            .line_height(px(size * letters::LINE))
            .aria_label("Text on the photo")
            .token(move |token, _, _| {
                let label = token.token().label().clone();
                div().h(token.line_height()).flex().items_center().px(px(size * 0.04)).child(crate::ui::kit::emoji(label, size * crate::emoji::SIDE))
            });
        Some(
            div()
                .absolute()
                .left(px(corner.0) - stage.x - room.input_px())
                .top(px(corner.1) - stage.y - room.input_py())
                // Room for the next letter and for the caret behind the last one.
                .w(px(wide + size * 1.6) + room.input_px() * 2.)
                .text_size(px(size))
                .line_height(px(size * letters::LINE))
                .font_weight(FontWeight::SEMIBOLD)
                // A click in it is for the text, and not for the photo below.
                .occlude()
                .capture_action(cx.listener(|this, e: &Enter, window, cx| {
                    let writing = this.typing.as_ref().is_some_and(|t| !t.input.read(cx).is_composing());
                    if writing && !e.shift {
                        cx.stop_propagation();
                        this.finish_typing(window, cx);
                    }
                }))
                .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_next(cx);
                }))
                .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_prev(cx);
                }))
                .child(Tinted { field: field.into_any_element(), input: typing.input.clone(), style })
                .into_any_element(),
        )
    }

    /// Emoji for the text that is being written, or for a new one.
    pub(super) fn pick_emoji(&mut self, at: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing.is_none() {
            self.write_here(window, cx);
        }
        let picker = cx.new(|cx| Picker::new(false, window, cx));
        self.picking = Some(cx.subscribe_in(&picker, window, |this, _, picked: &Picked, window, cx| {
            if let (Picked::Emoji(emoji), Some(typing)) = (picked, &this.typing) {
                typing.input.update(cx, |s, cx| s.replace(emoji.clone(), window, cx));
                mark_emoji(&typing.input, cx);
                cx.notify();
            }
        }));
        nav::popover(picker, at, window, cx);
    }
}

/// Text that Inter cannot write needs the fonts of Windows. The renderer looks at all of them once, which takes
/// longer than a frame, so that happens while there is still something being written.
fn warm(text: &str, cx: &App) {
    static WARM: std::sync::Once = std::sync::Once::new();
    if letters::is_foreign(text) && !WARM.is_completed() {
        let (renderer, text) = (cx.svg_renderer(), text.to_owned());
        let look = move || {
            letters::measure(&text, &renderer);
        };
        cx.background_spawn(async move { WARM.call_once(look) }).detach();
    }
}
