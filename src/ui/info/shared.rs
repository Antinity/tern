//! What was shared in a chat: photos and videos by month, documents, links, voice, and starred messages.

use chrono::Datelike;
use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, ListOffset, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, div, list, prelude::FluentBuilder, px,
};

use super::{Info, Page, TILE_GAP, tiles};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::{Store, name_mentions};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::sidebar::row::clean;
use crate::ui::{fmt, nav};

pub(super) const VOICE: usize = 3;
const TABS: [&str; 4] = ["Media", "Docs", "Links", "Voice"];
/// More than anybody scrolls through, and still read in a few milliseconds.
const LIMIT: usize = 3000;
/// About how large a picture in the grid is.
const TILE: f32 = 98.;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Month(String),
    /// Pictures beside each other: places in the shelf.
    Tiles(Vec<usize>),
    One(usize),
}

fn month(ts: i64, now: i64) -> String {
    let (t, n) = (fmt::local(ts), fmt::local(now));
    match (t.year() == n.year(), t.month() == n.month()) {
        (true, true) => "This month".into(),
        (true, false) => t.format("%B").to_string(),
        _ => t.format("%B %Y").to_string(),
    }
}

/// Groups a shelf, newest first, by month; with `columns` as pictures, so many on a row.
fn arrange(times: &[i64], columns: Option<usize>, now: i64) -> Vec<Row> {
    let mut rows = vec![];
    let mut last = String::new();
    for (i, &ts) in times.iter().enumerate() {
        let name = month(ts, now);
        if name != last {
            rows.push(Row::Month(name.clone()));
            last = name;
        }
        match rows.last_mut() {
            Some(Row::Tiles(tiles)) if Some(tiles.len()) < columns => tiles.push(i),
            _ if columns.is_some() => rows.push(Row::Tiles(vec![i])),
            _ => rows.push(Row::One(i)),
        }
    }
    rows
}

/// The links in a text, without the punctuation that follows them in a sentence.
fn links_in(text: &str) -> Vec<String> {
    text.split_whitespace()
        .filter_map(|w| {
            let from = w.find("https://").or_else(|| w.find("http://"))?;
            let url = w[from..].trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '"', '\'', '>']);
            (url.len() > 10).then(|| url.to_owned())
        })
        .collect()
}

fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

fn file_icon(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "pdf" => "file-pdf",
        "doc" | "docx" | "odt" | "rtf" => "file-doc",
        "xls" | "xlsx" | "csv" | "ods" => "file-xls",
        "ppt" | "pptx" | "odp" => "file-ppt",
        "zip" | "rar" | "7z" | "gz" | "tar" => "file-zip",
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic" => "file-image",
        "mp4" | "mov" | "mkv" | "webm" => "file-video",
        "mp3" | "wav" | "ogg" | "m4a" | "flac" => "file-audio",
        "txt" | "md" | "log" => "file-text",
        "html" | "js" | "json" | "xml" | "py" | "rs" | "css" => "file-code",
        _ => "file",
    }
}

impl Info {
    pub(super) fn load_shelf(&mut self, fresh: bool, store: &Store, cx: &mut Context<Self>) {
        let chat = self.page.chat().to_owned();
        self.shelf = match (&self.page, self.tab) {
            (Page::Starred(_), _) => store.starred_in(&chat).unwrap_or_default(),
            (_, 0) => store.gallery(&chat, &[Kind::Image, Kind::Video, Kind::Gif], LIMIT).unwrap_or_default(),
            (_, 1) => store.gallery(&chat, &[Kind::Document], LIMIT).unwrap_or_default(),
            (_, 2) => store.links(&chat, LIMIT).unwrap_or_default(),
            _ => store.gallery(&chat, &[Kind::Voice, Kind::Audio], LIMIT).unwrap_or_default(),
        };
        self.arrange();
        if fresh {
            self.list.scroll_to(ListOffset::default());
        }
        cx.notify();
    }

