//! Files waiting to be sent, shown above the text with a caption each.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, ClipboardEntry, ClipboardItem, Context, InteractiveElement, IntoElement, KeyDownEvent, ObjectFit,
    ParentElement, Pixels, Role, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, prelude::FluentBuilder, px,
};

use super::Composer;
use crate::hub::ActiveHub;
use crate::model::human_size;
use crate::theme::Look;
use crate::ui::kit::*;
use crate::ui::{editor, fmt, nav};

/// The most WhatsApp accepts for one file.
const LARGEST: u64 = 2_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Picture,
    Video,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub shape: Shape,
    pub caption: String,
    pub as_document: bool,
    /// Written by Tern from the clipboard, so it goes when the item is not sent.
    pub pasted: bool,
}

pub fn shape_of(path: &Path) -> Shape {
    let mime = mime_guess2::from_path(path).first_or_octet_stream();
    match (mime.type_().as_str(), mime.subtype().as_str()) {
        ("image", "jpeg" | "png" | "webp" | "gif") => Shape::Picture,
        ("video", _) => Shape::Video,
        _ => Shape::Other,
    }
}

/// Reads what is needed to show a file, or says in a sentence why it cannot be sent.
pub fn inspect(path: PathBuf, as_document: bool, pasted: bool) -> Result<Item, String> {
    let name = path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    let about = std::fs::metadata(&path).map_err(|e| format!("\u{201c}{name}\u{201d} could not be opened: {e}"))?;
    if about.is_dir() {
        return Err(format!("\u{201c}{name}\u{201d} is a folder. Zip it first, then send the zip file."));
    }
    refuse(&name, about.len())?;
    let shape = shape_of(&path);
    Ok(Item { path, name, size: about.len(), shape, caption: String::new(), as_document, pasted })
}

fn refuse(name: &str, size: u64) -> Result<(), String> {
    match size {
        0 => Err(format!("\u{201c}{name}\u{201d} is empty, so there is nothing to send.")),
        s if s > LARGEST => Err(format!("\u{201c}{name}\u{201d} is {}. WhatsApp accepts files up to 2 GB.", human_size(s))),
        _ => Ok(()),
    }
}

fn icon_for(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "file-pdf",
        "doc" | "docx" | "odt" | "rtf" => "file-doc",
        "xls" | "xlsx" | "ods" | "csv" => "file-xls",
        "ppt" | "pptx" | "odp" => "file-ppt",
        "zip" | "rar" | "7z" | "gz" | "tar" => "file-zip",
        "mp3" | "wav" | "ogg" | "opus" | "m4a" | "flac" | "aac" => "file-audio",
        "mp4" | "mov" | "mkv" | "webm" | "avi" => "file-video",
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "svg" | "heic" => "file-image",
        "txt" | "md" => "file-text",
        "rs" | "js" | "ts" | "py" | "html" | "css" | "json" | "c" | "cpp" | "java" | "go" => "file-code",
        _ => "file",
    }
}

