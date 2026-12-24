//! Everything in a bubble that is not text: pictures, voice notes, files, places, people, polls.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, Bounds, Div, FontWeight, Hsla, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, canvas, div,
    img, prelude::FluentBuilder, px, relative, size,
};

use super::bubble::{Colors, Ctx, asks_for_menu};
use super::text;
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};
use crate::wa::{Command, Policy};

/// Largest picture in a conversation.
const MAX: (f32, f32) = (330., 380.);
const BARS: usize = 48;

/// Scales a picture into the space for one, keeping its shape as far as it stays usable.
pub fn fit(width: u32, height: u32) -> (f32, f32) {
    if width == 0 || height == 0 {
        return (280., 210.);
    }
    let (w, h) = (width as f32, height as f32);
    let scale = (MAX.0 / w).min(MAX.1 / h).min(1.);
    ((w * scale).max(150.), (h * scale).max(90.))
}

/// Files that run something when they are opened, or lead to something that does.
pub fn is_risky(name: &str) -> bool {
    const RISKY: &[&str] = &[
        // programs and installers
        "exe", "com", "scr", "pif", "msi", "msp", "mst", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "application",
        "appref-ms", "gadget", "jar", "jnlp", "diagcab", "xll",
        // scripts
        "bat", "cmd", "ps1", "psm1", "psd1", "ps1xml", "js", "jse", "vbs", "vbe", "wsf", "wsh", "wsc", "sct", "hta", "py", "pyw",
        // parts of Windows, its settings, shortcuts and help
        "msc", "cpl", "inf", "reg", "scf", "lnk", "url", "website", "settingcontent-ms", "library-ms", "search-ms", "chm", "hlp",
        // disks, which hide the mark of files from the internet
        "iso", "img", "vhd", "vhdx",
        // documents with macros
        "docm", "dotm", "xlsm", "xltm", "xlam", "pptm", "potm", "ppsm", "ppam", "sldm",
    ];
    // Windows ignores trailing dots and spaces, so "setup.exe. " still runs.
    let name = name.trim_end_matches(['.', ' ']);
    name.rsplit_once('.').is_some_and(|(_, e)| RISKY.contains(&e.to_ascii_lowercase().as_str()))
}

/// Bars of a voice note, whatever number the sender drew.
pub fn bars(wave: &[u8], n: usize) -> Vec<f32> {
    if wave.is_empty() {
        return vec![0.12; n];
    }
    let top = wave.iter().copied().max().unwrap_or(1).max(1) as f32;
    (0..n)
        .map(|i| {
            let from = i * wave.len() / n;
            let to = ((i + 1) * wave.len() / n).max(from + 1).min(wave.len());
            (wave[from..to].iter().copied().max().unwrap_or(0) as f32 / top).max(0.1)
        })
        .collect()
}

pub fn open_file(path: &str, name: &str, window: &mut Window, cx: &mut App) {
    let go = {
        let path = path.to_owned();
        move |window: &mut Window, cx: &mut App| {
            if let Err(error) = open::that_detached(&path) {
                nav::toast(nav::Toast::error(format!("This file could not be opened: {error}")), window, cx);
            }
        }
    };
    if is_risky(name) || is_risky(path) {
        nav::confirm(
            format!("Open “{name}”?"),
            "This file can run programs on your computer. Only open it if you know what it is and trust who sent it.",
            "Open file",
            go,
            window,
            cx,
        );
    } else {
        go(window, cx);
    }
}

pub fn show_in_folder(path: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let arg = format!("/select,\"{}\"", path.replace('/', "\\"));
        if let Err(error) = std::process::Command::new("explorer").raw_arg(arg).spawn() {
            log::warn!("showing a file: {error}");
        }
    }
    #[cfg(not(windows))]
    if let Some(dir) = Path::new(path).parent() {
        open::that_detached(dir).ok();
    }
}

/// A name to save under, also for pictures, which have none.
pub fn file_name(m: &Message) -> String {
    let media = m.detail.media.as_ref();
    if let Some(name) = media.map(|x| x.file_name.as_str()).filter(|n| !n.is_empty()) {
        return name.to_owned();
    }
    let ext = media.and_then(|x| x.path.as_deref()).and_then(|p| Path::new(p).extension()).and_then(|e| e.to_str()).unwrap_or("bin");
    format!("{} {}.{ext}", m.kind.label(), fmt::local(m.ts).format("%Y-%m-%d %H.%M.%S"))
}

pub fn save_as(m: &Message, window: &mut Window, cx: &mut App) {
    let Some(from) = m.detail.media.as_ref().and_then(|x| x.path.clone()) else { return };
    let ask = rfd::AsyncFileDialog::new().set_file_name(file_name(m)).save_file();
    window
        .spawn(cx, async move |cx| {
            let Some(to) = ask.await else { return };
            let to = to.path().to_owned();
            let done = cx.background_spawn(async move { std::fs::copy(from, to) }).await;
            cx.update(|window, cx| match done {
                Ok(_) => nav::toast(nav::Toast::new("Saved"), window, cx),
                Err(error) => nav::toast(nav::Toast::error(format!("This could not be saved: {error}")), window, cx),
            })
            .ok();
        })
        .detach();
}

