//! Tern: a native WhatsApp client for Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod audio;
mod call;
mod emoji;
mod gifs;
mod hub;
mod icon;
mod install;
mod journal;
mod model;
mod motion;
mod notify;
mod platform;
mod settings;
#[cfg(feature = "shots")]
mod shots;
mod store;
mod theme;
mod toast;
mod ui;
mod update;
mod video;
mod wa;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use gpui::{App, AppContext, Bounds, QuitMode, TitlebarOptions, Window, WindowBounds, WindowOptions, point, px, size};

use crate::hub::{ActiveHub, Hub};
use crate::install::Job;
use crate::settings::{Settings, SettingsGlobal};
use crate::store::Store;
use crate::ui::shell::Shell;
use crate::update::ActiveUpdater;
use crate::wa::{Command, Paths, Policy};

#[derive(Clone, Debug, Default)]
struct Args {
    demo: bool,
    hidden: bool,
    /// A second account lives in its own folder with its own window.
    profile: Option<String>,
    /// Script for the off-screen driver, and where it saves its pictures.
    shots: Option<(String, String)>,
    /// To put this Tern on the computer or take it off again, instead of running it.
    job: Option<Job>,
    /// Without a window, for scripts.
    quiet: bool,
    /// Where to install it.
    dir: Option<PathBuf>,
    /// To take the place of the Tern in that folder and open it again; this file says what went wrong.
    update: Option<PathBuf>,
    /// The folder whose last file the uninstaller leaves to a copy of itself.
    sweep: Option<PathBuf>,
}

impl Args {
    fn parse(mut args: impl Iterator<Item = String>) -> anyhow::Result<Self> {
        let mut out = Self::default();
        while let Some(a) = args.next() {
            match a.as_str() {
                "--demo" => out.demo = true,
                "--hidden" => out.hidden = true,
                "--profile" => {
                    let name = args.next().context("--profile needs a name")?;
                    let ok = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
                    anyhow::ensure!(ok, "a profile name may only have letters, digits, - and _");
                    out.profile = Some(name);
                }
                "--shots" => {
                    let script = args.next().context("--shots needs a script")?;
                    out.shots = Some((script, args.next().unwrap_or_else(|| "shots".into())));
                }
                "--install" => out.job = Some(Job::Install),
                "--uninstall" => out.job = Some(Job::Uninstall),
                "--quiet" => out.quiet = true,
                // Windows takes the backslash in "C:\Some folder\" to say that the quote belongs to the name.
                "--dir" => out.dir = Some(args.next().context("--dir needs a folder")?.trim_end_matches('"').into()),
                "--update" => out.update = Some(args.next().context("--update needs a file for its report")?.into()),
                "--sweep" => out.sweep = Some(args.next().context("--sweep needs a folder")?.into()),
                other => anyhow::bail!("unknown option {other}"),
            }
        }
        anyhow::ensure!(out.dir.is_none() || out.job == Some(Job::Install), "--dir only goes with --install");
        anyhow::ensure!(!out.quiet || out.job.is_some(), "--quiet only goes with --install or --uninstall");
        anyhow::ensure!(out.update.is_none() || (out.quiet && out.dir.is_some()), "--update only goes with --install --quiet --dir <folder>");
        Ok(out)
    }

    /// The words that start this Tern again, except for whether its window shows.
    fn again(&self) -> Vec<String> {
        let profile = self.profile.iter().flat_map(|name| ["--profile".to_owned(), name.clone()]);
        self.demo.then(|| "--demo".to_owned()).into_iter().chain(profile).collect()
    }
}