    /// Puts the shelf in rows for the width the panel has.
    pub(super) fn arrange(&mut self) {
        let times: Vec<i64> = self.shelf.iter().map(|m| m.ts).collect();
        let pictures = self.tab == 0 && matches!(self.page, Page::Media(_));
        self.rows = arrange(&times, pictures.then(|| tiles(self.width, TILE).0), now());
        let keep = self.list.logical_scroll_top();
        self.list.reset(self.rows.len());
        self.list.scroll_to(keep);
    }

    fn list_view(&self, cx: &mut Context<Self>) -> AnyElement {
        list(self.list.clone(), cx.processor(|this, i: usize, _, cx| this.shelf_row(i, cx))).flex_1().min_h_0().w_full().into_any_element()
    }

    pub(super) fn media(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let nothing = match self.tab {
            0 => ("image", "No photos or videos yet", "What you send each other shows up here."),
            1 => ("file", "No documents yet", "Files shared in this chat show up here."),
            2 => ("link", "No links yet", "Links from messages are collected here."),
            _ => ("microphone", "No voice messages yet", "Voice messages from this chat show up here."),
        };
        col()
            .flex_1()
            .min_h_0()
            .child(div().px(px(GUTTER)).pb(px(GAP)).child(segmented("shelf", TABS, self.tab, move |i, _, cx| {
                entity.update(cx, |this, cx| {
                    this.tab = i;
                    let store = this.store(cx);
                    this.load_shelf(true, &store, cx)
                })
            })))
            .child(if self.shelf.is_empty() { div().flex_1().child(empty(nothing.0, nothing.1, nothing.2, cx)).into_any_element() } else { self.list_view(cx) })
            .into_any_element()
    }