fn path_of(m: &Message) -> Option<&str> {
    m.detail.media.as_ref()?.path.as_deref()
}

fn download(m: &Arc<Message>) -> impl Fn(&mut App) + 'static {
    let (chat, id) = (m.chat.clone(), m.id.clone());
    move |cx| cx.hub().update(cx, |h, cx| h.download(&chat, &id, cx))
}

/// Asks once for a file that belongs on screen, when the preferences allow it for its kind and size.
fn fetch(ctx: &Ctx, m: &Arc<Message>, cx: &mut App) {
    if ctx.view.is_none() || path_of(m).is_some() || ctx.asked.borrow().contains(&m.id) {
        return;
    }
    let size = m.detail.media.as_ref().map_or(0, |x| x.size);
    if Policy::of(cx.settings()).downloads(m.kind, size) {
        ctx.asked.borrow_mut().insert(m.id.clone());
        cx.defer(download(m));
    }
}

fn is_loading(m: &Message, cx: &App) -> bool {
    cx.hub().read(cx).is_downloading(&m.chat, &m.id)
}

// ---- pictures ---------------------------------------------------------------------------------

/// The small preview first and the real picture over it once it is there.
fn picture(ctx: &Ctx, m: &Arc<Message>, w: f32, h: f32, radius: f32, hide: bool, cx: &App) -> Div {
    let t = &ctx.look.t;
    let base = div().relative().flex_none().size_full().max_w(px(w)).w(px(w)).h(px(h)).rounded(px(radius)).bg(t.text.opacity(0.08));
    if hide {
        return base.flex().items_center().justify_center().child(icon("eye-slash", 24., t.text3));
    }
    let blank = ctx.thumb(&m.chat, &m.id, m.has_thumb, cx);
    let file = path_of(m).filter(|_| m.kind == Kind::Image || (m.kind == Kind::Gif && is_picture(path_of(m)))).map(PathBuf::from);
    let none = blank.is_none() && file.is_none();
    base.when(none, |el| el.flex().items_center().justify_center().child(icon(m.kind.icon().unwrap_or("image"), 28., t.text3)))
        .when_some(blank, |el, i| el.child(img(i).absolute().inset_0().size_full().rounded(px(radius)).object_fit(ObjectFit::Cover)))
        .when_some(file, |el, p| el.child(img(p).absolute().inset_0().size_full().rounded(px(radius)).object_fit(ObjectFit::Cover)))
}

fn is_picture(path: Option<&str>) -> bool {
    path.and_then(|p| p.rsplit_once('.')).is_some_and(|(_, e)| ["gif", "webp", "png", "jpg", "jpeg"].contains(&e.to_ascii_lowercase().as_str()))
}

/// A dark round mark in the middle of a picture.
fn badge(child: impl IntoElement) -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(48.)).rounded_full().bg(gpui::black().opacity(0.5)).flex().items_center().justify_center().child(child))
}

fn label_on_picture(text: String, glyph: &str) -> Div {
    row()
        .absolute()
        .left(px(6.))
        .bottom(px(6.))
        .gap(px(4.))
        .h(px(20.))
        .px(px(7.))
        .rounded(px(10.))
        .bg(gpui::black().opacity(0.5))
        .text_size(px(11.))
        .text_color(gpui::white())
        .child(icon(glyph, 12., gpui::white()))
        .child(text)
}

fn state_on_picture(m: &Arc<Message>, cx: &App) -> Option<Div> {
    let white = gpui::white();
    if is_loading(m, cx) {
        return Some(badge(spinner(24., white, cx)));
    }
    if m.kind == Kind::Image {
        return path_of(m).is_none().then(|| badge(icon("download-simple", 22., white)));
    }
    let glyph = if path_of(m).is_none() { "download-simple" } else if m.kind == Kind::Gif { "gif" } else { "play-fill" };
    Some(badge(icon(glyph, 22., white)))
}

fn see(ctx: &Ctx, m: &Arc<Message>, at: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let (m, live) = (m.clone(), ctx.view.is_some());
    move |_, window, cx| {
        if !live || crate::ui::chat::is_choosing(&m.chat, cx) {
            return;
        }
        if path_of(&m).is_none() {
            download(&m)(cx)
        } else {
            nav::viewer(m.chat.clone(), m.id.clone(), Some(at.get()), window, cx)
        }
    }
}

/// The line around a picture that has the keyboard, in the space it has to the edge of its bubble or to the next one.
fn framed(ctx: &Ctx, key: &str, radius: f32, c: &Colors) -> Option<Div> {
    (ctx.on.as_deref() == Some(key)).then(|| around(radius, 1., c.link))
}

