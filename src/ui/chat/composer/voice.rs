//! Recording a voice message in place of the text field.

use std::time::Duration;

use gpui::{AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Task, Window, canvas, div, fill, prelude::FluentBuilder, px};

use super::{Composer, ComposerEvent};
use crate::audio::{self, Recorder};
use crate::hub::ActiveHub;
use crate::model::{Activity, clock};
use crate::motion::beat;
use crate::theme::Look;
use crate::ui::kit::*;
use crate::ui::nav;
use crate::wa::Upload;

/// Anything longer is worth asking about before it is thrown away.
const ASK_AFTER: f32 = 3.;

pub(super) enum Voice {
    /// The microphone is being opened, which can take a moment.
    Opening,
    On { recorder: Recorder, _tick: Task<()> },
}

impl Voice {
    fn seconds(&self) -> f32 {
        match self {
            Voice::Opening => 0.,
            Voice::On { recorder, .. } => recorder.seconds(),
        }
    }
}

impl Composer {
    pub(super) fn record(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.is_some() {
            return;
        }
        self.voice = Some(Voice::Opening);
        self.popup = None;
        cx.hub().update(cx, |hub, cx| {
            if hub.is_voice_playing() {
                hub.pause_voice(cx)
            }
        });
        self.bar.focus(window, cx);
        cx.notify();
        let open = cx.background_spawn(async { Recorder::start() });
        cx.spawn_in(window, async move |this, cx| {
            let opened = open.await;
            this.update_in(cx, |this, window, cx| {
                // Discarded while the microphone was still opening.
                if !matches!(this.voice, Some(Voice::Opening)) {
                    return;
                }
                match opened {
                    Ok(recorder) => {
                        let tick = cx.spawn(async move |this, cx| {
                            loop {
                                cx.background_executor().timer(Duration::from_millis(60)).await;
                                if this.update(cx, |_, cx| cx.notify()).is_err() {
                                    break;
                                }
                            }
                        });
                        this.voice = Some(Voice::On { recorder, _tick: tick });
                        this.tell(Activity::Recording, cx);
                    }
                    Err(error) => {
                        this.voice = None;
                        this.focus(window, cx);
                        nav::toast(nav::Toast::error(format!("{error}")).icon("microphone"), window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Escape or the bin. A longer recording is only thrown away after asking.
    pub(super) fn discard_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.as_ref().is_some_and(|v| v.seconds() > ASK_AFTER) {
            let this = cx.weak_entity();
            nav::confirm(
                "Discard this recording?",
                "It has not been sent and cannot be recovered.",
                "Discard recording",
                move |window, cx| {
                    let this = this.clone();
                    window.defer(cx, move |window, cx| {
                        this.update(cx, |this, cx| this.end_voice(window, cx)).ok();
                    });
                },
                window,
                cx,
            );
        } else {
            self.end_voice(window, cx);
        }
    }

    fn end_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.voice, self.once) = (None, false);
        self.tell(Activity::Idle, cx);
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn send_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let once = self.is_once();
        let Some(Voice::On { recorder, .. }) = self.voice.take() else {
            self.end_voice(window, cx);
            return;
        };
        let (samples, rate) = recorder.stop();
        let dir = cx.hub().read(cx).media_dir();
        let quote = self.reply.take().map(|r| r.message.id);
        let chat = self.chat.clone();
        let encode = cx.background_spawn(async move {
            let voice = audio::encode(&samples, rate)?;
            // What can be played once is not kept.
            if once {
                return anyhow::Ok(voice);
            }
            // A copy on disk, so that a recording outlives a failed upload.
            let file = dir.join(format!("voice-{}.ogg", chrono::Local::now().format("%Y%m%d-%H%M%S%3f")));
            if let Err(error) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(file, &voice.ogg)) {
                log::warn!("keeping a recording: {error}");
            }
            Ok(voice)
        });
        let hub = cx.hub();
        cx.spawn_in(window, async move |this, cx| {
            let done = encode.await;
            // The chat may have been left meanwhile; what was sent is still sent.
            cx.update(|window, cx| match done {
                Ok(v) => {
                    let upload = Upload::Voice { ogg: v.ogg, seconds: v.seconds, waveform: v.waveform };
                    let upload = if once { Upload::Once(Box::new(upload)) } else { upload };
                    hub.read(cx).send_media(&chat, upload, quote);
                    this.update(cx, |_, cx| cx.emit(ComposerEvent::Sent)).ok();
                }
                Err(error) => nav::toast(nav::Toast::error(format!("{error}")).icon("microphone"), window, cx),
            })
            .ok();
        })
        .detach();
        self.end_voice(window, cx);
    }

    /// The bar that stands where the text field was.
    pub(super) fn render_voice(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let t = &look.t;
        let (seconds, levels, live) = match &self.voice {
            Some(Voice::On { recorder, .. }) => (recorder.seconds(), recorder.levels(90), true),
            _ => (0., vec![], false),
        };
        let dot = div().size(px(10.)).flex_none().rounded(px(5.)).bg(t.danger);
        let dot = match beat(1100, look).filter(|_| live) {
            Some(animation) => {
                use gpui::AnimationExt;
                dot.with_animation("recording", animation, |el, p| {
                    el.opacity(0.3 + 0.7 * (0.5 + 0.5 * (p * std::f32::consts::TAU).cos()))
                })
                .into_any_element()
            }
            None => dot.into_any_element(),
        };
        let ink = t.accent;
        let rest = t.text3.opacity(0.5);
        row()
            .id("recording")
            .w_full()
            .h(px(40.))
            .gap(px(10.))
            .pl(px(14.))
            .pr(px(4.))
            .role(Role::Status)
            .aria_label("Recording a voice message")
            .child(dot)
            .child(
                div()
                    .flex_none()
                    .min_w(px(34.))
                    .text_size(px(13.))
                    .text_color(t.text)
                    .child(if live { clock(seconds as u32) } else { "Opening the microphone".into() }),
            )
            .when(live, |el| {
                el.child(
                    canvas(
                        |_, _, _| {},
                        move |b, _, window, _| {
                            const STEP: f32 = 5.;
                            let n = (f32::from(b.size.width) / STEP) as usize;
                            for i in 0..n {
                                let level = levels.len().checked_sub(n - i).and_then(|j| levels.get(j)).copied().unwrap_or(0.);
                                let h = px(3. + level * (f32::from(b.size.height) - 3.));
                                let at = gpui::point(b.left() + px(i as f32 * STEP), b.center().y - h / 2.);
                                let bar = gpui::Bounds::new(at, gpui::size(px(3.), h));
                                window.paint_quad(fill(bar, if level > 0.02 { ink } else { rest }).corner_radii(px(1.5)));
                            }
                        },
                    )
                    .flex_1()
                    .min_w_0()
                    .h(px(24.)),
                )
            })
            .when(!live, |el| el.child(grow()))
            .children(self.once_button(32., cx).filter(|_| live))
            // Beside the button that sends: a recording that was started by accident is gone with a small move.
            .child(icon_button("discard-voice", "trash", "Discard").keys("Esc").round().size(32., 18.).on_click(
                cx.listener(|this, _, window, cx| this.discard_voice(window, cx)),
            ))
            .into_any_element()
    }
}