impl Composer {
    /// Adds files to the tray; the text already written becomes the first one's caption.
    pub(super) fn offer(&mut self, paths: Vec<PathBuf>, as_document: bool, pasted: bool, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() || self.closed(cx).is_some() {
            return;
        }
        let look = cx.background_spawn(async move {
            paths.into_iter().map(|p| inspect(p, as_document, pasted)).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = look.await;
            this.update_in(cx, |this, window, cx| {
                let (good, bad): (Vec<_>, Vec<_>) = found.into_iter().partition(Result::is_ok);
                let bad: Vec<String> = bad.into_iter().filter_map(Result::err).collect();
                match bad.as_slice() {
                    [] => {}
                    [one] => nav::toast(nav::Toast::error(one.clone()), window, cx),
                    [one, rest @ ..] => nav::toast(
                        nav::Toast::error(format!("{one} {} more could not be added.", rest.len())),
                        window,
                        cx,
                    ),
                }
                let good: Vec<Item> = good.into_iter().filter_map(Result::ok).collect();
                if good.is_empty() {
                    return;
                }
                this.leave_edit(window, cx);
                this.popup = None;
                if this.tray.is_empty() {
                    this.selected = 0;
                }
                this.tray.extend(good);
                this.update_placeholder(window, cx);
                this.focus(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Takes pictures and files from the clipboard. False leaves the paste to the text field.
    pub(super) fn paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Office copies a picture of the text along with the text; the text is what was meant.
        let has_text = item.entries().iter().any(|e| matches!(e, ClipboardEntry::String(s) if !s.text().trim().is_empty()));
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => {
                    self.offer(paths.paths().to_vec(), false, false, window, cx);
                    return true;
                }
                ClipboardEntry::Image(image) if !has_text => {
                    let ext = match image.format {
                        gpui::ImageFormat::Png => "png",
                        gpui::ImageFormat::Jpeg => "jpg",
                        gpui::ImageFormat::Webp => "webp",
                        gpui::ImageFormat::Gif => "gif",
                        _ => continue,
                    };
                    let bytes = image.bytes.clone();
                    let dir = cx.hub().read(cx).media_dir();
                    let path = dir.join(format!("pasted-{}.{ext}", chrono::Local::now().format("%Y%m%d-%H%M%S%3f")));
                    let write = cx.background_spawn({
                        let path = path.clone();
                        async move { std::fs::create_dir_all(dir).and_then(|_| std::fs::write(path, bytes)) }
                    });
                    cx.spawn_in(window, async move |this, cx| {
                        let written = write.await;
                        this.update_in(cx, |this, window, cx| match written {
                            Ok(()) => this.offer(vec![path], false, true, window, cx),
                            Err(e) => nav::toast(nav::Toast::error(format!("The picture could not be pasted: {e}")), window, cx),
                        })
                        .ok();
                    })
                    .detach();
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    /// Shows another item's caption in the field.
    pub(super) fn select(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if at == self.selected || at >= self.tray.len() {
            return;
        }
        self.keep_caption(cx);
        self.selected = at;
        let caption = self.tray[at].caption.clone();
        self.set_text(caption.as_str(), window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn keep_caption(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().to_string();
        if let Some(item) = self.tray.get_mut(self.selected) {
            item.caption = text;
        }
    }

    pub(super) fn remove(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if at >= self.tray.len() {
            return;
        }
        self.keep_caption(cx);
        let gone = self.tray.remove(at);
        discard(vec![gone.clone()], cx);
        if self.tray.is_empty() {
            // What was written stays, as an ordinary message again.
            self.set_text(gone.caption.as_str(), window, cx);
        } else if at <= self.selected {
            self.selected = if at < self.selected { self.selected - 1 } else { at.min(self.tray.len() - 1) };
            let caption = self.tray[self.selected].caption.clone();
            self.set_text(caption.as_str(), window, cx);
        }
        self.update_placeholder(window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    /// Opens a photo of the tray in the editor. What comes out of it takes its place.
    fn retouch(&mut self, at: usize, small: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(photo) = self.tray.get(at).map(|i| i.path.clone()) else { return };
        let (this, old) = (cx.weak_entity(), photo.clone());
        let put = move |new: Option<PathBuf>, window: &mut Window, cx: &mut App| {
            let Some(new) = new.and_then(|path| inspect(path, false, true).ok()) else { return };
            this.update(cx, |this, cx| {
                let Some(item) = this.tray.iter_mut().find(|i| i.path == old) else { return discard(vec![new.clone()], cx) };
                let gone = std::mem::replace(item, Item { caption: item.caption.clone(), as_document: item.as_document, ..new.clone() });
                discard(vec![gone], cx);
                this.focus(window, cx);
                cx.notify();
            })
            .ok();
        };
        editor::open(photo, Some(small), put, window, cx);
    }

    pub(super) fn clear_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        discard(std::mem::take(&mut self.tray), cx);
        self.selected = 0;
        self.update_placeholder(window, cx);
        cx.notify();
    }

    pub(super) fn render_tray(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let t = &look.t;
        let total: u64 = self.tray.iter().map(|i| i.size).sum();
        let visual = self.tray.iter().any(|i| i.shape != Shape::Other);
        let as_files = self.tray.iter().filter(|i| i.shape != Shape::Other).all(|i| i.as_document);
        let this = cx.weak_entity();
        col()
            .gap(px(8.))
            .px(px(12.))
            .pt(px(10.))
            .pb(px(8.))
            .child(
                row()
                    .gap(px(10.))
                    .child(grow().child(
                        hint(format!("{}, {}", fmt::plural(self.tray.len(), "file"), human_size(total)), cx).whitespace_nowrap(),
                    ))
                    .when(visual, |el| {
                        el.child(
                            row().gap(px(8.)).child(hint("Send as file", cx).whitespace_nowrap()).child(switch(
                                "as-file",
                                "Send as file",
                                as_files,
                                move |on, _, cx| {
                                    this.update(cx, |this, cx| {
                                        for item in this.tray.iter_mut().filter(|i| i.shape != Shape::Other) {
                                            item.as_document = on;
                                        }
                                        cx.notify();
                                    })
                                    .ok();
                                },
                            )),
                        )
                    })
                    .child(icon_button("clear-tray", "x", "Remove all").size(26., 15.).on_click(
                        cx.listener(|this, _: &ClickEvent, window, cx| this.clear_tray(window, cx)),
                    )),
            )
            .child(
                div().id("tray").w_full().overflow_x_scroll().child(
                    row()
                        .gap(px(8.))
                        .pt(px(4.))
                        .pr(px(6.))
                        .children(self.tray.iter().enumerate().map(|(i, item)| self.render_item(i, item, look, cx)))
                        .child(
                            div()
                                .id("tray-add")
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(64.))
                                .rounded(px(10.))
                                .border_1()
                                .border_dashed()
                                .border_color(t.text3)
                                .cursor_pointer()
                                .tab_index(0)
                                .role(Role::Button)
                                .aria_label("Add more files")
                                .tooltip(tip("Add more files", None))
                                .hover({
                                    let hover = t.hover;
                                    move |s| s.bg(hover)
                                })
                                .focus_visible({
                                    let ring = t.accent;
                                    move |s| s.border_color(ring)
                                })
                                .child(icon("plus", 18., t.text2))
                                .on_click(cx.listener(|this, _, window, cx| this.choose(false, window, cx))),
                        ),
                ),
            )
            .into_any_element()
    }

    fn render_item(&self, i: usize, item: &Item, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let t = &look.t;
        let on = i == self.selected;
        let thumb = item.shape == Shape::Picture && !item.as_document;
        let (place, track) = anchor();
        let (by_key, by_click) = (place.clone(), place);
        let editable = thumb && editor::can_edit(&item.path);
        let group = format!("tray-{i}");
        let (hover, ring) = (t.hover, t.accent);
        div()
            .relative()
            .flex_none()
            .group(group.clone())
            .child(
                div()
                    .id(("item", i))
                    .flex()
                    .items_center()
                    .h(px(64.))
                    .rounded(px(10.))
                    .border_2()
                    .border_color(if on { t.accent } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(ring))
                    .role(Role::Button)
                    .aria_label(item.name.clone())
                    .aria_selected(on)
                    .map(|el| {
                        if thumb {
                            el.w(px(64.)).child(img(item.path.clone()).size_full().rounded(px(8.)).object_fit(ObjectFit::Cover))
                        } else {
                            el.w(px(196.)).px(px(10.)).gap(px(9.)).bg(t.field).hover(move |s| s.bg(hover)).child(icon(
                                if item.shape == Shape::Video && !item.as_document { "video-camera-fill" } else { icon_for(&item.name) },
                                26.,
                                t.accent_ink,
                            ))
                            .child(
                                grow()
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(13.))
                                            .line_height(px(17.))
                                            .child(shown(&item.name, cx)),
                                    )
                                    .child(div().text_size(px(11.)).line_height(px(15.)).text_color(t.text2).child(human_size(item.size))),
                            )
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.select(i, window, cx)))
                    .when(editable, |el| {
                        el.child(track).on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                            if matches!(e.keystroke.key.as_str(), "enter" | "e") && !e.keystroke.modifiers.modified() {
                                cx.stop_propagation();
                                this.retouch(i, by_key.get(), window, cx)
                            }
                        }))
                    }),
            )
            .when(editable, |el| {
                el.child(
                    div()
                        .id(("edit", i))
                        .absolute()
                        .bottom(px(5.))
                        .right(px(5.))
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(12.))
                        .bg(gpui::black().opacity(0.55))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .cursor_pointer()
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(format!("Edit {}", item.name))
                        .tooltip(tip("Edit", Some("E")))
                        .hover(|s| s.bg(gpui::black().opacity(0.8)))
                        .focus_visible(move |s| s.border_color(ring))
                        .child(icon("pencil-simple", 14., gpui::white()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.retouch(i, by_click.get(), window, cx)
                        })),
                )
            })
            .child(
                div()
                    .id(("remove", i))
                    .absolute()
                    .top(px(-4.))
                    .right(px(-4.))
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(t.popover)
                    .border_1()
                    .border_color(t.line)
                    .shadow_sm()
                    .cursor_pointer()
                    .tab_index(0)
                    .role(Role::Button)
                    .aria_label(format!("Remove {}", item.name))
                    .tooltip(tip("Remove", on.then_some("Del")))
                    .when(!on, |el| el.opacity(0.).group_hover(group, |s| s.opacity(1.)))
                    .focus_visible(move |s| s.opacity(1.).border_color(ring))
                    .child(icon("x-bold", 10., t.text))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.remove(i, window, cx)
                    })),
            )
            .into_any_element()
    }
}