pub fn visual(ctx: &Ctx, m: &Arc<Message>, c: &Colors, radius: f32, hide: bool, cx: &mut App) -> AnyElement {
    let media = m.detail.media.clone().unwrap_or_default();
    let (w, h) = fit(media.width, media.height);
    fetch(ctx, m, cx);
    let (at, track) = anchor();
    let key = format!("pic-{}", m.id);
    div()
        .id(SharedString::from(key.clone()))
        .relative()
        .w(px(w))
        .max_w_full()
        .cursor_pointer()
        .role(Role::Button)
        .aria_label(format!("{} from {}", m.kind.label(), m.sender_name))
        .track_focus(&ctx.stop(&key, cx))
        .child(picture(ctx, m, w, h, radius, hide, cx))
        .child(track)
        .children(framed(ctx, &key, radius, c))
        .when(!hide, |el| {
            el.children(state_on_picture(m, cx)).when(m.kind == Kind::Video && media.seconds > 0, |el| {
                el.child(label_on_picture(clock(media.seconds), "video-camera-fill"))
            })
        })
        .on_click(see(ctx, m, at))
        .into_any_element()
}

/// Up to four pictures as one, the rest counted on the last.
pub fn album(ctx: &Ctx, list: &[Arc<Message>], c: &Colors, radius: f32, hide: bool, cx: &mut App) -> AnyElement {
    const W: f32 = 320.;
    const GAP: f32 = 3.;
    let half = (W - GAP) / 2.;
    let more = list.len().saturating_sub(4);
    let mut cell = |i: usize, w: f32, h: f32| {
        let m = &list[i];
        fetch(ctx, m, cx);
        // A picture has a menu of its own; the last one, which stands for more, and the frame have that of all.
        let (view, one) = (ctx.view.clone().filter(|_| i < 3 || more == 0), m.clone());
        let (at, track) = anchor();
        let (key, place) = (format!("pic-{}", m.id), at.clone());
        div()
            .id(SharedString::from(key.clone()))
            .relative()
            .cursor_pointer()
            .role(Role::Button)
            .aria_label(format!("{} {} of {}", m.kind.label(), i + 1, list.len()))
            .track_focus(&ctx.stop(&key, cx))
            .child(picture(ctx, m, w, h, radius.min(8.), hide, cx))
            .child(track)
            .children(framed(ctx, &key, radius.min(8.), c))
            .when(i == 3 && more > 0, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(radius.min(8.)))
                        .bg(gpui::black().opacity(0.5))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui::white())
                        .child(format!("+{more}")),
                )
            })
            .when(!hide && !(i == 3 && more > 0) && (m.kind != Kind::Image || path_of(m).is_none()), |el| el.children(state_on_picture(m, cx)))
            .on_click(see(ctx, m, at))
            .when_some(view, |el, view| {
                let (view2, two) = (view.clone(), one.clone());
                el.on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                    if !crate::ui::chat::is_choosing(&one.chat, cx) {
                        cx.stop_propagation();
                        view.update(cx, |v, cx| v.menu_of_one(&one, e.position.into(), window, cx)).ok();
                    }
                })
                .on_key_down(move |e: &KeyDownEvent, window, cx| {
                    if asks_for_menu(e) && !crate::ui::chat::is_choosing(&two.chat, cx) {
                        cx.stop_propagation();
                        view2.update(cx, |v, cx| v.menu_of_one(&two, place.get().into(), window, cx)).ok();
                    }
                })
            })
    };
    let body = if list.len() == 3 {
        row()
            .gap(px(GAP))
            .child(cell(0, half, half * 1.5))
            .child(col().gap(px(GAP)).child(cell(1, half, (half * 1.5 - GAP) / 2.)).child(cell(2, half, (half * 1.5 - GAP) / 2.)))
    } else {
        let (a, b, c, d) = (cell(0, half, half * 0.8), cell(1, half, half * 0.8), cell(2, half, half * 0.8), cell(3, half, half * 0.8));
        col().gap(px(GAP)).child(row().gap(px(GAP)).child(a).child(b)).child(row().gap(px(GAP)).child(c).child(d))
    };
    body.into_any_element()
}

pub fn sticker(ctx: &Ctx, m: &Arc<Message>, hide: bool, cx: &mut App) -> AnyElement {
    fetch(ctx, m, cx);
    let t = &ctx.look.t;
    let blank = ctx.thumb(&m.chat, &m.id, m.has_thumb, cx);
    let file = path_of(m).map(PathBuf::from);
    let missing = hide || (blank.is_none() && file.is_none());
    div()
        .size(px(150.))
        .relative()
        .when(missing, |el| {
            el.rounded(px(16.)).bg(t.field).flex().items_center().justify_center().child(icon("sticker", 32., t.text3))
        })
        .when(!hide, |el| match (file, blank) {
            (Some(p), _) => el.child(img(p).size_full().object_fit(ObjectFit::Contain)),
            (None, Some(i)) => el.child(img(i).size_full().object_fit(ObjectFit::Contain)),
            _ => el,
        })
        .into_any_element()
}

// ---- sound ------------------------------------------------------------------------------------

