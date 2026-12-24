//! Files waiting to be sent, shown above the text with a caption each.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, ClipboardItem, Context, InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement,
    Pixels, Role, StatefulInteractiveElement, Styled, StyledImage, Window, div, img, prelude::FluentBuilder, px,
};

use super::Composer;
use crate::hub::ActiveHub;
use crate::model::{Kind, human_size};
use crate::settings::{ActiveSettings, change};
use crate::theme::Look;
use crate::ui::kit::*;
use crate::ui::paste::{self, Pasted};
use crate::ui::{editor, fmt, nav};
use crate::wa::live::media;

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
    /// Width and height of a picture.
    pub pixels: (u32, u32),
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
    let pixels = if shape == Shape::Picture { media::pixels(&path).unwrap_or_default() } else { (0, 0) };
    Ok(Item { path, name, size: about.len(), pixels, shape, caption: String::new(), as_document, pasted })
}

impl Item {
    /// What it is sent as.
    fn kind(&self) -> Kind {
        media::choose(media::mime_of(&self.path), self.as_document)
    }
    /// A photo that is made smaller unless it goes out in HD.
    fn is_large(&self) -> bool {
        self.kind() == Kind::Image && media::is_large(self.pixels)
    }
}

/// What photos weigh when they are sent, in the usual size and in HD, by their file and its size. Nothing is
/// known of one that cannot be read, which goes out as it is.
pub(super) type Weights = std::collections::HashMap<(PathBuf, u64), Option<[u64; 2]>>;

/// What all of it weighs on the way out, once that is known.
fn weight(tray: &[Item], weights: &Weights, hd: bool) -> Option<u64> {
    let one = |item: &Item| match item.kind() {
        Kind::Image => weights.get(&(item.path.clone(), item.size)).map(|w| w.map_or(item.size, |w| w[hd as usize])),
        _ => Some(item.size),
    };
    tray.iter().map(one).sum()
}

