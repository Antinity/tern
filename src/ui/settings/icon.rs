//! The icon of the app: a tile for each one Tern comes with, and a picture of one's own.

use gpui::{AnyElement, App, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px};

use super::{Cells, tile, tile_label};
use crate::icon::{self, AppIcon};
use crate::theme::ActiveLook;
use crate::ui::kit::*;

pub(super) fn app_icon(cells: Cells, cx: &App) -> AnyElement {
    let t = cx.look().t.clone();
    let (now, own) = (icon::now(cx), icon::has_own(cx));
    let tiles = AppIcon::ALL.iter().enumerate().map(|(i, &which)| {
        let on = which == now;
        let none = which == AppIcon::Own && !own;
        // As large as the icons beside it, which have air around them.
        let place = || div().size(px(44.)).m(px(2.)).rounded(px(11.)).border_1().border_dashed().border_color(t.text3).flex().items_center().justify_center();
        let picture = if none { place().child(icon("plus", 18., t.text2)).into_any_element() } else { icon::sample(which, 48.).into_any_element() };
        tile(("app-icon", i), which.label(), on, cx)
            .child(picture)
            .child(tile_label(which.label(), on, cx))
            .on_click(move |_, window, cx| if none { icon::choose(window, cx) } else { icon::set(which, cx) })
            .into_any_element()
    });
    let about = if own { "Tern keeps a copy, so the file itself can be moved or deleted" } else { "A square PNG of 256 pixels or more looks best. JPEG and WebP work too" };
    let buttons = row()
        .flex_none()
        .gap(px(8.))
        .child(button("own-icon", "Choose a PNG…").icon("image").busy(icon::is_reading(cx)).on_click(|_, window, cx| icon::choose(window, cx)))
        .when(own, |el| el.child(button("no-own-icon", "Remove").on_click(|_, _, cx| icon::remove(cx))));
    let why = icon::problem(cx).map(|why| hint(why, cx).text_color(t.danger).px(px(14.)).pb(px(10.)));
    section("App icon", cx)
        .row(div().px(px(14.)).py(px(12.)).child(cells.holding(AppIcon::ALL.len()).grid(tiles)))
        .row(col().child(setting("Your own icon", about, buttons, cx)).children(why))
        .note("The window, the taskbar, the icon beside the clock and notifications change at once. The program file and shortcuts to it, also one pinned to the taskbar or Start, keep the default icon.")
        .into_any_element()
}