fn round_play(id: String, playing: bool, loading: bool, missing: bool, c: &Colors, f: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    if loading {
        return div().size(px(38.)).flex_none().flex().items_center().justify_center().child(spinner(20., c.accent, cx)).into_any_element();
    }
    let (glyph, label) = match (missing, playing) {
        (true, _) => ("download-simple", "Download"),
        (_, true) => ("pause-fill", "Pause"),
        _ => ("play-fill", "Play"),
    };
    icon_button(SharedString::from(id), glyph, label)
        .round()
        .size(38., 18.)
        .fill(c.accent)
        .color(c.on_accent)
        .ring(c.link)
        .on_click(move |_, window, cx| f(window, cx))
        .into_any_element()
}

fn play(ctx: &Ctx, m: &Arc<Message>) -> impl Fn(&mut Window, &mut App) + 'static {
    let (m, live) = (m.clone(), ctx.view.is_some());
    move |_, cx| {
        if !live {
            return;
        }
        match path_of(&m) {
            Some(p) => {
                let p = PathBuf::from(p);
                cx.hub().update(cx, |h, cx| h.toggle_voice(&m.chat, &m.id, &p, cx))
            }
            None => download(&m)(cx),
        }
    }
}

/// The waveform; pressing or dragging along it moves through the note.
fn wave(m: &Arc<Message>, media: &Media, share: Option<f32>, c: &Colors) -> AnyElement {
    let list = bars(&media.waveform, BARS);
    let (on, off, at) = (c.accent, c.quiet.opacity(0.45), share.unwrap_or(0.));
    let where_ = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let (set, get) = (where_.clone(), where_.clone());
    let (a, b) = (m.clone(), m.clone());
    let seek = |m: &Message, x: Pixels, b: Bounds<Pixels>, cx: &mut App| {
        if cx.hub().read(cx).voice(&m.chat, &m.id).is_some() && b.size.width > px(0.) {
            let share = ((x - b.left()) / b.size.width).clamp(0., 0.999);
            cx.hub().update(cx, |h, cx| h.seek_voice(share, cx));
        }
    };
    div()
        .id(SharedString::from(format!("wave-{}", m.id)))
        .h(px(26.))
        .w_full()
        .when(share.is_some(), |el| el.cursor_pointer())
        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
            seek(&a, e.position.x, get.get(), cx)
        })
        .on_mouse_move(move |e: &MouseMoveEvent, _, cx| {
            if e.pressed_button == Some(MouseButton::Left) {
                seek(&b, e.position.x, where_.get(), cx)
            }
        })
        .child(
            canvas(
                move |b, _, _| set.set(b),
                move |b, _, window, _| {
                    let step = f32::from(b.size.width) / BARS as f32;
                    let w = (step * 0.58).max(1.5);
                    for (i, v) in list.iter().enumerate() {
                        let h = (v * 24.).max(2.5);
                        let x = b.left() + px(i as f32 * step);
                        let at_y = b.center().y - px(h / 2.);
                        let played = (at * BARS as f32 - i as f32).clamp(0., 1.);
                        let colour = if share.is_some() && played > 0. { on.opacity(0.35 + 0.65 * played) } else { off };
                        window.paint_quad(gpui::fill(Bounds::new(gpui::point(x, at_y), size(px(w), px(h))), colour).corner_radii(px(w / 2.)));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

pub fn voice(ctx: &Ctx, m: &Arc<Message>, c: &Colors, cx: &mut App) -> AnyElement {
    fetch(ctx, m, cx);
    let media = m.detail.media.clone().unwrap_or_default();
    let state = if ctx.view.is_some() { cx.hub().read(cx).voice(&m.chat, &m.id) } else { None };
    let speed = cx.settings().voice_speed;
    let heard = m.status == Delivery::Played;
    let mic = if heard { c.read } else { c.quiet };
    let shown = match state {
        Some((share, _)) => clock((share * media.seconds as f32).round() as u32),
        None => clock(media.seconds),
    };
    let face = if ctx.view.is_some() { ctx.face(&m.sender, cx) } else { None };
    row()
        .w(px(290.))
        .max_w_full()
        .gap(px(10.))
        .child(
            div().relative().child(avatar(&m.sender, &m.sender_name, face.as_deref(), 38.)).child(
                div().absolute().right(px(-4.)).bottom(px(-3.)).p(px(1.5)).rounded_full().bg(c.fill).child(icon("microphone-fill", 13., mic)),
            ),
        )
        .child(round_play(format!("play-{}", m.id), state.is_some_and(|s| s.1), is_loading(m, cx) && ctx.view.is_some(), media.path.is_none() && ctx.view.is_some(), c, play(ctx, m), cx))
        .child(
            grow().pt(px(3.)).child(wave(m, &media, state.map(|s| s.0), c)).child(
                row().h(px(16.)).mt(px(1.)).text_size(px(11.)).text_color(c.quiet).child(shown).child(grow()),
            ),
        )
        .when(state.is_some(), |el| el.child(speed_chip(format!("speed-{}", m.id), speed, c.text, c.quiet.opacity(0.18))))
        .into_any_element()
}

pub fn speed_chip(id: String, speed: f32, ink: Hsla, bg: Hsla) -> AnyElement {
    let next = if speed < 1.25 { 1.5 } else if speed < 1.75 { 2. } else { 1. };
    div()
        .id(SharedString::from(id))
        .flex_none()
        .w(px(38.))
        .h(px(22.))
        .rounded(px(11.))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(ink))
        .role(Role::Button)
        .aria_label(format!("Playing at {speed} times the speed"))
        .tooltip(tip("Change speed", None))
        .child(format!("{speed}×"))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.hub().update(cx, |h, cx| h.set_voice_speed(next, cx))
        })
        .into_any_element()
}

pub fn audio(ctx: &Ctx, m: &Arc<Message>, c: &Colors, hide: bool, cx: &mut App) -> AnyElement {
    let media = m.detail.media.clone().unwrap_or_default();
    let state = cx.hub().read(cx).voice(&m.chat, &m.id);
    let name = if media.file_name.is_empty() { "Audio".into() } else { media.file_name.clone() };
    let time = match state {
        Some((share, _)) => format!("{} / {}", clock((share * media.seconds as f32) as u32), clock(media.seconds)),
        None => format!("{} · {}", clock(media.seconds), human_size(media.size)),
    };
    row()
        .w(px(270.))
        .max_w_full()
        .gap(px(10.))
        .child(round_play(format!("play-{}", m.id), state.is_some_and(|s| s.1), is_loading(m, cx), media.path.is_none(), c, play(ctx, m), cx))
        .child(
            grow()
                .child(one_line(text::say(name, c.veil(hide))).font_weight(FontWeight::MEDIUM).text_color(c.text))
                .child(
                    div().h(px(3.)).my(px(5.)).rounded(px(2.)).bg(c.quiet.opacity(0.25)).child(
                        div().h_full().rounded(px(2.)).bg(c.accent).w(relative(state.map_or(0., |s| s.0))),
                    ),
                )
                .child(div().text_size(px(11.)).text_color(c.quiet).child(time)),
        )
        .into_any_element()
}

fn one_line(text: AnyElement) -> Div {
    div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text)
}

