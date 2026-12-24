//! The windows of the installer and the uninstaller.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    PathPromptOptions, QuitMode, Render, SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, TitlebarOptions,
    Window, WindowBounds, WindowControlArea, WindowOptions, div, img, prelude::FluentBuilder, px, size,
};

use super::kit::*;
use super::shell::window_buttons;
use crate::install::{self, Installed, Job, Plan, Step, VERSION};
use crate::motion;
use crate::platform::{APP_ID, PRODUCT};
use crate::settings::{Settings, SettingsGlobal};
use crate::theme::{ActiveLook, Effect};

/// The uninstaller asks less.
fn window_size(job: Job) -> [f32; 2] {
    if job == Job::Install { [560., 380.] } else { [500., 264.] }
}

/// Shows the window until it is closed. The answer is the exit code: 0 if what was asked for was done.
pub fn show(job: Job, dir: Option<PathBuf>, shots: Option<(String, String)>) -> i32 {
    let code = Arc::new(AtomicI32::new(1));
    let answer = code.clone();
    let app = gpui_platform::application().with_assets(crate::assets::Assets).with_quit_mode(QuitMode::LastWindowClosed);
    app.run(move |cx: &mut App| {
        // Not as Tern: one that is running would take this window in with its own on the taskbar.
        cx.set_app_identity(&format!("{}.setup", *APP_ID), "Tern Setup");
        crate::assets::load_fonts(cx);
        // The look Tern starts with. No setting is changed here, so the file is never written.
        cx.set_global(SettingsGlobal { value: Settings::default(), path: std::env::temp_dir().join("tern-setup.json") });
        super::init(cx);
        let title = if job == Job::Install { "Install Tern" } else { "Uninstall Tern" };
        let [w, h] = window_size(job);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(w), px(h)), cx))),
            titlebar: Some(TitlebarOptions { title: Some(title.into()), appears_transparent: true, traffic_light_position: None }),
            is_resizable: false,
            focus: shots.is_none(),
            show: shots.is_none(),
            app_id: Some(format!("{}.setup", *APP_ID)),
            ..Default::default()
        };
        let opened = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| Setup::new(job, dir, answer, window, cx));
            cx.new(|cx| gpui_component::Root::new(view, window, cx))
        });
        cx.spawn(async move |cx| {
            let window = match opened.await {
                Ok(window) => window,
                Err(error) => {
                    log::error!("opening the window: {error:#}");
                    return cx.update(|cx| cx.quit());
                }
            };
            #[cfg(feature = "shots")]
            if let Some((script, out)) = shots {
                crate::shots::play(window.into(), script, out, cx).await;
            }
            let _ = window;
        })
        .detach();
    });
    let code = code.load(Ordering::Relaxed);
    if job == Job::Uninstall
        && code == 0
        && let Err(error) = install::home().and_then(|dir| Ok(install::finish(&dir)?))
    {
        log::warn!("the program file stays: {error:#}");
    }
    code
}

enum Stage {
    Asking,
    Working(Step),
    /// With what did not work out as it should have.
    Done(Vec<String>),
    Failed(String),
}

