//! A new status: some words, or a photo or video with a caption, seen as others will see it.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, DismissEvent, Entity, ExternalPaths, Focusable, Image, ImageFormat,
    InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement, PathPromptOptions, Render, SharedString, Styled, StyledImage, Subscription, Task,
    Window, div, img, prelude::FluentBuilder, px,
};
use gpui_component::input::{IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};

use super::{cancel, dialog_view, problem};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav;
use crate::ui::paste::{self, Pasted};
use crate::wa::live::media;
use crate::wa::{Command, Upload};

/// As many letters as phones show below a picture, or on a ground of their own.
const LONGEST: usize = 700;
/// How high the preview is where there is room for it, and its shape, which is that of the page of a status.
const PREVIEW: f32 = 264.;
const SHAPE: f32 = 0.62;
/// How high the field is without a picture.
const FIELD: f32 = 170.;
/// What the dialog needs above and below what is in it.
const AROUND: f32 = 214.;

/// The photo or video that is going to be posted.
struct Shot {
    path: PathBuf,
    /// Written by Tern from the clipboard, so it goes when it is not posted.
    pasted: bool,
    kind: Kind,
    seconds: u32,
    picture: Option<Arc<Image>>,
}

pub struct Status {
    text: Entity<TextareaState>,
    shot: Option<Shot>,
    /// A file is being looked at.
    looking: Option<Task<()>>,
    problem: Option<SharedString>,
    _sub: Subscription,
}
dialog_view!(Status, text);

pub fn status(window: &mut Window, cx: &mut App) -> Entity<Status> {
    cx.new(|cx| {
        let text = cx.new(|cx| TextareaState::new(window, cx).placeholder("What is new?"));
        let sub = cx.subscribe_in(&text, window, |this: &mut Status, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { secondary: true, .. } => this.post(window, cx),
            _ => {}
        });
        cx.on_release(|this: &mut Status, _| this.discard()).detach();
        Status { text, shot: None, looking: None, problem: None, _sub: sub }
    })
}

/// What there is to post, if it is ready.
#[derive(Debug, PartialEq)]
enum Ready {
    Words(String),
    Picture { caption: String },
}

fn ready(text: &str, picture: bool) -> Option<Ready> {
    let text = text.trim();
    match (picture, text.chars().count()) {
        (_, n) if n > LONGEST => None,
        (true, _) => Some(Ready::Picture { caption: text.to_owned() }),
        (false, 0) => None,
        (false, _) => Some(Ready::Words(text.to_owned())),
    }
}

impl Status {
    fn ready(&self, cx: &App) -> Option<Ready> {
        ready(&self.text.read(cx).value(), self.shot.is_some()).filter(|_| self.looking.is_none())
    }

