//! Whose emoji are drawn: a tile for each set, and where the ones that are not here come from.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, PathPromptOptions, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, prelude::FluentBuilder, px,
};

use super::{SettingsPane, tile};
use crate::emoji::{self, State};
use crate::settings::{ActiveSettings, change};
use crate::theme::{ActiveLook, EmojiSet};
use crate::ui::kit::*;
use crate::ui::nav::{Menu, menu};

const SAMPLES: [&str; 6] = ["😀", "😍", "😂", "👍", "❤️", "🎉"];

/// Who made it and on what terms it may be used.
fn licence(set: EmojiSet) -> &'static str {
    match set {
        EmojiSet::Twemoji => "Built in. By Twitter and others, CC BY 4.0",
        EmojiSet::Noto => "By Google, SIL Open Font License 1.1",
        EmojiSet::OpenMoji => "By OpenMoji, CC BY-SA 4.0",
        EmojiSet::Windows => "Microsoft's own, from this PC",
        EmojiSet::Apple => "Apple's own, from this PC",
        EmojiSet::Custom => "A font or a folder of pictures",
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.)
}

impl SettingsPane {
    pub(super) fn emoji_section(&mut self, room: f32, cx: &mut Context<Self>) -> AnyElement {
        // Opening the sets changes what this page shows, so it waits until the page is drawn.
        cx.defer(emoji::load_all);
        let now = cx.settings().appearance.emoji;
        let file = cx.settings().appearance.emoji_file.clone();
        // As many beside each other as have room for their samples.
        let across = ((room / 190.) as usize).clamp(1, 3);
        let rows = EmojiSet::ALL
            .chunks(across)
            .map(|some| in_sight(row().items_stretch().gap(px(4.)).children(some.iter().map(|&set| set_tile(set, set == now, cx)))));
        let rows: Vec<_> = rows.collect();
        let own = match (&file, emoji::state(EmojiSet::Custom)) {
            (Some(_), State::Missing(why)) if !why.is_empty() => why,
            (Some(path), _) => std::path::Path::new(path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()).into(),
            (None, _) => "Bring any other set, such as Meta's or Samsung's".into(),
        };
        section("Emoji", cx)
            // The names of the sets start where the text of the row below does.
            .row(col().p(px(4.)).gap(px(4.)).children(rows))
            .row(setting("Your own emoji", own, button("emoji-file", "Choose…").small().on_open(choose), cx))
            .note("Apple's and Meta's artwork belongs to them, so Tern does not include or download it, but a copy you have is welcome here. What a set lacks is drawn from Twemoji.")
            .into_any_element()
    }
}

fn set_tile(set: EmojiSet, on: bool, cx: &App) -> AnyElement {
    let t = cx.look().t.clone();
    let state = emoji::state(set);
    let ready = matches!(state, State::Ready(_));
    let quiet = |text: SharedString| div().text_size(px(12.)).line_height(px(16.)).text_color(t.text3).child(text).into_any_element();
    let middle = match (&state, emoji::source(set)) {
        (State::Ready(_), _) => row().gap(px(6.)).children(SAMPLES.map(|e| sample(set, e))).into_any_element(),
        (State::Fetching(part), _) => col()
            .w(px(150.))
            .gap(px(6.))
            .child(quiet(format!("Downloading, {:.0} %", part * 100.).into()))
            .child(div().h(px(3.)).rounded(px(2.)).bg(t.field).child(div().h_full().rounded(px(2.)).bg(t.accent).w(gpui::relative(part.clamp(0., 1.)))))
            .into_any_element(),
        (State::Looking, _) => spinner(16., t.text3, cx),
        (State::Missing(_), Some(source)) => {
            button(("emoji-get", set as usize), format!("Download {}", megabytes(source.bytes))).small().icon("download-simple").on_click(move |_, _, cx| emoji::download(set, cx)).into_any_element()
        }
        (State::Missing(why), None) if set == EmojiSet::Custom => quiet(if why.is_empty() { "None chosen yet" } else { "This one cannot be used" }.into()),
        (State::Missing(_), None) => quiet("Not on this PC".into()),
    };
    // Why a chosen file cannot be used takes a whole sentence, which has room in the row below the tiles.
    let failed = matches!(&state, State::Missing(why) if !why.is_empty() && set != EmojiSet::Custom);
    let below = match &state {
        State::Missing(why) if failed => why.clone(),
        State::Missing(_) if set == EmojiSet::Apple => "Cannot be shipped with Tern. Add a copy of yours under Your own".into(),
        _ => licence(set).into(),
    };
    let look = tile(("emoji-set", set as usize), set.label(), on, cx)
        .flex_1()
        .min_w_0()
        .p(px(8.))
        .gap(px(6.))
        .items_start()
        .when(!ready, |el| el.cursor_default())
        .child(
            row().w_full().h(px(18.)).child(grow().text_size(px(13.)).font_weight(gpui::FontWeight::MEDIUM).child(set.label())).when(on, |el| el.child(icon("check-bold", 12., t.accent_ink))),
        )
        .child(row().h(px(28.)).child(middle))
        .child(div().text_size(px(11.)).line_height(px(15.)).text_color(if failed { t.danger } else { t.text3 }).child(below));
    look.when(ready, |el| el.on_click(move |_, _, cx| change(cx, |s| s.appearance.emoji = set))).into_any_element()
}

/// An emoji from one set, whichever is in use.
fn sample(set: EmojiSet, e: &'static str) -> impl IntoElement {
    canvas(|_, _, _| {}, move |place, _, window, cx| emoji::paint_from(set, e, px(24.), place.center(), window, cx)).size(px(24.)).flex_none()
}

/// Windows has one dialog for files and another for folders, so it has to be said which.
fn choose(at: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut App) {
    let kinds = Menu::new()
        .item("text-aa", "A font file…", |window, cx| ask(false, window, cx))
        .item("folder", "A folder of pictures…", |window, cx| ask(true, window, cx));
    menu(kinds, at, window, cx)
}

fn ask(folder: bool, window: &mut Window, cx: &mut App) {
    let asked = cx.prompt_for_paths(PathPromptOptions { files: !folder, directories: folder, multiple: false, prompt: Some("Use these emoji".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            cx.update(|_, cx| {
                change(cx, |s| (s.appearance.emoji, s.appearance.emoji_file) = (EmojiSet::Custom, Some(path.to_string_lossy().into_owned())))
            })
            .ok();
        })
        .detach();
}