struct Setup {
    job: Job,
    plan: Plan,
    before: Option<Installed>,
    /// The uninstaller takes the messages and settings along.
    with_data: bool,
    bytes: u64,
    stage: Stage,
    code: Arc<AtomicI32>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Setup {
    fn new(job: Job, dir: Option<PathBuf>, code: Arc<AtomicI32>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = cx.weak_entity();
        // What has begun is over in a moment, and half of it is not a Tern.
        window.on_window_should_close(cx, move |_, cx| {
            view.read_with(cx, |v, _| !matches!(v.stage, Stage::Working(_))).unwrap_or(true)
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            job,
            plan: Plan::new(dir),
            before: install::installed(),
            with_data: false,
            bytes: install::size(),
            stage: Stage::Asking,
            code,
            focus,
            _subs: vec![cx.observe_window_appearance(window, |_, _, cx| cx.defer(super::apply_look))],
        }
    }

    /// The main thing, whatever that is at the moment.
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.stage, self.job) {
            (Stage::Working(_), _) => {}
            (Stage::Done(_), Job::Install) => match install::open(&self.plan.dir) {
                Ok(()) => window.remove_window(),
                Err(error) => {
                    self.stage = Stage::Done(vec![format!("Tern did not open: {}", install::reason(&error))]);
                    cx.notify()
                }
            },
            (Stage::Done(_), Job::Uninstall) => window.remove_window(),
            _ => self.start(cx),
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let (told, news) = async_channel::unbounded();
        let (job, plan, with_data) = (self.job, self.plan.clone(), self.with_data);
        // A thread of its own, because it waits for the disk and for a Tern that is running.
        std::thread::spawn(move || {
            let tell = |step| {
                let _ = told.try_send(Stage::Working(step));
            };
            let done = match job {
                Job::Install => install::install(&plan, &tell),
                Job::Uninstall => install::home().and_then(|dir| install::uninstall(&dir, with_data, &tell)),
            };
            let _ = told.try_send(done.map_or_else(|error| Stage::Failed(error.to_string()), Stage::Done));
        });
        self.stage = Stage::Working(Step::Finishing);
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Ok(stage) = news.recv().await {
                let told = this.update(cx, |this, cx| {
                    if matches!(stage, Stage::Done(_)) {
                        this.code.store(0, Ordering::Relaxed);
                    }
                    this.stage = stage;
                    cx.notify()
                });
                if told.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn change_folder(&mut self, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) };
        let asked = cx.prompt_for_paths(options);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(mut chosen))) = asked.await else { return };
            this.update(cx, |this, cx| {
                if let Some(folder) = chosen.pop() {
                    this.plan.dir = install::place(folder);
                    this.stage = Stage::Asking;
                    cx.notify()
                }
            })
            .ok();
        })
        .detach();
    }

    // ---- what is on screen ----------------------------------------------------------------------

    fn head(&self, cx: &App) -> Div {
        let (install, done) = (self.job == Job::Install, matches!(self.stage, Stage::Done(_)));
        let version = match &self.before {
            Some(b) if install && !done && b.version == VERSION => format!("Version {VERSION} is installed already"),
            Some(b) if install && !done => format!("Version {VERSION}, replaces {}", b.version),
            _ => format!("Version {VERSION}"),
        };
        row()
            .flex_none()
            .window_control_area(WindowControlArea::Drag)
            // The title is on one line with the window buttons.
            .pt(px((BAR - 26.) / 2.))
            .px(px(GUTTER))
            .gap(px(12.))
            // The picture has a little air around it, and what is seen of it stands on the gutter.
            .child(img("app/tern.png").flex_none().size(px(44.)).ml(px(-2.)).object_fit(ObjectFit::Contain))
            .child(col().gap(px(1.)).child(title(if install || done { "Tern" } else { "Uninstall Tern" }, cx)).child(hint(version, cx)))
    }

    /// What can be chosen about the installation.
    fn choices(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let dir: SharedString = self.plan.dir.display().to_string().into();
        let folder = row()
            .min_h(px(48.))
            .px(px(14.))
            .py(px(8.))
            .gap(px(16.))
            .child(
                grow().child(div().text_size(px(13.)).line_height(px(18.)).child("Folder")).child(
                    div()
                        .id("folder")
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.text2)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .tooltip(tip(dir.clone(), None))
                        .child(dir),
                ),
            )
            .child(button("change", "Change…").on_click(cx.listener(|this, _, _, cx| this.change_folder(cx))));
        let choice = |id: &'static str, label: &'static str, about: &'static str, on: bool, set: fn(&mut Plan, bool), cx: &mut Context<Self>| {
            let view = cx.entity();
            let change = move |on, _: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| {
                    set(&mut this.plan, on);
                    cx.notify()
                })
            };
            setting(label, about, switch(id, label, on, change), cx)
        };
        section("", cx)
            .row(folder)
            .row(choice("menu", "Start menu", "", self.plan.menu, |p, on| p.menu = on, cx))
            .row(choice("desktop", "Desktop shortcut", "", self.plan.desktop, |p, on| p.desktop = on, cx))
            .row(choice("sign-in", "Start with Windows", "Tern starts in the tray when you sign in", self.plan.sign_in, |p, on| p.sign_in = on, cx))
            .into_any_element()
    }

    /// What the uninstaller asks.
    fn question(&self, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity();
        let about = if self.with_data {
            "This cannot be undone. Your phone will still list this computer: remove it there under Settings > Linked devices."
        } else {
            "Otherwise they stay, for when you install Tern again."
        };
        let label = "Also delete my messages and settings on this computer";
        section("", cx)
            .row(setting(
                label,
                about,
                switch("with-data", label, self.with_data, move |on, _, cx| {
                    view.update(cx, |this, cx| {
                        this.with_data = on;
                        cx.notify()
                    })
                }),
                cx,
            ))
            .into_any_element()
    }

    /// Where things are now, and whatever did not work out.
    fn result(&self, notes: &[String], cx: &App) -> AnyElement {
        let look = cx.look();
        let (what, where_) = match self.job {
            Job::Install => {
                let place = match (self.plan.menu, self.plan.desktop) {
                    (true, true) => "It is in the Start menu and on your desktop.".into(),
                    (true, false) => "It is in the Start menu.".into(),
                    (false, true) => "It is on your desktop.".into(),
                    (false, false) => format!("It is in {}.", self.plan.dir.display()),
                };
                ("Tern is installed", place)
            }
            Job::Uninstall if self.with_data => (
                "Tern is uninstalled",
                "Your messages and settings are deleted here. On your phone, remove this computer under Settings > Linked devices.".into(),
            ),
            Job::Uninstall => ("Tern is uninstalled", format!("Your messages and settings are still in %APPDATA%\\{}.", *PRODUCT)),
        };
        let done = col()
            .size_full()
            .items_center()
            .justify_center()
            .text_center()
            .gap(px(4.))
            .child(div().mb(px(8.)).child(icon("check-circle-fill", 40., look.t.accent)))
            .child(div().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(what))
            .child(hint(where_, cx).max_w(px(360.)))
            .children(notes.iter().map(|n| hint(n.clone(), cx).max_w(px(440.)).mt(px(6.)).text_color(look.t.warning)));
        motion::enter(done, "done", Effect::Rise, 1., 240, look)
    }

    fn foot(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.look().t.clone();
        let install = self.job == Job::Install;
        let news = |text: &'static str, share: f32, cx: &App| {
            let track = div().h(px(4.)).w_full().rounded(px(2.)).bg(t.text.opacity(0.14));
            let bar = track.child(div().h_full().rounded(px(2.)).bg(t.accent).w(gpui::relative(share)));
            col().gap(px(6.)).pr(px(GUTTER)).child(hint(text, cx)).child(bar)
        };
        let left = match &self.stage {
            Stage::Asking if install => hint(format!("{} MB, only for your Windows account", self.bytes.div_ceil(1_000_000)), cx),
            Stage::Asking | Stage::Done(_) => div(),
            Stage::Working(Step::Closing) => news("Waiting for Tern to close", 0., cx),
            Stage::Working(Step::Copying(share)) => news("Copying", *share, cx),
            Stage::Working(Step::Finishing) => news(if install { "Installing" } else { "Uninstalling" }, 1., cx),
            Stage::Failed(why) => hint(why.clone(), cx).text_color(t.danger).pr(px(GUTTER)),
        };
        let (working, done, failed) =
            (matches!(self.stage, Stage::Working(_)), matches!(self.stage, Stage::Done(_)), matches!(self.stage, Stage::Failed(_)));
        let same = self.before.as_ref().is_some_and(|b| b.version == VERSION);
        let main = match self.job {
            _ if failed => "Try again",
            Job::Install if done => "Open Tern",
            Job::Install if self.before.is_none() => "Install",
            Job::Install if same => "Install again",
            Job::Install => "Update",
            Job::Uninstall if done => "Close",
            Job::Uninstall if self.with_data => "Uninstall and delete",
            Job::Uninstall => "Uninstall",
        };
        let main = button("main", main)
            .tone(if install { Tone::Primary } else if done { Tone::Plain } else { Tone::Danger })
            .busy(working)
            .on_click(cx.listener(|this, _, window, cx| this.go(window, cx)));
        let away = if install && done { Some("Close") } else if !install && !done { Some("Cancel") } else { None };
        row()
            .flex_none()
            .min_h(px(FOOT))
            .px(px(GUTTER))
            .gap(px(8.))
            .child(grow().child(left))
            .when_some(away, |el, label| el.child(button("away", label).disabled(working).on_click(|_, window, _| window.remove_window())))
            .child(main)
    }
}

