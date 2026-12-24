//! Asks how messages are to be deleted, and deletes them.

use std::sync::Arc;

use gpui::{
    App, AppContext, Context, DismissEvent, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, Render, Role, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::pick::{Fate, fates};
use super::set_choosing;
use crate::hub::ActiveHub;
use crate::model::*;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav;
use crate::wa::Command;

const REVOKE_WINDOW: i64 = 48 * 3600;

/// Whether a message can still be deleted for everyone: mine, and as an admin of a group those of others.
fn can_revoke(m: &Message, admin: bool) -> bool {
    let sent = if m.from_me { m.status >= Delivery::Sent } else { admin };
    sent && !m.deleted && !matches!(m.kind, Kind::Call | Kind::Notice) && now() - m.ts < REVOKE_WINDOW
}

/// Offers the ways to delete these messages of one chat, which are given oldest first.
pub fn ask(list: Vec<Arc<Message>>, window: &mut Window, cx: &mut App) {
    let Some(first) = list.first() else { return };
    let admin = cx.hub().read(cx).groups.get(&first.chat).is_some_and(|g| g.i_am_admin && !g.left);
    let list: Vec<_> = list.into_iter().map(|m| (can_revoke(&m, admin), m)).collect();
    let fates = fates(&list.iter().map(|(back, m)| (m.from_me, *back)).collect::<Vec<_>>());
    let view = cx.new(|cx| Delete { list, fates, done: false, focus: cx.focus_handle() });
    nav::dialog(view, window, cx);
}

struct Delete {
    /// Whether each can be taken back.
    list: Vec<(bool, Arc<Message>)>,
    fates: Vec<Fate>,
    /// Decided: a second click reaches the dialog while it fades.
    done: bool,
    focus: FocusHandle,
}
impl EventEmitter<DismissEvent> for Delete {}
impl Focusable for Delete {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Delete {
    fn go(&mut self, fate: Fate, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        // The backend takes them in this order, on its own thread.
        for (back, m) in &self.list {
            let (chat, id) = (m.chat.clone(), m.id.clone());
            cx.hub().read(cx).send(if *back && fate.takes_back() { Command::Revoke { chat, id } } else { Command::DeleteForMe { chat, id } });
        }
        if let Some((_, m)) = self.list.first() {
            set_choosing(&m.chat, false, cx);
        }
        cx.emit(DismissEvent);
    }

    /// One of the ways, and what it means.
    fn choice(&self, i: usize, fate: Fate, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let (ground, hover, press, ink) = match i {
            0 => (t.danger.opacity(0.14), t.danger.opacity(0.22), t.danger.opacity(0.3), t.danger),
            _ => (t.field, t.press, t.selected, t.text),
        };
        let about = fate.about(self.list.len(), self.list.iter().filter(|m| m.0).count());
        col()
            .id(("fate", i))
            .px(px(14.))
            .py(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(ground)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(press))
            .tab_index(0)
            .focus_visible(ring(t.accent_ink))
            .role(Role::Button)
            .aria_label(format!("{}: {about}", fate.label()))
            .child(div().text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).text_color(ink).child(fate.label()))
            .child(div().text_size(px(12.)).line_height(px(16.)).text_color(t.text2).child(about))
            .on_click(cx.listener(move |this, _, _, cx| this.go(fate, cx)))
    }
}

impl Render for Delete {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.list.len() {
            1 => "Delete message?".to_owned(),
            n => format!("Delete {n} messages?"),
        };
        let choices: Vec<_> = self.fates.iter().enumerate().map(|(i, fate)| self.choice(i, *fate, cx).into_any_element()).collect();
        // The first of the ways is what Enter does before one of them has the keyboard.
        let first = self.fates[0];
        let about = first.about(self.list.len(), self.list.iter().filter(|m| m.0).count());
        div()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                // On a choice or on Cancel, Enter belongs to that one.
                if e.keystroke.key == "enter" && this.focus.is_focused(window) {
                    this.go(this.fates[0], cx)
                }
            }))
            .child(
                dialog(title, 380., cx)
                    .focus(&self.focus)
                    .asks()
                    .about(format!("Enter: {}. {about} Escape: Cancel.", first.label()))
                    .child(col().gap(px(8.)).children(choices))
                    .action(button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mine_can_be_taken_back_for_two_days_and_those_of_others_by_an_admin() {
        let m = |from_me: bool, ago: i64| Message {
            id: "1".into(),
            chat: "c".into(),
            sender: String::new(),
            sender_name: String::new(),
            from_me,
            ts: now() - ago,
            kind: Kind::Text,
            text: "x".into(),
            status: Delivery::Delivered,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail::default(),
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        };
        assert!(can_revoke(&m(true, 60), false) && !can_revoke(&m(false, 60), false) && can_revoke(&m(false, 60), true));
        assert!(!can_revoke(&m(true, REVOKE_WINDOW + 5), false) && !can_revoke(&m(false, REVOKE_WINDOW + 5), true));
        // Never left this computer, gone already, or nothing that was written.
        assert!(!can_revoke(&Message { status: Delivery::Pending, ..m(true, 60) }, false));
        assert!(!can_revoke(&Message { deleted: true, ..m(true, 60) }, false));
        assert!(!can_revoke(&Message { kind: Kind::Call, ..m(true, 60) }, false));
    }
}