/// Pasted pictures that were not sent leave nothing behind.
fn discard(items: Vec<Item>, cx: &mut Context<Composer>) {
    let paths: Vec<_> = items.into_iter().filter(|i| i.pasted).map(|i| i.path).collect();
    if !paths.is_empty() {
        cx.background_spawn(async move {
            for path in paths {
                let _ = std::fs::remove_file(path);
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_refused_with_a_reason() {
        assert!(refuse("a.zip", LARGEST).is_ok());
        assert!(refuse("a.zip", LARGEST + 1).unwrap_err().contains("up to 2 GB"));
        assert!(refuse("a.txt", 0).unwrap_err().contains("empty"));
        assert!(inspect(std::env::temp_dir(), false, false).unwrap_err().contains("is a folder"));
        assert!(inspect("Z:/none/x.png".into(), false, false).is_err());
    }

    #[test]
    fn only_pictures_whatsapp_shows_count_as_pictures() {
        assert_eq!(shape_of(Path::new("a.JPG")), Shape::Picture);
        assert_eq!(shape_of(Path::new("a.svg")), Shape::Other);
        assert_eq!(shape_of(Path::new("a.mp4")), Shape::Video);
        assert_eq!(shape_of(Path::new("no-extension")), Shape::Other);
        assert_eq!((icon_for("x.tar.GZ"), icon_for("x")), ("file-zip", "file"));
    }
}