    fn post(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ready) = self.ready(cx) else { return };
        let hub = cx.hub();
        let said = match ready {
            Ready::Words(text) => {
                hub.read(cx).send(Command::PostStatus(text));
                "Status posted"
            }
            Ready::Picture { caption } => {
                let Some(shot) = self.shot.take() else { return };
                // It is on the screen for a few seconds; HD would only take longer to get there.
                let upload = Upload::File { path: shot.path, caption, as_document: false, hd: false };
                hub.read(cx).send_media(STATUS_CHAT, upload, None);
                "Your status is on its way"
            }
        };
        nav::toast(nav::Toast::new(said).icon("circle-dashed"), window, cx);
        cx.emit(DismissEvent)
    }

    /// A pasted picture that was not posted leaves nothing behind.
    fn discard(&mut self) {
        if let Some(shot) = self.shot.take().filter(|s| s.pasted) {
            let _ = std::fs::remove_file(shot.path);
        }
    }

    // ---- the picture ------------------------------------------------------------------------------

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            this.update_in(cx, |this, window, cx| this.offer(paths, false, window, cx)).ok();
        })
        .detach();
    }

    /// Takes the first of these files, or says why it cannot be a status.
    fn offer(&mut self, paths: Vec<PathBuf>, pasted: bool, window: &mut Window, cx: &mut Context<Self>) {
        if paths.len() > 1 {
            nav::toast(nav::Toast::new("A status is one photo or video. The first of these was taken.").icon("info"), window, cx);
        }
        let Some(path) = paths.into_iter().next() else { return };
        self.problem = None;
        let look = cx.background_spawn({
            let path = path.clone();
            async move { media::look(&path) }
        });
        self.looking = Some(cx.spawn_in(window, async move |this, cx| {
            let look = look.await;
            this.update_in(cx, |this, window, cx| {
                this.looking = None;
                match look {
                    Ok(look) => {
                        this.discard();
                        let picture = look.picture.map(|jpeg| Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg)));
                        this.shot = Some(Shot { path, pasted, kind: look.kind, seconds: look.seconds, picture });
                        this.text.update(cx, |s, cx| s.set_placeholder("Add a caption", window, cx));
                        this.focus_handle(cx).focus(window, cx);
                    }
                    Err(error) => {
                        this.problem = Some(error.to_string().into());
                        if pasted {
                            let _ = std::fs::remove_file(path);
                        }
                    }
                }
                cx.notify()
            })
            .ok();
        }));
        cx.notify();
    }

    fn paste(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (bytes, ext) = match paste::read(item) {
            Some(Pasted::Picture(bytes, ext)) => (bytes, ext),
            Some(Pasted::Files(paths)) => {
                self.offer(paths, false, window, cx);
                return true;
            }
            None => return false,
        };
        let dir = cx.hub().read(cx).media_dir();
        let write = cx.background_spawn(async move { paste::keep(&dir, &bytes, ext) });
        cx.spawn_in(window, async move |this, cx| {
            let written = write.await;
            this.update_in(cx, |this, window, cx| match written {
                Ok(path) => this.offer(vec![path], true, window, cx),
                Err(error) => {
                    this.problem = Some(format!("The picture could not be pasted: {error}").into());
                    cx.notify()
                }
            })
            .ok();
        })
        .detach();
        true
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard();
        self.shot = None;
        self.text.update(cx, |s, cx| s.set_placeholder("What is new?", window, cx));
        self.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    // ---- drawing ----------------------------------------------------------------------------------

    /// The picture on black with its caption, the way the page of a status shows it.
    fn preview(&self, shot: &Shot, high: f32, cx: &mut Context<Self>) -> AnyElement {
        let white = gpui::white();
        let caption = self.text.read(cx).value().trim().to_owned();
        div()
            .relative()
            .flex_none()
            .w(px((high * SHAPE).round()))
            .h(px(high))
            .rounded(px(12.))
            .bg(gpui::black())
            .text_color(white)
            .flex()
            .items_center()
            .justify_center()
            .map(|el| match shot.picture.clone() {
                Some(picture) => el.child(img(picture).size_full().object_fit(ObjectFit::Contain)),
                None => el.child(icon(shot.kind.icon().unwrap_or("image"), 32., white.opacity(0.6))),
            })
            .when(shot.kind == Kind::Video, |el| {
                let mark = row().h(px(20.)).px(px(7.)).gap(px(4.)).rounded(px(10.)).bg(gpui::black().opacity(0.5)).text_size(px(11.));
                el.child(div().absolute().top(px(8.)).left(px(8.)).child(mark.child(icon("video-camera-fill", 12., white)).child(clock(shot.seconds))))
            })
            .when(!caption.is_empty(), |el| {
                let shade = |at, o: f32| gpui::linear_color_stop(gpui::black().opacity(o), at);
                el.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .p(px(8.))
                        .pt(px(24.))
                        .rounded_b(px(12.))
                        .bg(gpui::linear_gradient(0., shade(0., 0.6), shade(1., 0.)))
                        .child(div().text_center().text_size(px(11.)).line_height(px(15.)).line_clamp(5).child(words(caption))),
                )
            })
            .child(div().absolute().top(px(6.)).right(px(6.)).child(
                icon_button("remove-picture", "x", "Remove").round().size(26., 14.).fill(gpui::black().opacity(0.5)).color(white).on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
            ))
            .into_any_element()
    }

    fn words_field(&self, high: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        let label = if self.shot.is_some() { "Caption" } else { "Status text" };
        div().w_full().h(px(high)).rounded(px(8.)).bg(cx.look().t.field).text_size(px(13.)).child(
            Textarea::new(&self.text)
                .appearance(false)
                .bordered(false)
                .text_size(px(13.))
                .line_height(px(18.))
                .h(px(high))
                .aria_label(label)
                .on_paste(move |item, window, cx| this.update(cx, |this, cx| this.paste(item, window, cx)).unwrap_or(false)),
        )
    }

    fn counter(&self, cx: &App) -> AnyElement {
        let t = &cx.look().t;
        let n = self.text.read(cx).value().chars().count();
        div().flex_none().text_size(px(12.)).text_color(if n > LONGEST { t.danger } else { t.text3 }).child(format!("{n} / {LONGEST}")).into_any_element()
    }
}