fn main() {
    journal::start();
    if let Err(error) = run() {
        log::error!("{error:#}");
        // A script would wait for ever for somebody to close it.
        if !std::env::args().any(|a| a == "--quiet") {
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Tern could not start")
                .set_description(format!("{error:#}"))
                .show();
        }
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let args = Args::parse(std::env::args().skip(1))?;
    if let Some(dir) = &args.sweep {
        install::sweep(dir);
        return Ok(());
    }
    if let (Some(report), Some(dir)) = (&args.update, &args.dir) {
        std::process::exit(install::update(dir, report));
    }
    if let Some(job) = args.job {
        std::process::exit(if args.quiet { install::quietly(job, args.dir) } else { ui::install::show(job, args.dir, args.shots) });
    }
    let profile = args.profile.clone().unwrap_or_else(|| if args.demo { "demo" } else { "main" }.into());
    let scripted = args.shots.is_some();
    let instance = if scripted {
        None
    } else {
        match platform::only_instance(&profile) {
            Some(i) => Some(i),
            None => return Ok(()),
        }
    };
    if !scripted {
        // Not at once: an installer that has just started this may still be at work.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(10));
            install::tidy();
        });
    }
    // The driver starts from nothing every time, so its pictures can be compared.
    let root = if scripted {
        let dir = std::env::temp_dir().join(format!("tern-shots-{}", std::process::id()));
        // Windows gives numbers out again, and an earlier run may have left its settings under this one.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        dir
    } else {
        let dir = platform::data_dir(&profile)?;
        journal::keep(&dir);
        install::forget_note(&dir);
        dir
    };
    let paths = Arc::new(Paths { root: root.clone() });
    for dir in [paths.media(), paths.avatars()] {
        std::fs::create_dir_all(dir)?;
    }
    let settings = Settings::load(&paths.settings());
    if store::is_damaged(&paths.archive()) {
        let aside = store::set_aside(&paths.archive())?;
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title("Tern's archive was damaged")
            .set_description(format!("Tern starts with an empty archive. The damaged one was kept as {}.", aside.display()))
            .show();
    }
    let backend_store = Arc::new(Store::open(&paths.archive())?);
    if let Err(error) = backend_store.live_in(&paths.root) {
        log::warn!("the archive could not follow its folder: {error}");
    }
    let linked = args.demo || backend_store.get("me").is_some_and(|me| !me.is_empty());
    // The interface reads through its own connection, so a history import never makes it wait.
    let store = Arc::new(Store::open(&paths.archive())?);
    let (backend, events) = wa::start(paths.clone(), backend_store, Policy::of(&settings), args.demo);
    let ended = events.clone();

    let app = gpui_platform::application().with_assets(assets::Assets).with_quit_mode(QuitMode::Explicit);
    app.run(move |cx: &mut App| {
        cx.set_app_identity(&platform::APP_ID, &platform::PRODUCT);
        assets::load_fonts(cx);
        cx.set_global(SettingsGlobal { value: settings.clone(), path: paths.settings() });
        icon::install(root.clone(), cx);
        ui::init(cx);

        let hub = Hub::install(store, backend, events, root.clone(), args.demo, cx);
        update::install(&root, args.again(), args.demo, scripted, cx);
        if !scripted {
            notify::install(cx);
        }
        cx.on_app_quit(move |cx| {
            hub.update(cx, |h, _| {
                h.flush();
                h.send(Command::Shutdown);
            });
            // Here too, because Windows ends the process right after this when it shuts down.
            settings::save_now();
            // A sound device or a slow network must not keep a closed app running, but photos that somebody has just
            // sent may.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(1));
                wa::wait_for_files();
                std::thread::sleep(std::time::Duration::from_secs(3));
                std::process::exit(0);
            });
            async {}
        })
        .detach();

        let options = window_options(&settings, starts_hidden(&args, &settings, linked), scripted, cx);
        let opened = cx.open_window(options, |window, cx| {
            let shell = cx.new(|cx| Shell::new(window, cx));
            cx.new(|cx| gpui_component::Root::new(shell, window, cx))
        });
        let (settings, args) = (settings.clone(), args.clone());
        cx.spawn(async move |cx| {
            let window = match opened.await {
                Ok(w) => w,
                Err(error) => {
                    log::error!("opening the window: {error:#}");
                    cx.update(|cx| cx.quit());
                    return;
                }
            };
            window
                .update(cx, |_, window, cx| {
                    ui::call::install(window, cx);
                    ui::popout::install(window, cx)
                })
                .ok();
            #[cfg(feature = "shots")]
            if let Some((script, out)) = args.shots {
                shots::play(window.into(), script, out, cx).await;
                return;
            }
            let _ = args;
            window
                .update(cx, |_, window, cx| {
                    apply_window_settings(&settings, window);
                    ui::zoom::keep(window, cx);
                    window.on_window_should_close(cx, |window, cx| {
                        ui::shell::close_window(window, cx);
                        false
                    });
                    cx.hub().update(cx, |hub, cx| {
                        hub.send(Command::Front(window.is_window_active()));
                        cx.observe_window_activation(window, |hub, window, _| hub.send(Command::Front(window.is_window_active()))).detach();
                    });
                    tray::install(window, instance, cx);
                    ui::dialogs::install_reminders(window, cx);
                })
                .ok();
        })
        .detach();
    });
    settings::save_now();
    // The windows are gone; the backend still stores what arrived last and closes the connection. Its
    // end of the channel goes away with it.
    while !matches!(ended.try_recv(), Err(async_channel::TryRecvError::Closed)) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Ok(())
}

