//! Off-screen driver, for development: plays a script against the real interface and saves pictures.
//!
//! `tern --demo --shots script.txt out/` never shows a window. One command per line:
//!
//! ```text
//! size 1180 780          resize the window          zoom 1.6     draw everything larger, for a close look
//! mode light|dark        style <name>      set <json of Settings fields>
//! icon <picture file>    makes it the icon of the app, as if it had been chosen
//! open <chat name>       pane chats|status|calls|starred   settings <section>   (a channel is opened like a chat)
//! dialog poll|contact|location|schedule|remind|mute|folders|chat-folders|status|forward|look|export|stats   opens it for the open chat
//! dialog info|media|starred|message|viewer   opens that for the open chat
//! key ctrl-k             type some text           tap enter    lets go of the key too, for a button that has the keyboard
//! click x y              rclick x y        move x y         drag x1 y1 x2 y2    scroll x y dy
//! dclick x y             wait 400          shot name         reads name.png at 1x
//! attach <file>          puts a file into the message field of the open chat
//! hold x1 y1 x2 y2       like drag, but the button stays down          pull x y     moves on with it down
//! keys ctrl|shift        holds only these keys from now on, or none     drop x y     lets go of the button
//! files x y <path>       drops this file there, as from the Explorer; the path may have spaces in it
//! files over x y <path>  only holds it there       files away    takes it out of the window again
//! update available|downloading|ready|installing|failed|not-installed|installed|none   a made-up new version in this state
//! offline <reason>       the connection is gone, for this reason or none       online     and is there again
//! ```
//!
//! Commands for the pointer can end in `ctrl` or `shift`, which are then held: `click 300 200 shift`.
//!
//! `call` in front of a command for the pointer, the keys or a picture means the window of the call, or that of a
//! chat when there is one: `callshot name`, `callclick x y`, `callkey escape`.
//!
//! Coordinates are window pixels at scale 1, as seen in the saved picture.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{
    AnyWindowHandle, AsyncApp, FileDropEvent, KeyUpEvent, Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, TouchPhase, Window, point, px, size,
};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::Connection;
use crate::settings::change;
use crate::theme::{Mode, Style};
use crate::ui::nav;
use crate::ui::settings::Section;
use crate::ui::shell::Pane;

static PLAYING: AtomicBool = AtomicBool::new(false);

/// Whether pictures are being taken, and no window may show itself.
pub fn playing() -> bool {
    PLAYING.load(Ordering::Relaxed)
}

pub async fn play(window: AnyWindowHandle, script: String, out: String, cx: &mut AsyncApp) {
    PLAYING.store(true, Ordering::Relaxed);
    let result = run(window, &script, Path::new(&out), cx).await;
    if let Err(error) = &result {
        eprintln!("shots: {error:#}");
    }
    std::process::exit(result.is_err() as i32);
}

async fn frames(window: AnyWindowHandle, ms: u64, cx: &mut AsyncApp) -> anyhow::Result<()> {
    // Animations measure real time from the first frame they are drawn in, so frames must be drawn.
    for _ in 0..=(ms / 16) {
        for w in cx.update(|cx| cx.windows()) {
            let drawn = w.update(cx, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            // The window of a call may close at any moment; the main one may not.
            if w == window {
                drawn?
            }
        }
        cx.background_executor().timer(Duration::from_millis(16)).await;
    }
    Ok(())
}

fn at(words: &[&str]) -> anyhow::Result<Vec<f32>> {
    Ok(words.iter().map(|w| w.parse::<f32>()).collect::<Result<_, _>>()?)
}

/// Takes the keys to hold from the end of a command.
fn held(words: &mut Vec<&str>) -> Modifiers {
    let mut keys = Modifiers::default();
    while let Some(key) = words.pop_if(|w| matches!(*w, "ctrl" | "shift")) {
        (keys.control, keys.shift) = (keys.control || key == "ctrl", keys.shift || key == "shift");
    }
    keys
}

fn press(window: &mut Window, cx: &mut gpui::App, p: Point<Pixels>, button: MouseButton, click_count: usize, modifiers: Modifiers) {
    window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers }), cx);
    window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { button, position: p, modifiers, click_count, first_mouse: false }), cx);
}
fn pull(window: &mut Window, cx: &mut gpui::App, p: Point<Pixels>, modifiers: Modifiers) {
    window.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: Some(MouseButton::Left), modifiers }), cx);
}
fn release(window: &mut Window, cx: &mut gpui::App, p: Point<Pixels>, button: MouseButton, click_count: usize, modifiers: Modifiers) {
    window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { button, position: p, modifiers, click_count }), cx);
}