    pub(super) fn starred_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.shelf.is_empty() {
            return div().flex_1().child(empty("star", "No starred messages", "Star a message to find it again here.", cx)).into_any_element();
        }
        col().flex_1().min_h_0().child(self.list_view(cx)).into_any_element()
    }

    fn shelf_row(&mut self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.rows.get(i).cloned() {
            Some(Row::Month(name)) => div().px(px(GUTTER)).pt(px(12.)).pb(px(8.)).child(heading(name, cx)).into_any_element(),
            Some(Row::Tiles(row_of)) => {
                let side = tiles(self.width, TILE).1;
                row()
                    .w_full()
                    .px(px(GUTTER))
                    .pb(px(TILE_GAP))
                    .gap(px(TILE_GAP))
                    .children(row_of.iter().filter_map(|&n| self.shelf.get(n)).map(|m| div().flex_none().size(px(side)).child(self.tile(m, cx))))
                    .into_any_element()
            }
            Some(Row::One(n)) => {
                // A row on its own would grow as wide as its text; inside a block it is as wide as the panel.
                div()
                    .w_full()
                    .children(self.shelf.get(n).cloned().map(|m| match self.tab {
                        _ if matches!(self.page, Page::Starred(_)) => self.starred_row(&m, cx),
                        2 => self.link_row(&m, cx),
                        VOICE => self.voice_row(&m, cx),
                        _ => self.file_row(&m, cx),
                    }))
                    .into_any_element()
            }
            None => div().into_any_element(),
        }
    }

    fn who(m: &Message, cx: &App) -> String {
        if m.from_me { "You".into() } else { private(&m.sender_name, cx) }
    }

    /// The frame of a row: a sign, two lines, and something at the end.
    fn shelf_line(m: &Message, sign: AnyElement, title: String, about: String, cx: &App) -> gpui::Stateful<gpui::Div> {
        let t = &cx.look().t;
        let (hover, ring) = (t.hover, t.accent);
        let (chat, id) = (m.chat.clone(), m.id.clone());
        row()
            .id(SharedString::from(format!("shelf-{}", m.id)))
            .min_h(px(54.))
            .mx(px(8.))
            .px(px(7.))
            .py(px(7.))
            .gap(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.border_color(ring))
            .hover(move |s| s.bg(hover))
            .role(Role::Button)
            .aria_label(format!("{title}, {about}"))
            .child(sign)
            .child(
                grow()
                    .child(div().text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(title)))
                    .child(hint(about, cx).overflow_hidden().whitespace_nowrap().text_ellipsis()),
            )
            .on_mouse_down(gpui::MouseButton::Right, move |e, window, cx| {
                let (chat, id) = (chat.clone(), id.clone());
                nav::menu(nav::Menu::new().item("chat-circle", "Show in chat", move |window, cx| nav::open_message(chat.clone(), id.clone(), window, cx)), e.position, window, cx)
            })
    }

    fn sign(glyph: &str, cx: &App) -> gpui::Div {
        let t = &cx.look().t;
        div().size(px(38.)).flex().flex_none().items_center().justify_center().rounded(px(8.)).bg(t.accent.opacity(0.13)).child(icon(glyph, 20., t.accent_ink))
    }

    fn file_row(&self, m: &Message, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let media = m.detail.media.clone().unwrap_or_default();
        let hub = cx.hub();
        let busy = hub.read(cx).is_downloading(&m.chat, &m.id);
        let failed = self.failed.contains_key(&m.id);
        let name = if media.file_name.is_empty() { "Document".to_owned() } else { media.file_name.clone() };
        let when = fmt::row(m.ts, now(), cx.settings().clock_24h);
        let about = if failed { "Could not be downloaded. Click to try again.".to_owned() } else { format!("{}, {}, {when}", human_size(media.size), Self::who(m, cx)) };
        let (chat, id, path, title) = (m.chat.clone(), m.id.clone(), media.path.clone(), name.clone());
        let have = path.is_some();
        Self::shelf_line(m, Self::sign(file_icon(&name), cx).into_any_element(), private(&name, cx), about, cx)
            .when(busy, |el| el.child(spinner(16., t.accent_ink, cx)))
            .when(!busy && !have, |el| el.child(icon("download-simple", 17., t.text2)))
            .on_click(cx.listener(move |this, _, window, cx| match &path {
                Some(p) if std::path::Path::new(p).exists() => crate::ui::chat::media::open_file(p, &title, window, cx),
                Some(_) => nav::toast(nav::Toast::error("This file was moved or deleted."), window, cx),
                None => {
                    this.failed.remove(&id);
                    cx.hub().update(cx, |h, cx| h.download(&chat, &id, cx))
                }
            }))
            .into_any_element()
    }

    fn link_row(&self, m: &Message, cx: &mut Context<Self>) -> AnyElement {
        let urls = links_in(&m.text);
        let Some(url) = urls.first().cloned() else { return div().into_any_element() };
        let title = m.detail.link.as_ref().map(|l| l.title.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| url.clone());
        let when = fmt::row(m.ts, now(), cx.settings().clock_24h);
        let more = if urls.len() > 1 { format!(" and {} more", urls.len() - 1) } else { String::new() };
        let about = format!("{}{more}, {}, {when}", host(&url), Self::who(m, cx));
        Self::shelf_line(m, Self::sign("globe", cx).into_any_element(), private(&title, cx), about, cx)
            .tooltip(tip(url.clone(), None))
            .on_click(move |_, _, cx| cx.open_url(&url))
            .into_any_element()
    }

    fn voice_row(&self, m: &Message, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let media = m.detail.media.clone().unwrap_or_default();
        let voice = hub.read(cx).voice(&m.chat, &m.id);
        let playing = voice.is_some_and(|v| v.1);
        let busy = hub.read(cx).is_downloading(&m.chat, &m.id);
        let glyph = if playing { "pause-fill" } else if media.path.is_some() { "play-fill" } else { "download-simple" };
        let when = fmt::row(m.ts, now(), cx.settings().clock_24h);
        let about = if self.failed.contains_key(&m.id) { "Could not be downloaded. Click to try again.".into() } else { when };
        let (chat, id, path) = (m.chat.clone(), m.id.clone(), media.path.clone());
        let share = voice.map_or(0., |v| v.0);
        let sign = if busy { Self::sign("microphone", cx).child(div()).into_any_element() } else { Self::sign(glyph, cx).into_any_element() };
        Self::shelf_line(m, sign, Self::who(m, cx), about, cx)
            .relative()
            .when(busy, |el| el.child(spinner(16., t.accent_ink, cx)))
            .child(div().text_size(px(12.)).text_color(t.text2).child(clock(media.seconds)))
            .when(voice.is_some(), |el| {
                el.child(div().absolute().left(px(57.)).right(px(7.)).bottom(px(2.)).h(px(2.)).rounded(px(1.)).bg(t.line).child(
                    div().h_full().rounded(px(1.)).bg(t.accent).w(gpui::relative(share)),
                ))
            })
            .on_click(cx.listener(move |this, _, _, cx| match &path {
                Some(p) => cx.hub().update(cx, |h, cx| h.toggle_voice(&chat, &id, p.as_ref(), cx)),
                None => {
                    this.failed.remove(&id);
                    cx.hub().update(cx, |h, cx| h.download(&chat, &id, cx))
                }
            }))
            .into_any_element()
    }

    fn starred_row(&self, m: &Message, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let (chat, id) = (m.chat.clone(), m.id.clone());
        let (hover, ring) = (t.hover, t.accent);
        let text = clean(&name_mentions(&m.text, &m.detail.mentions));
        let text = if text.trim().is_empty() { m.kind.label().to_owned() } else { private(text.trim(), cx) };
        let picture = m.kind.is_visual().then(|| div().flex_none().size(px(46.)).child(self.tile(m, cx)));
        let (c2, i2) = (chat.clone(), id.clone());
        row()
            .id(SharedString::from(format!("starred-{}", m.id)))
            .group("starred")
            .mx(px(8.))
            .px(px(7.))
            .py(px(9.))
            .gap(px(12.))
            .items_start()
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(move |s| s.border_color(ring))
            .hover(move |s| s.bg(hover))
            .role(Role::Button)
            .aria_label(format!("{}: {text}", Self::who(m, cx)))
            .child(
                grow()
                    .child(
                        row()
                            .gap(px(8.))
                            .child(grow().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(if m.from_me { t.accent_ink } else { cx.look().person(&m.sender, t.panel) }).overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(Self::who(m, cx))))
                            .child(div().flex_none().text_size(px(11.)).text_color(t.text3).child(fmt::row(m.ts, now(), cx.settings().clock_24h))),
                    )
                    .child(div().mt(px(2.)).max_h(px(76.)).overflow_hidden().text_size(px(13.)).line_height(px(19.)).child(words(text))),
            )
            .children(picture)
            // On the line of the name, with the star on the gutter.
            .child(div().flex_none().mt(px(-4.)).mr(px(-6.)).child(icon_button("unstar", "star-fill", "Remove star").size(26., 14.).on_click(move |_, _, cx| {
                cx.hub().read(cx).send(crate::wa::Command::Star { chat: c2.clone(), id: i2.clone(), on: false })
            })))
            .on_click(move |_, window, cx| nav::open_message(chat.clone(), id.clone(), window, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};

    #[test]
    fn shelves_are_grouped_by_month_in_rows_of_three() {
        let at = |y, m, d| Local.with_ymd_and_hms(y, m, d, 12, 0, 0).earliest().map_or(0, |t| t.timestamp());
        let now = at(2026, 12, 23);
        let times = [at(2026, 12, 20), at(2026, 12, 10), at(2026, 12, 3), at(2026, 12, 1), at(2026, 11, 3), at(2025, 12, 1)];
        assert_eq!(
            arrange(&times, Some(3), now),
            [
                Row::Month("This month".into()),
                Row::Tiles(vec![0, 1, 2]),
                Row::Tiles(vec![3]),
                Row::Month("November".into()),
                Row::Tiles(vec![4]),
                Row::Month("December 2025".into()),
                Row::Tiles(vec![5]),
            ]
        );
        assert_eq!(arrange(&times[..2], None, now), [Row::Month("This month".into()), Row::One(0), Row::One(1)]);
        assert_eq!(arrange(&times[..4], Some(5), now), [Row::Month("This month".into()), Row::Tiles(vec![0, 1, 2, 3])]);
    }

    #[test]
    fn links_lose_the_punctuation_around_them() {
        assert_eq!(links_in("see (https://tern.app/a?b=1), or http://x.org/y."), ["https://tern.app/a?b=1", "http://x.org/y"]);
        assert!(links_in("no links here").is_empty());
        assert_eq!(host("https://www.example.com/a/b"), "example.com");
    }
}