/// Whether only the icon beside the clock shows at first. Windows starts Tern with `--hidden`; somebody
/// who starts it by hand and has no account yet must see how to link one.
fn starts_hidden(args: &Args, s: &Settings, linked: bool) -> bool {
    args.hidden || (s.start_hidden && linked)
}

fn window_options(s: &Settings, hidden: bool, scripted: bool, cx: &App) -> WindowOptions {
    let fallback = Bounds::centered(None, size(px(1180.), px(780.)), cx);
    // A place on a monitor that is gone would open the window out of reach.
    let saved = s
        .window
        .map(|[x, y, w, h]| Bounds::new(point(px(x), px(y)), size(px(w.max(480.)), px(h.max(420.)))))
        .filter(|b| cx.displays().iter().any(|d| d.bounds().contains(&(b.origin + point(px(60.), px(20.))))));
    let bounds = saved.unwrap_or(fallback);
    WindowOptions {
        window_bounds: Some(if s.maximized && !scripted { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }),
        titlebar: Some(TitlebarOptions { title: Some("Tern".into()), appears_transparent: true, traffic_light_position: None }),
        window_min_size: Some(size(px(480.), px(440.))),
        focus: !hidden && !scripted,
        show: !hidden && !scripted,
        app_id: Some(platform::APP_ID.clone()),
        ..Default::default()
    }
}

/// The preferences that change the window itself rather than what is drawn in it.
pub fn apply_window_settings(s: &Settings, window: &Window) {
    platform::block_capture(window, s.block_capture);
    platform::keep_on_top(window, s.on_top);
}

/// The icon beside the clock, and what comes back through it.
mod tray {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    use super::*;

    enum Ask {
        Show,
        Quit,
        /// For an installer, which may open Tern again.
        MakeRoom,
    }

    struct Tray {
        icon: tray_icon::TrayIcon,
        _instance: Option<platform::Instance>,
    }
    impl gpui::Global for Tray {}

    fn from_picture(picture: image::RgbaImage) -> Option<tray_icon::Icon> {
        let (w, h) = picture.dimensions();
        tray_icon::Icon::from_rgba(picture.into_raw(), w, h).ok()
    }

    /// Shows another picture beside the clock.
    pub fn set_icon(picture: image::RgbaImage, cx: &App) {
        if let (Some(tray), Some(icon)) = (cx.try_global::<Tray>(), from_picture(picture))
            && let Err(error) = tray.icon.set_icon(Some(icon))
        {
            log::warn!("tray icon: {error}");
        }
    }