impl Render for Setup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let body = match (&self.stage, self.job) {
            (Stage::Done(notes), _) => self.result(notes, cx),
            (_, Job::Install) => self.choices(cx),
            (_, Job::Uninstall) => self.question(cx),
        };
        // Nothing can be changed any more once it has begun.
        let working = matches!(self.stage, Stage::Working(_));
        div()
            .size_full()
            .relative()
            .bg(t.window)
            .text_color(t.text)
            .font(super::font())
            .text_size(px(13.))
            .line_height(px(18.))
            .id("setup")
            .role(gpui::Role::Group)
            .aria_label("Tern setup")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| match e.keystroke.key.as_str() {
                // On a button, Enter belongs to that button.
                "enter" if this.focus.is_focused(window) => this.go(window, cx),
                "escape" if !matches!(this.stage, Stage::Working(_)) => window.remove_window(),
                _ => {}
            }))
            .child(
                col()
                    .size_full()
                    .child(self.head(cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .px(px(GUTTER))
                            .pt(px(GUTTER))
                            .child(body)
                            .when(working, |el| el.child(div().absolute().size_full().top_0().left_0().occlude().bg(t.window.opacity(0.5)))),
                    )
                    .child(self.foot(cx)),
            )
            .child(window_buttons(false, window, cx))
    }
}