// ---- files ------------------------------------------------------------------------------------

fn file_icon(ext: &str) -> &'static str {
    match ext {
        "pdf" => "file-pdf",
        "doc" | "docx" | "odt" | "rtf" => "file-doc",
        "xls" | "xlsx" | "ods" | "csv" => "file-xls",
        "ppt" | "pptx" | "odp" | "key" => "file-ppt",
        "zip" | "rar" | "7z" | "gz" | "tar" => "file-zip",
        "txt" | "md" => "file-text",
        "mp3" | "wav" | "ogg" | "m4a" | "flac" | "opus" => "file-audio",
        "mp4" | "mov" | "mkv" | "webm" | "avi" => "file-video",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "svg" => "file-image",
        "rs" | "js" | "ts" | "py" | "html" | "css" | "json" | "xml" | "sh" | "sql" => "file-code",
        _ => "file-fill",
    }
}

pub fn document(ctx: &Ctx, m: &Arc<Message>, c: &Colors, hide: bool, cx: &mut App) -> AnyElement {
    let media = m.detail.media.clone().unwrap_or_default();
    fetch(ctx, m, cx);
    let name = if media.file_name.is_empty() { "Document".into() } else { media.file_name.clone() };
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 5).unwrap_or_default();
    let glyph = file_icon(&ext);
    let tint = ctx.look.person(glyph, c.fill);
    let loading = is_loading(m, cx);
    let mut about = vec![];
    if !ext.is_empty() {
        about.push(ext.to_uppercase());
    }
    if media.size > 0 {
        about.push(human_size(media.size));
    }
    if media.pages > 0 {
        about.push(fmt::plural(media.pages as usize, "page"));
    }
    let end = if loading {
        spinner(18., c.accent, cx)
    } else {
        icon(if media.path.is_some() { "arrow-square-out" } else { "download-simple" }, 18., c.quiet).into_any_element()
    };
    let (msg, title, live) = (m.clone(), name.clone(), ctx.view.is_some());
    let wash = c.quiet.opacity(0.1);
    row()
        .id(SharedString::from(format!("doc-{}", m.id)))
        .w(px(300.))
        .max_w_full()
        .gap(px(10.))
        .p(px(8.))
        .rounded(px(8.))
        .bg(wash)
        .cursor_pointer()
        .hover(|s| s.bg(c.quiet.opacity(0.17)))
        .tab_index(0)
        .focus_visible(ring(c.link))
        .role(Role::Button)
        .aria_label(format!("{} {name}", if media.path.is_some() { "Open" } else { "Download" }))
        .child(div().size(px(40.)).flex_none().rounded(px(8.)).bg(tint.opacity(0.16)).flex().items_center().justify_center().child(icon(glyph, 24., tint)))
        .child(
            grow()
                .child(one_line(text::say(name, c.veil(hide))).font_weight(FontWeight::MEDIUM).text_color(c.text))
                .child(div().text_size(px(11.)).line_height(px(16.)).text_color(c.quiet).child(if loading { "Downloading".into() } else { about.join(" · ") })),
        )
        .child(end)
        .on_click(move |_, window, cx| {
            if !live || crate::ui::chat::is_choosing(&msg.chat, cx) {
                return;
            }
            match path_of(&msg) {
                Some(p) => open_file(p, &title, window, cx),
                None => download(&msg)(cx),
            }
        })
        .into_any_element()
}