async fn run(main: AnyWindowHandle, script: &str, out: &Path, cx: &mut AsyncApp) -> anyhow::Result<()> {
    std::fs::create_dir_all(out)?;
    let text = std::fs::read_to_string(script)?;
    // The demo account needs a moment to fill the archive.
    frames(main, 900, cx).await?;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let mut words: Vec<&str> = rest.split_whitespace().collect();
        let modifiers = held(&mut words);
        let (window, command) = match command.strip_prefix("call") {
            Some(command) => {
                let call = cx.update(|cx| cx.windows()).into_iter().find(|w| *w != main);
                (call.ok_or_else(|| anyhow::anyhow!("no call is on screen"))?, command)
            }
            None => (main, command),
        };
        match command {
            "size" => {
                let v = at(&words)?;
                window.update(cx, |_, w, _| w.resize(size(px(v[0]), px(v[1]))))?;
            }
            "zoom" => {
                let zoom = rest.parse()?;
                window.update(cx, |_, w, cx| crate::ui::zoom::set(zoom, w, cx))?;
                frames(main, 100, cx).await?;
            }
            "mode" => {
                let mode = if rest == "dark" { Mode::Dark } else { Mode::Light };
                cx.update(|cx| change(cx, |s| s.appearance.mode = mode));
            }
            "style" => {
                let style = Style::ALL.iter().find(|s| s.label().eq_ignore_ascii_case(rest)).copied().unwrap_or_default();
                cx.update(|cx| {
                    change(cx, |s| {
                        let mode = s.appearance.mode;
                        s.appearance = style.appearance();
                        s.appearance.mode = mode;
                    })
                });
            }
            "set" => {
                let patch: serde_json::Value = serde_json::from_str(rest)?;
                cx.update(|cx| {
                    change(cx, |s| {
                        let mut all = serde_json::to_value(&*s).unwrap_or_default();
                        merge(&mut all, patch);
                        if let Ok(new) = serde_json::from_value(all) {
                            *s = new;
                        }
                    })
                });
            }
            "update" => cx.update(|cx| {
                use crate::update::ActiveUpdater;
                cx.updater().update(cx, |u, cx| u.pretend(rest, cx))
            })?,
            "offline" | "online" => cx.update(|cx| {
                let connection = if command == "online" { Connection::Online } else { Connection::Offline(rest.to_owned()) };
                cx.hub().update(cx, |h, cx| {
                    h.connection = connection;
                    cx.emit(HubEvent::Connection);
                    cx.notify()
                })
            }),
            "icon" => {
                let path = rest.into();
                cx.update(|cx| crate::icon::take(path, cx));
            }
            "open" => {
                let jid = cx.update(|cx| {
                    let hub = cx.hub();
                    let h = hub.read(cx);
                    let mut all = h.chats.iter().chain(h.channels.iter().map(|c| &c.chat));
                    all.find(|c| c.name.to_lowercase().contains(&rest.to_lowercase())).map(|c| c.jid.clone())
                });
                let jid = jid.ok_or_else(|| anyhow::anyhow!("no chat called {rest}"))?;
                window.update(cx, |_, w, cx| nav::open_chat(jid, w, cx))?;
            }
            "attach" => {
                let path = rest.into();
                window.update(cx, |_, w, cx| {
                    nav::shell(w, cx, move |s, w, cx| {
                        if let Some(chat) = s.chat.clone() {
                            chat.update(cx, |c, cx| c.attach(vec![path], w, cx))
                        }
                    })
                })?;
            }
            "pane" => {
                let pane = match rest {
                    "status" => Pane::Status,
                    "calls" => Pane::Calls,
                    "starred" => Pane::Starred,
                    _ => Pane::Chats,
                };
                window.update(cx, |_, w, cx| nav::shell(w, cx, move |s, w, cx| s.show(pane, w, cx)))?;
            }
            "settings" => {
                let section = match rest {
                    "appearance" => Section::Appearance,
                    "chats" => Section::Chats,
                    "notifications" => Section::Notifications,
                    "calls" => Section::Calls,
                    "privacy" => Section::Privacy,
                    "storage" => Section::Storage,
                    "shortcuts" => Section::Shortcuts,
                    "about" => Section::About,
                    _ => Section::Account,
                };
                window.update(cx, |_, w, cx| nav::shell(w, cx, move |s, w, cx| s.open_settings(section, w, cx)))?;
            }
            "dialog" => window.update(cx, |_, w, cx| {
                use crate::ui::{dialogs, info::Page};
                let hub = cx.hub();
                let (chat, last, seen) = {
                    let h = hub.read(cx);
                    let chat = h.open_chat().map(str::to_owned).or_else(|| h.chats.first().map(|c| c.jid.clone())).unwrap_or_default();
                    let page = h.store.page_before(&chat, None, 200).unwrap_or_default();
                    let mine = page.iter().rev().find(|m| m.from_me).or(page.last()).map(|m| m.id.clone()).unwrap_or_default();
                    let seen = h.store.gallery(&chat, &[crate::model::Kind::Image, crate::model::Kind::Video], 50).unwrap_or_default();
                    (chat, mine, seen.last().map(|m| m.id.clone()).unwrap_or_default())
                };
                match rest {
                    "poll" => dialogs::poll(chat, w, cx),
                    "contact" => dialogs::contact(chat, w, cx),
                    "location" => dialogs::location(chat, w, cx),
                    "schedule" => dialogs::schedule(crate::model::Written { chat, text: "Happy birthday!".into(), ..Default::default() }, |_, _| {}, w, cx),
                    "remind" => dialogs::remind(chat, last, w, cx),
                    "mute" => dialogs::mute(chat, w, cx),
                    "folders" => dialogs::folders(None, w, cx),
                    "chat-folders" => dialogs::folders(Some(chat), w, cx),
                    "status" => dialogs::new_status(w, cx),
                    "look" => crate::ui::extras::chat_look(chat, w, cx),
                    "export" => crate::ui::extras::export(chat, w, cx),
                    "stats" => crate::ui::extras::stats(chat, w, cx),
                    "forward" => dialogs::forward(chat, vec![last], w, cx),
                    "info" => nav::info(Page::Chat(chat), w, cx),
                    "media" => nav::info(Page::Media(chat), w, cx),
                    "starred" => nav::info(Page::Starred(chat), w, cx),
                    "message" => nav::info(Page::Message { chat, id: last }, w, cx),
                    "viewer" => nav::viewer(chat, seen, None, w, cx),
                    other => log::warn!("no dialog called {other}"),
                }
            })?,
            "key" | "tap" => {
                for k in words {
                    // The parser wants a static string; the driver exits within the minute.
                    let k = Keystroke::parse(Box::leak(k.to_owned().into_boxed_str())).map_err(|e| anyhow::anyhow!("{e}"))?;
                    window.update(cx, |_, w, cx| {
                        w.dispatch_keystroke(k.clone(), cx);
                        if command == "tap" {
                            w.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke: k }), cx);
                        }
                    })?;
                    frames(main, 16, cx).await?;
                }
            }
            "type" => {
                for c in rest.chars() {
                    let k = Keystroke {
                        modifiers: Modifiers::default(),
                        key: if c == ' ' { "space".into() } else { c.to_lowercase().to_string() },
                        key_char: Some(c.to_string()),
                    };
                    window.update(cx, |_, w, cx| w.dispatch_keystroke(k, cx))?;
                }
            }
            "move" => {
                let v = at(&words)?;
                let p = point(px(v[0]), px(v[1]));
                window.update(cx, |_, w, cx| {
                    w.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent { position: p, pressed_button: None, modifiers }), cx)
                })?;
            }
            "click" | "dclick" | "rclick" => {
                let v = at(&words)?;
                let p = point(px(v[0]), px(v[1]));
                let button = if command == "rclick" { MouseButton::Right } else { MouseButton::Left };
                let times = if command == "dclick" { 2 } else { 1 };
                window.update(cx, |_, w, cx| press(w, cx, p, button, times, modifiers))?;
                frames(main, 32, cx).await?;
                window.update(cx, |_, w, cx| release(w, cx, p, button, times, modifiers))?;
            }
            "drag" | "hold" => {
                let v = at(&words)?;
                let (a, b) = (point(px(v[0]), px(v[1])), point(px(v[2]), px(v[3])));
                window.update(cx, |_, w, cx| press(w, cx, a, MouseButton::Left, 1, modifiers))?;
                for i in 1..=8 {
                    let f = i as f32 / 8.;
                    let p = point(a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f);
                    window.update(cx, |_, w, cx| pull(w, cx, p, modifiers))?;
                    frames(main, 16, cx).await?;
                }
                if command == "drag" {
                    window.update(cx, |_, w, cx| release(w, cx, b, MouseButton::Left, 1, modifiers))?;
                }
            }
            "pull" | "drop" => {
                let v = at(&words)?;
                let p = point(px(v[0]), px(v[1]));
                window.update(cx, |_, w, cx| pull(w, cx, p, modifiers))?;
                if command == "drop" {
                    window.update(cx, |_, w, cx| release(w, cx, p, MouseButton::Left, 1, modifiers))?;
                }
            }
            "files" if rest == "away" => {
                window.update(cx, |_, w, cx| w.dispatch_event(PlatformInput::FileDrop(FileDropEvent::Exited), cx))?;
            }
            "files" => {
                let (held, rest) = rest.strip_prefix("over ").map_or((false, rest), |rest| (true, rest));
                let mut parts = rest.splitn(3, ' ');
                let p = at(&[parts.next().unwrap_or_default(), parts.next().unwrap_or_default()])?;
                let (p, path) = (point(px(p[0]), px(p[1])), std::path::absolute(parts.next().unwrap_or_default())?);
                anyhow::ensure!(path.is_file(), "no file {}", path.display());
                let paths = gpui::ExternalPaths([path].into_iter().collect());
                window.update(cx, |_, w, cx| crate::ui::shell::let_files_in(w, cx))?;
                let events = [FileDropEvent::Entered { position: p, paths }, FileDropEvent::Pending { position: p }, FileDropEvent::Submit { position: p }];
                for event in events.into_iter().take(if held { 2 } else { 3 }) {
                    window.update(cx, |_, w, cx| w.dispatch_event(PlatformInput::FileDrop(event), cx))?;
                    frames(main, 32, cx).await?;
                }
            }
            "keys" => {
                let event = ModifiersChangedEvent { modifiers, capslock: Default::default() };
                window.update(cx, |_, w, cx| w.dispatch_event(PlatformInput::ModifiersChanged(event), cx))?;
            }
            "scroll" => {
                let v = at(&words)?;
                let event = ScrollEvent {
                    position: point(px(v[0]), px(v[1])),
                    delta: ScrollDelta::Pixels(point(px(0.), px(v[2]))),
                    modifiers: Modifiers::default(),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                };
                window.update(cx, |_, w, cx| w.dispatch_event(PlatformInput::Scroll(event), cx))?;
            }
            "wait" => frames(main, rest.parse()?, cx).await?,
            "shot" => {
                frames(main, 260, cx).await?;
                let (image, scale) = window.update(cx, |_, w, cx| {
                    w.refresh();
                    w.draw(cx).clear(cx);
                    (w.render_to_image(), crate::platform::handle(w).map_or(1., crate::platform::system_scale))
                })?;
                let mut image = image?;
                if scale > 1.01 {
                    let (w, h) = ((image.width() as f32 / scale) as u32, (image.height() as f32 / scale) as u32);
                    image = image::imageops::resize(&image, w, h, image::imageops::FilterType::CatmullRom);
                }
                let path = out.join(format!("{rest}.png"));
                image.save(&path)?;
                println!("saved {}", path.display());
            }
            other => anyhow::bail!("unknown command {other}"),
        }
        frames(main, 48, cx).await?;
    }
    Ok(())
}

fn merge(into: &mut serde_json::Value, patch: serde_json::Value) {
    match (into, patch) {
        (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
            for (k, v) in b {
                merge(a.entry(k).or_insert(serde_json::Value::Null), v);
            }
        }
        (a, b) => *a = b,
    }
}