impl Render for Status {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const SEEN: &str = "The contacts chosen on your phone can see it for 24 hours.";
        let accent = cx.look().t.accent;
        let looking = self.looking.is_some();
        // In the smallest window there is less room than both would like.
        let room = f32::from(window.viewport_size().height) - AROUND;
        let (high, field) = (PREVIEW.min(room), FIELD.min(room - 66.));
        let choose = |label: &'static str, cx: &mut Context<Self>| {
            button("choose", label).icon("image").busy(looking).on_click(cx.listener(|this, _, window, cx| this.choose(window, cx)))
        };
        let body = match &self.shot {
            Some(shot) => row().items_start().gap(px(16.)).child(self.preview(shot, high, cx)).child(
                col()
                    .flex_1()
                    .min_w_0()
                    .h(px(high))
                    .gap(px(8.))
                    .child(self.words_field(high - 126., cx))
                    .child(row().justify_end().child(self.counter(cx)))
                    .child(hint(SEEN, cx))
                    .child(div().flex_1())
                    .child(row().child(choose("Another file", cx))),
            ),
            None => col().gap(px(12.)).child(self.words_field(field, cx)).child(row().gap(px(12.)).child(grow().child(hint(SEEN, cx))).child(self.counter(cx))).child(
                row().gap(px(12.)).child(choose("Photo or video", cx)).child(grow().child(hint("You can also drop one here, or paste it.", cx))),
            ),
        };
        let post = button("post", "Post status").primary().disabled(self.ready(cx).is_none()).on_click(cx.listener(|this, _, window, cx| this.post(window, cx)));
        div()
            .id("new-status")
            .rounded(px(16.))
            // The text says so itself; this is for when one of the buttons has the keyboard.
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter" && e.keystroke.modifiers.control && !this.focus_handle(cx).is_focused(window) {
                    cx.stop_propagation();
                    this.post(window, cx)
                }
            }))
            // Tab leads on from the text, to the picture and the buttons; it never types anything.
            .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                cx.stop_propagation();
                window.focus_next(cx)
            }))
            .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                cx.stop_propagation();
                window.focus_prev(cx)
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| this.offer(paths.paths().to_vec(), false, window, cx)))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.shadow(vec![gpui::BoxShadow { color: accent, offset: Default::default(), blur_radius: px(0.), spread_radius: px(2.), inset: false }]))
            .child(
                dialog("New status", 460., cx)
                    .child(body)
                    .when_some(self.problem.clone(), |d, why| d.child(problem(why, cx)))
                    .action(row().flex_1().gap(px(6.)).child(keycap("Ctrl+Enter", cx)).child(hint("to post", cx)))
                    .action(cancel(cx))
                    .action(post),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_needed_only_without_a_picture() {
        assert_eq!(ready("  ", false), None);
        assert_eq!(ready("  ", true), Some(Ready::Picture { caption: String::new() }));
        assert_eq!(ready(" hi ", false), Some(Ready::Words("hi".into())));
        assert_eq!(ready(" hi ", true), Some(Ready::Picture { caption: "hi".into() }));
    }

    #[test]
    fn neither_may_be_longer_than_phones_show() {
        let long = "é".repeat(LONGEST);
        assert!(ready(&long, false).is_some() && ready(&long, true).is_some());
        let longer = format!("{long}é");
        assert_eq!((ready(&longer, false), ready(&longer, true)), (None, None));
    }
}