    pub fn install(window: &mut Window, instance: Option<platform::Instance>, cx: &mut App) {
        let (tx, rx) = async_channel::unbounded();
        let menu = Menu::new();
        let (show, quit) = (MenuItem::new("Open Tern", true, None), MenuItem::new("Quit", true, None));
        let _ = menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit]);
        let quit_id = quit.id().clone();
        let sender = tx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let _ = sender.try_send(if e.id == quit_id { Ask::Quit } else { Ask::Show });
        })));
        let sender = tx.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = sender.try_send(Ask::Show);
            }
        }));
        if let Some(i) = &instance {
            let sender = tx.clone();
            i.on_quit(move || {
                let _ = sender.try_send(Ask::MakeRoom);
            });
            i.on_show(move || {
                let _ = tx.try_send(Ask::Show);
            });
        }
        let mut builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("Tern").with_menu_on_left_click(false);
        if let Some(icon) = icon::beside_the_clock(cx).and_then(from_picture) {
            builder = builder.with_icon(icon);
        }
        match builder.build() {
            Ok(icon) => cx.set_global(Tray { icon, _instance: instance }),
            Err(error) => {
                log::error!("tray icon: {error}");
                // Without it a hidden window could not be brought back.
                ui::shell::bring_back(window, cx);
            }
        }
        icon::follow(window, cx);

        window
            .spawn(cx, async move |cx| {
                while let Ok(ask) = rx.recv().await {
                    let done = cx.update(|window, cx| match ask {
                        Ask::Show => ui::shell::bring_back(window, cx),
                        Ask::Quit => cx.quit(),
                        Ask::MakeRoom => {
                            cx.updater().read(cx).leave_note(platform::is_visible(window));
                            cx.quit()
                        }
                    });
                    if done.is_err() {
                        break;
                    }
                }
            })
            .detach();

        // The unread count on the taskbar button follows the hub.
        let hub = cx.hub();
        let mut shown = u32::MAX;
        window
            .observe(&hub, cx, move |hub, window, cx| {
                let unread = hub.read(cx).unread_total();
                if unread != shown {
                    shown = unread;
                    platform::set_badge(window, unread);
                }
            })
            .detach();
        window
            .subscribe(&hub, cx, |_, event, window, cx| {
                if let crate::hub::HubEvent::Arrived { chat, id, mentions_me } = event
                    && !window.is_window_active()
                    && platform::is_visible(window)
                    && notify::worth(chat, id, *mentions_me, cx).is_some()
                {
                    platform::ask_attention(window);
                }
            })
            .detach();
        notify::listen(window, cx);
        ui::keys::listen_anywhere(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> anyhow::Result<Args> {
        Args::parse(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn arguments() {
        assert!(parse("--demo --hidden").unwrap().demo);
        assert_eq!(parse("--profile work").unwrap().profile.as_deref(), Some("work"));
        assert!(parse("--profile ../x").is_err());
        assert!(parse("--nope").is_err());
        let args = parse("--install --quiet --dir C:\\Apps\\Tern\\\"").unwrap();
        assert!(args.job == Some(Job::Install) && args.quiet);
        assert_eq!(args.dir, Some("C:\\Apps\\Tern\\".into()));
        assert!(parse("--uninstall --dir C:\\Apps").is_err() && parse("--quiet").is_err() && parse("--install --dir").is_err());
        // As the setup hands it on.
        let args = parse("--install --quiet --dir C:\\Apps\\Tern --update C:\\x.txt").unwrap();
        assert_eq!((args.dir, args.update), (Some("C:\\Apps\\Tern".into()), Some("C:\\x.txt".into())));
        for line in ["--update x", "--install --update x", "--install --quiet --update x", "--install --quiet --dir C:\\Apps --update"] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn tern_is_opened_again_as_it_was() {
        for line in ["", "--demo", "--profile work", "--demo --profile work"] {
            assert_eq!(parse(line).unwrap().again().join(" "), line);
        }
        assert_eq!(parse("--hidden --profile work").unwrap().again(), ["--profile", "work"]);
    }

    #[test]
    fn hidden_starts() {
        let by_hand = Args::default();
        let by_windows = Args { hidden: true, ..Default::default() };
        let (shown, tucked) = (Settings::default(), Settings { start_hidden: true, ..Default::default() });
        assert!(!starts_hidden(&by_hand, &shown, true) && starts_hidden(&by_hand, &tucked, true));
        assert!(!starts_hidden(&by_hand, &tucked, false), "the code to scan must be seen");
        // Also when closing the window quits: that says nothing about how Tern starts.
        assert!(starts_hidden(&by_windows, &Settings { close_to_tray: false, ..shown }, true));
    }
}