// ---- cards ------------------------------------------------------------------------------------

/// A card inside a bubble: a mark, a title, a line below, and what can be done with it.
fn card(glyph: &str, title: String, about: String, actions: Vec<AnyElement>, c: &Colors, hide: bool) -> Div {
    col()
        .w(px(270.))
        .max_w_full()
        .gap(px(8.))
        .child(
            row()
                .gap(px(10.))
                .child(div().size(px(38.)).flex_none().rounded_full().bg(c.accent.opacity(0.16)).flex().items_center().justify_center().child(icon(glyph, 20., c.accent)))
                .child(
                    grow()
                        .child(div().font_weight(FontWeight::SEMIBOLD).line_height(px(18.)).line_clamp(2).text_color(c.text).child(text::say(title, c.veil(hide))))
                        .when(!about.is_empty(), |el| el.child(div().text_size(px(12.)).line_height(px(16.)).line_clamp(3).text_color(c.quiet).child(text::say(about, c.veil(hide))))),
                ),
        )
        .when(!actions.is_empty(), |el| {
            el.child(row().gap(px(6.)).pt(px(6.)).border_t_1().border_color(c.quiet.opacity(0.2)).children(actions))
        })
}

fn act(id: String, label: &'static str, c: &Colors, f: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let (ink, wash) = (c.link, c.quiet.opacity(0.14));
    div()
        .id(SharedString::from(id))
        .flex_1()
        .h(px(28.))
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .cursor_pointer()
        .hover(move |s| s.bg(wash))
        .tab_index(0)
        .focus_visible(ring(ink))
        .role(Role::Button)
        .aria_label(label)
        .child(label)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            f(window, cx)
        })
        .into_any_element()
}

pub fn location(m: &Message, c: &Colors, hide: bool) -> AnyElement {
    let l = m.detail.location.clone().unwrap_or_default();
    let place = format!("{:.5}, {:.5}", l.lat, l.lon);
    let title = if l.name.is_empty() { "Location".into() } else { l.name.clone() };
    let about = if l.address.is_empty() { place.clone() } else { format!("{}\n{place}", l.address) };
    let url = format!("https://www.openstreetmap.org/?mlat={0}&mlon={1}#map=16/{0}/{1}", l.lat, l.lon);
    card(
        "map-pin-fill",
        title,
        about,
        vec![
            act(format!("map-{}", m.id), "Open map", c, move |_, _| text::open_url(&url)),
            act(format!("coords-{}", m.id), "Copy coordinates", c, move |window, cx| nav::copy(place.clone(), "Coordinates", window, cx)),
        ],
        c,
        hide,
    )
    .into_any_element()
}

pub fn contacts(m: &Message, c: &Colors, hide: bool) -> AnyElement {
    col()
        .gap(px(10.))
        .children(m.detail.contacts.iter().enumerate().map(|(i, p)| {
            let (phone, call) = (p.phone.clone(), p.phone.clone());
            let actions = if phone.is_empty() {
                vec![]
            } else {
                vec![
                    act(format!("msg-{}-{i}", m.id), "Message", c, move |window, cx| crate::ui::chat::message_number(&call, window, cx)),
                    act(format!("num-{}-{i}", m.id), "Copy number", c, move |window, cx| nav::copy(phone.clone(), "Number", window, cx)),
                ]
            };
            card("user-fill", p.name.clone(), p.phone.clone(), actions, c, hide)
        }))
        .into_any_element()
}

pub fn event(m: &Message, c: &Colors, hide: bool, cx: &App) -> AnyElement {
    let when = m.detail.event_at.map(|at| fmt::moment(at, now(), cx.settings().clock_24h)).unwrap_or_default();
    let link = m.detail.link.clone().unwrap_or_default();
    let about = [when, link.title, link.description].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    let join = Some(link.url).filter(|u| !u.is_empty());
    let actions = join.map(|u| act(format!("event-{}", m.id), "Open call link", c, move |_, _| text::open_url(&u))).into_iter().collect();
    let title = if m.text.is_empty() { "Event".to_owned() } else { m.text.clone() };
    card("calendar-blank", title, about, actions, c, hide).into_any_element()
}

pub fn invite(m: &Message, c: &Colors, hide: bool) -> AnyElement {
    let url = m.detail.link.as_ref().map(|l| l.url.clone()).filter(|u| !u.is_empty());
    let title = if m.text.is_empty() { "Group invitation".to_owned() } else { m.text.clone() };
    let actions = url
        .map(|u| {
            act(format!("join-{}", m.id), "Join group", c, move |window, cx| {
                cx.hub().read(cx).send(Command::JoinGroup(u.clone()));
                nav::toast(nav::Toast::new("Asking to join the group").icon("users"), window, cx);
            })
        })
        .into_iter()
        .collect();
    let about = m.detail.link.as_ref().map(|l| l.description.clone()).filter(|d| !d.is_empty()).unwrap_or_else(|| "Invitation to a group".into());
    card("users-three-fill", title, about, actions, c, hide).into_any_element()
}

