//! The buttons below the message of a business, and the list of answers that one of them may open.

use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::bubble::Colors;
use super::text;
use crate::hub::ActiveHub;
use crate::model::*;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav::{self, Toast};
use crate::wa::Command;

fn glyph(does: &Press) -> &'static str {
    match does {
        Press::Open(_) => "arrow-square-out",
        Press::Copy(_) => "copy",
        Press::Call(_) => "phone",
        Press::Answer(_) => "arrow-bend-up-left",
        Press::Choose(_) => "list-bullets",
        Press::Phone => "device-mobile",
    }
}

fn press(m: &Arc<Message>, button: &CardButton, window: &mut Window, cx: &mut App) {
    match &button.does {
        Press::Open(url) => text::open_url(url),
        Press::Copy(code) => nav::copy(code.clone(), "Code", window, cx),
        Press::Call(number) => nav::copy(number.clone(), "Phone number", window, cx),
        Press::Answer(answer) => send(m, *answer, cx),
        Press::Choose(choices) => {
            let view = cx.new(|cx| Choose { m: m.clone(), title: button.label.clone(), choices: choices.clone(), picked: None, done: false, focus: cx.focus_handle() });
            nav::dialog(view, window, cx)
        }
        Press::Phone => nav::toast(Toast::new("This only works in WhatsApp on your phone.").icon("device-mobile"), window, cx),
    }
}

fn send(m: &Message, answer: usize, cx: &App) {
    cx.hub().read(cx).send(Command::Answer { chat: m.chat.clone(), id: m.id.clone(), answer })
}

/// The buttons of `m`: across a bubble with lines between them, or beside each other where there is none.
/// `words` is how far text stands in from the edge of the bubble.
pub fn buttons(m: &Arc<Message>, card: &Card, c: &Colors, words: f32, flat: bool, live: bool, hide: bool) -> AnyElement {
    let (ink, wash, line) = (c.link, c.quiet.opacity(0.14), c.quiet.opacity(0.22));
    // Nobody answers a message of their own.
    let shown = card.buttons.iter().enumerate().filter(|(_, b)| !m.from_me || !matches!(b.does, Press::Answer(_) | Press::Choose(_)));
    let all = shown.map(|(i, b)| {
        let (m, button) = (m.clone(), b.clone());
        let one = row()
            .id(SharedString::from(format!("card-{}-{i}", m.id)))
            .h(px(if flat { 32. } else { 34. }))
            .min_w_0()
            .justify_center()
            .gap(px(7.))
            .px(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(if flat { line } else { gpui::transparent_black() })
            .text_size(px(13.))
            .line_height(px(18.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(ink)
            .cursor_pointer()
            .hover(move |s| s.bg(wash))
            .tab_index(0)
            .focus_visible(ring(ink))
            .role(Role::Button)
            .aria_label(b.label.clone())
            .child(icon(glyph(&b.does), 16., ink))
            .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text::say(b.label.clone(), c.veil(hide))))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                if live {
                    press(&m, &button, window, cx)
                }
            });
        if flat { one.into_any_element() } else { col().child(div().h(px(1.)).mx(px(words)).mb(px(2.)).bg(line)).child(one).into_any_element() }
    });
    if flat { row().flex_wrap().gap(px(6.)).pt(px(4.)).children(all).into_any_element() } else { col().gap(px(2.)).pt(px(4.)).children(all).into_any_element() }
}

/// The answers behind one button. One is picked and then sent, because it cannot be taken back quietly.
struct Choose {
    m: Arc<Message>,
    title: String,
    choices: Vec<Choice>,
    picked: Option<usize>,
    /// Sent: a second click reaches the dialog while it fades.
    done: bool,
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Choose {}
impl Focusable for Choose {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Choose {
    fn choice(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = cx.look().t.clone();
        let (choice, on) = (&self.choices[i], self.picked == Some(i));
        row()
            .id(("choice", i))
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .when(on, |el| el.bg(t.selected))
            .hover(move |s| s.bg(if on { t.selected } else { t.hover }))
            .tab_index(0)
            .focus_visible(ring(t.accent_ink))
            .role(Role::RadioButton)
            .aria_label(if choice.about.is_empty() { choice.title.clone() } else { format!("{}, {}", choice.title, choice.about) })
            .aria_toggled(on.into())
            .child(icon(if on { "check-circle-fill" } else { "circle" }, 20., if on { t.accent } else { t.text3 }))
            .child(grow().child(words(choice.title.clone())).when(!choice.about.is_empty(), |el| el.child(hint(choice.about.clone(), cx))))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.picked = Some(i);
                cx.notify()
            }))
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        let Some(i) = self.picked else { return };
        if !std::mem::replace(&mut self.done, true) {
            send(&self.m, self.choices[i].answer, cx);
            cx.emit(DismissEvent)
        }
    }
}

impl Render for Choose {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = vec![];
        for i in 0..self.choices.len() {
            let group = self.choices[i].group.clone();
            if !group.is_empty() && (i == 0 || self.choices[i - 1].group != group) {
                list.push(heading(group, cx).px(px(12.)).pt(px(if i == 0 { 0. } else { 10. })).pb(px(4.)).into_any_element());
            }
            list.push(self.choice(i, cx).into_any_element());
        }
        dialog(self.title.clone(), 400., cx)
            .focus(&self.focus)
            .child(div().id("choices").max_h(px(360.)).overflow_y_scroll().mx(px(-12.)).child(col().gap(px(2.)).children(list)))
            .action(button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
            .action(button("send", "Send").primary().disabled(self.picked.is_none()).on_click(cx.listener(|this, _, _, cx| this.go(cx))))
    }
}