/// A photo or a video that is alone can be sent to be viewed once.
pub(super) fn offers_once(tray: &[Item]) -> bool {
    matches!(tray, [one] if matches!(one.kind(), Kind::Image | Kind::Video))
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
                let once = this.is_once();
                this.tray.extend(good);
                if once && !this.is_once() {
                    let why = "Only one photo or video at a time can be viewed once. These are sent as usual.";
                    nav::toast(nav::Toast::new(why).icon("view-once").slot("once"), window, cx);
                }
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
        let (bytes, ext) = match paste::read(item) {
            Some(Pasted::Picture(bytes, ext)) => (bytes, ext),
            Some(Pasted::Files(paths)) => {
                self.offer(paths, false, false, window, cx);
                return true;
            }
            None => return false,
        };
        let dir = cx.hub().read(cx).media_dir();
        let write = cx.background_spawn(async move { paste::keep(&dir, &bytes, ext) });
        cx.spawn_in(window, async move |this, cx| {
            let written = write.await;
            this.update_in(cx, |this, window, cx| match written {
                Ok(path) => this.offer(vec![path], false, true, window, cx),
                Err(e) => nav::toast(nav::Toast::error(format!("The picture could not be pasted: {e}")), window, cx),
            })
            .ok();
        })
        .detach();
        true
    }

    /// Finds out what the photos in the tray will weigh, one after the other.
    pub(super) fn weigh(&mut self, cx: &mut Context<Self>) {
        if self.weighing.is_some() {
            return;
        }
        let known = |i: &&Item| i.kind() == Kind::Image && !self.weights.contains_key(&(i.path.clone(), i.size));
        let Some(photo) = self.tray.iter().find(known).map(|i| (i.path.clone(), i.size)) else { return };
        let path = photo.0.clone();
        let work = cx.background_spawn(async move { media::weigh(&path) });
        self.weighing = Some(cx.spawn(async move |this, cx| {
            let weight = work.await;
            this.update(cx, |this, cx| {
                this.weights.insert(photo, weight);
                this.weighing = None;
                cx.notify()
            })
            .ok();
        }));
    }

    /// Whether what is about to be sent can be opened once only.
    pub(super) fn is_once(&self) -> bool {
        self.once && (self.voice.is_some() || offers_once(&self.tray))
    }

    /// Beside the caption of a photo or a video, and in the strip of a recording: it can be opened once.
    pub(super) fn once_button(&self, size: f32, cx: &mut Context<Self>) -> Option<IconButton> {
        let heard = self.voice.is_some();
        (heard || offers_once(&self.tray)).then(|| {
            let label = match (heard, self.is_once()) {
                (false, false) => "View once",
                (false, true) => "View once is on",
                (true, false) => "Play once",
                (true, true) => "Play once is on",
            };
            icon_button("once", "view-once", label).round().size(size, 20.).active(self.is_once()).on_click(cx.listener(|this, _, _, cx| {
                this.once = !this.once;
                cx.notify()
            }))
        })
    }

    /// Between the usual size of photos and a larger one, for a photo that makes a difference to. It stays as it
    /// is put for the next ones.
    fn hd_switch(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tray.iter().any(Item::is_large) {
            return None;
        }
        let sizes = [false, true].map(|hd| weight(&self.tray, &self.weights, hd).map(human_size));
        let about = match sizes {
            [Some(usual), Some(hd)] => format!("{hd} in HD, {usual} in the usual size"),
            _ => format!("Up to {} pixels instead of {}", media::HD.0, media::USUAL.0),
        };
        let switch = switch("hd-photos", "Send photos in HD", cx.settings().hd_photos, |on, _, cx| change(cx, |s| s.hd_photos = on));
        Some(row().id("hd").gap(px(8.)).tooltip(tip(about, None)).child(hint("HD", cx)).child(switch).into_any_element())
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
        self.once &= !self.tray.is_empty();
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
        self.once = false;
        self.selected = 0;
        self.update_placeholder(window, cx);
        cx.notify();
    }

    pub(super) fn render_tray(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let t = &look.t;
        let files = fmt::plural(self.tray.len(), "file");
        let total = weight(&self.tray, &self.weights, cx.settings().hd_photos).map(human_size);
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
                    // In the narrowest window the switches do not fit beside the number.
                    .flex_wrap()
                    .justify_end()
                    .gap_x(px(10.))
                    .gap_y(px(4.))
                    .child(div().flex_1().min_w(px(100.)).child(
                        hint(total.map_or(files.clone(), |size| format!("{files}, {size}")), cx).whitespace_nowrap(),
                    ))
                    .children(self.hd_switch(cx))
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
                                .focus_visible(ring(t.accent_ink))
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
        let hover = t.hover;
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
                    // The accent says which one is chosen.
                    .focus_visible({
                        let ink = t.text;
                        move |s| s.border_color(ink)
                    })
                    .role(Role::Button)
                    .aria_label(item.name.clone())
                    .aria_toggled(on.into())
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
                        .focus_visible(ring(gpui::white()))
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
                    .focus_visible({
                        let line = ring(t.accent_ink);
                        move |s| line(s.opacity(1.))
                    })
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

    fn item(name: &str, pixels: (u32, u32), as_document: bool) -> Item {
        let path = PathBuf::from(name);
        Item { shape: shape_of(&path), path, name: name.into(), size: 5_000, pixels, caption: String::new(), as_document, pasted: false }
    }

    #[test]
    fn view_once_is_offered_for_one_photo_or_video() {
        for name in ["a.jpg", "a.png", "a.webp", "a.mp4", "a.mov"] {
            assert!(offers_once(&[item(name, (0, 0), false)]), "{name}");
            assert!(!offers_once(&[item(name, (0, 0), true)]), "{name} as a file");
        }
        // Shown as pictures here, but phones get them as documents.
        for name in ["a.gif", "a.mkv", "a.pdf", "a.mp3"] {
            assert!(!offers_once(&[item(name, (0, 0), false)]), "{name}");
        }
        assert!(!offers_once(&[]) && !offers_once(&[item("a.jpg", (0, 0), false), item("b.jpg", (0, 0), false)]));
    }

    #[test]
    fn hd_is_offered_for_what_the_usual_size_makes_smaller() {
        assert!(item("a.jpg", (4032, 3024), false).is_large() && item("a.png", (900, 1601), false).is_large());
        assert!(!item("a.jpg", (1600, 1200), false).is_large());
        assert!(!item("a.jpg", (4032, 3024), true).is_large(), "a file goes out as it is");
        assert!(!item("a.gif", (4032, 3024), false).is_large());
    }

    #[test]
    fn the_size_said_is_the_size_that_is_sent() {
        let tray = [item("a.jpg", (4032, 3024), false), item("b.pdf", (0, 0), false)];
        let mut weights = Weights::new();
        assert_eq!(weight(&tray, &weights, true), None, "not known yet");
        weights.insert(("a.jpg".into(), 5_000), Some([400, 2_900]));
        assert_eq!((weight(&tray, &weights, false), weight(&tray, &weights, true)), (Some(5_400), Some(7_900)));
        weights.insert(("a.jpg".into(), 5_000), None);
        assert_eq!(weight(&tray, &weights, true), Some(10_000), "one that cannot be read goes as it is");
        assert_eq!(weight(&[item("a.jpg", (4032, 3024), true)], &Weights::new(), true), Some(5_000));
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