pub fn call(m: &Message, c: &Colors) -> AnyElement {
    let missed = !m.from_me && m.text.to_lowercase().contains("missed");
    let glyph = if missed { "phone-x" } else if m.from_me { "phone-outgoing" } else { "phone-incoming" };
    let ink = if missed { c.danger } else { c.accent };
    row()
        .gap(px(10.))
        .child(div().size(px(34.)).flex_none().rounded_full().bg(ink.opacity(0.15)).flex().items_center().justify_center().child(icon(glyph, 18., ink)))
        .child(div().text_color(c.text).child(if m.text.is_empty() { "Call".to_owned() } else { m.text.clone() }))
        .into_any_element()
}

/// What stands for a message that can be opened once. Of my own is known what it was, if it was sent from here.
fn once(m: &Message) -> &'static str {
    let mime = m.detail.media.as_ref().map_or("", |x| x.mime.as_str());
    match mime.split('/').next() {
        _ if !m.from_me => "View-once message. It can only be opened on your phone.",
        Some("image") => "You sent a photo that can be viewed once",
        Some("video") => "You sent a video that can be viewed once",
        Some("audio") => "You sent a voice message that can be played once",
        _ => "You sent a message that can be viewed once",
    }
}

/// One quiet line for what cannot be shown here.
pub fn explained(m: &Message, c: &Colors) -> AnyElement {
    let (glyph, line) = match m.kind {
        Kind::ViewOnce => ("view-once", once(m).to_owned()),
        _ if m.text == crate::wa::card::MASKED => ("device-mobile", m.text.clone()),
        // What cannot be read yet says so itself, until its content takes the place of this row.
        _ if !m.text.is_empty() => ("hourglass-medium", m.text.clone()),
        _ => ("question", "This kind of message is not supported yet. Open it on your phone.".to_owned()),
    };
    row()
        .gap(px(8.))
        .text_color(c.quiet)
        .child(icon(glyph, 18., c.quiet))
        .child(div().min_w_0().italic().child(line))
        .into_any_element()
}

// ---- polls ------------------------------------------------------------------------------------

/// Who chose an option, in words. Not hidden in discreet mode, like all of the message the pointer is on.
pub fn voters(votes: &[Vote], option: &str) -> String {
    let who: Vec<_> = votes.iter().filter(|v| v.options.iter().any(|o| o == option)).map(|v| v.voter_name.as_str()).collect();
    if who.is_empty() { "No votes yet".into() } else { who.join(", ") }
}

/// What my vote becomes after pressing `option`.
pub fn vote(mine: &[String], option: &str, selectable: u32) -> Vec<String> {
    let mut out: Vec<String> = mine.to_vec();
    if let Some(i) = out.iter().position(|o| o == option) {
        out.remove(i);
        return out;
    }
    out.push(option.to_owned());
    // The oldest choice gives way when only so many are allowed.
    if selectable > 0 && out.len() > selectable as usize {
        out.drain(..out.len() - selectable as usize);
    }
    out
}

