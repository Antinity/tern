//! Being offline, told where people look: above the conversation and, while none is on screen, above the list.
//!
//! A connection that is only lost needs one line, because Tern goes on trying by itself. When WhatsApp refuses it there
//! is a reason (`Connection::Offline`), which is shown whole, with what helps beside it.

use gpui::{
    AnyElement, App, Hsla, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px,
};

use super::chat::over;
use super::kit::*;
use super::nav;
use super::settings::Section;
use super::shell::has_talk;
use crate::hub::ActiveHub;
use crate::model::Connection;
use crate::theme::{ActiveLook, Look, readable};
use crate::update::ActiveUpdater;
use crate::wa::{Command, OUTDATED};

/// What helps, in a word and in deed.
pub fn cure(why: &str) -> (&'static str, fn(&mut Window, &mut App)) {
    match why {
        "" => ("Try now", reconnect),
        OUTDATED => ("Update", update),
        _ => ("Reconnect", reconnect),
    }
}

fn reconnect(_: &mut Window, cx: &mut App) {
    cx.hub().read(cx).send(Command::Reconnect)
}

/// Looks for the newest version, on the page that says what came of it.
fn update(window: &mut Window, cx: &mut App) {
    cx.updater().update(cx, |u, cx| {
        if u.can_look() {
            u.look(cx).detach()
        }
    });
    nav::in_front(window, cx, |s, window, cx| s.open_settings(Section::About, window, cx))
}

/// The reason below the header of a list, unless there is a conversation on screen that says so.
pub fn above_list(cx: &App) -> Option<impl IntoElement + use<>> {
    let hub = cx.hub();
    let Connection::Offline(why) = &hub.read(cx).connection else { return None };
    let look = cx.look();
    // What follows keeps the distance of one strip from the next.
    (!why.is_empty() && !has_talk(cx)).then(|| div().flex_none().pb(px(BEAT - STRIP)).child(strip(why, look.t.sidebar, look)))
}

/// The reason, in as many lines as it takes, on a column of the colour `ground`.
pub fn strip(why: &str, ground: Hsla, look: &Look) -> AnyElement {
    let t = &look.t;
    let ground = over(t.warning.opacity(0.1), ground);
    let ink = readable(t.warning, ground, 4.5);
    let (verb, help) = cure(why);
    row()
        .id("why-offline")
        .role(Role::Status)
        .aria_label(why.to_owned())
        .flex_none()
        .items_start()
        .justify_center()
        .w_full()
        .min_h(px(STRIP))
        .px(px(GUTTER))
        .gap(px(6.))
        .bg(ground)
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(ink)
        // Beside the first line, however many there are.
        .child(icon("warning-circle", 14., ink).mt(px((STRIP - 14.) / 2.)))
        .child(div().min_w_0().py(px((STRIP - 16.) / 2.)).child(why.to_owned()))
        .child(div().flex_none().self_center().ml(px(4.)).child(button("cure", verb).small().on_click(move |_, window, cx| help(window, cx))))
        .into_any_element()
}