pub fn poll(ctx: &Ctx, m: &Arc<Message>, c: &Colors, hide: bool, mut window: Option<&mut Window>, cx: &mut App) -> AnyElement {
    let p = m.detail.poll.clone().unwrap_or_default();
    let mine: Vec<String> = m.votes.iter().filter(|v| cx.hub().read(cx).is_me(&v.voter)).flat_map(|v| v.options.clone()).collect();
    // A channel counts votes, and nobody knows whose they are.
    let post = m.detail.post.clone();
    let counted = |i: usize, option: &String| match &post {
        Some(post) => post.votes.get(i).copied().unwrap_or(0) as usize,
        None => m.votes.iter().filter(|v| v.options.contains(option)).count(),
    };
    let voters = match &post {
        Some(post) => post.votes.iter().sum::<u64>() as usize,
        None => m.votes.iter().filter(|v| !v.options.is_empty()).count(),
    };
    let (closed, named) = (post.as_ref().is_some_and(|p| p.closed), post.is_none());
    let many = p.selectable != 1;
    let options: Vec<AnyElement> = p
        .options
        .iter()
        .enumerate()
        .map(|(i, option)| {
            let count = counted(i, option);
            let on = mine.contains(option);
            let share = if voters == 0 { 0. } else { count as f32 / voters as f32 };
            let share = match &mut window {
                Some(window) => gpui_base::spring(
                    SharedString::from(format!("poll-{}-{i}", m.id)),
                    share,
                    ctx.look.spring(320),
                    window,
                    cx,
                ),
                None => share,
            };
            // Read when it is drawn, because one votes with the pointer on it.
            let names = {
                let (view, id, option) = (ctx.view.clone(), m.id.clone(), option.clone());
                move |cx: &App| view.as_ref().and_then(|v| v.upgrade()).map(|v| v.read(cx).voters(&id, &option)).unwrap_or_default().into()
            };
            let (msg, choice) = (m.clone(), vote(&mine, option, p.selectable));
            let live = ctx.view.is_some();
            let said = format!("{option}, {}{}", fmt::plural(count, "vote"), if closed && on { ", yours" } else { "" });
            col()
                .id(SharedString::from(format!("option-{}-{i}", m.id)))
                .gap(px(5.))
                .py(px(5.))
                .px(px(6.))
                .mx(px(-6.))
                .rounded(px(8.))
                .map(|el| match closed {
                    true => el.role(Role::Label).aria_value(said),
                    false => el
                        .cursor_pointer()
                        .hover(|s| s.bg(c.quiet.opacity(0.1)))
                        .tab_index(0)
                        .focus_visible(ring(c.link))
                        .role(if many { Role::CheckBox } else { Role::RadioButton })
                        .aria_toggled(on.into())
                        .aria_label(said),
                })
                .when(named, |el| el.tooltip(tip_of(names, None)))
                .child(
                    row()
                        .gap(px(8.))
                        .when(!closed || on, |el| {
                            el.child(icon(if on { "check-circle-fill" } else if many { "square" } else { "circle" }, 18., if on { c.accent } else { c.quiet }))
                        })
                        .child(grow().text_color(c.text).child(text::say(option.clone(), c.veil(hide))))
                        .child(div().text_size(px(12.)).text_color(c.quiet).child(fmt::thousands(count))),
                )
                .child(
                    div().ml(px(if closed { 0. } else { 26. })).h(px(5.)).rounded(px(3.)).bg(c.quiet.opacity(0.2)).child(
                        div().h_full().rounded(px(3.)).bg(c.accent).w(relative(share.clamp(0., 1.))),
                    ),
                )
                .on_click(move |_, _, cx| {
                    if live && !closed && !crate::ui::chat::is_choosing(&msg.chat, cx) {
                        cx.hub().read(cx).send(Command::Vote { chat: msg.chat.clone(), id: msg.id.clone(), options: choice.clone() });
                    }
                })
                .into_any_element()
        })
        .collect();
    col()
        .w(px(290.))
        .max_w_full()
        .gap(px(2.))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(c.text).child(text::say(m.text.clone(), c.veil(hide))))
        .child(div().text_size(px(12.)).text_color(c.quiet).pb(px(4.)).child(match p.selectable {
            _ if closed => "The result".to_owned(),
            1 => "Choose one".to_owned(),
            0 => "Choose one or more".to_owned(),
            n => format!("Choose up to {n}"),
        }))
        .children(options)
        .child(div().pt(px(4.)).text_size(px(12.)).text_color(c.quiet).child(if voters == 0 { "No votes yet".into() } else { fmt::plural(voters, if named { "voter" } else { "vote" }) }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_shape() {
        assert_eq!(fit(0, 10), (280., 210.));
        let (w, h) = fit(4000, 3000);
        assert!((w / h - 4. / 3.).abs() < 0.01 && w <= MAX.0);
        let (w, h) = fit(1000, 2000);
        assert!((h / w - 2.).abs() < 0.01 && h <= MAX.1);
        assert_eq!(fit(200, 200), (200., 200.));
        assert_eq!(fit(10_000, 10), (330., 90.));
    }

    #[test]
    fn programs_are_recognised() {
        for name in [
            "a.exe", "A.EXE", "report.pdf.scr", "x.js", "setup.exe.", "setup.exe ", "a.msc", "a.cpl", "a.scf", "a.chm", "a.iso", "a.img",
            "a.vhd", "a.application", "a.appref-ms", "a.jar", "a.reg", "a.lnk", "a.url", "a.hta", "a.wsf", "a.ps1", "Bill.DOCM", "a.xlsm", "a.pptm",
        ] {
            assert!(is_risky(name), "{name}");
        }
        for name in ["a.pdf", "exe", "photo.jpg", "", "notes.exe.txt", "a.docx", "a.xlsx", "a.zip"] {
            assert!(!is_risky(name), "{name}");
        }
    }

    #[test]
    fn waveforms_of_any_length() {
        for n in [0, 1, 3, 48, 64, 500] {
            let b = bars(&vec![50; n], 48);
            assert_eq!(b.len(), 48);
            assert!(b.iter().all(|v| (0.0..=1.).contains(v)));
        }
    }

    #[test]
    fn voters_are_named_for_each_option() {
        let vote = |who: &str, options: &[&str]| Vote { voter: who.into(), voter_name: who.into(), options: options.iter().map(|o| o.to_string()).collect() };
        let votes = [vote("Bas", &["a"]), vote("You", &["a", "b"]), vote("Lena", &[])];
        assert_eq!((voters(&votes, "a"), voters(&votes, "b"), voters(&votes, "c")), ("Bas, You".into(), "You".into(), "No votes yet".into()));
    }

    #[test]
    fn votes_respect_the_limit() {
        let v = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(vote(&v(&[]), "a", 1), v(&["a"]));
        assert_eq!(vote(&v(&["a"]), "b", 1), v(&["b"]));
        assert_eq!(vote(&v(&["a"]), "a", 1), v(&[]));
        assert_eq!(vote(&v(&["a"]), "b", 0), v(&["a", "b"]));
        assert_eq!(vote(&v(&["a", "b"]), "c", 2), v(&["b", "c"]));
    }
}
