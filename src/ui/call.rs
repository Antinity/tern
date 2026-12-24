//! Calls on screen: somebody calling, and the call that is going on, in a small window of its own that
//! stays in front, so that one can go on doing something else.
//!
//! There is one such window at most. It is a banner while somebody calls and turns into the card of the
//! call when it is answered; hiding the main window in the tray does not touch it.

mod desk;
mod menu;
mod picture;
mod view;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, Global, Task, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, point, px, size,
};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::platform;
use crate::settings::{ActiveSettings, Settings};
use crate::ui::nav::{self, Toast};
use crate::ui::sidebar::row::has_left;
use crate::ui::{fmt, kit, shell};
use crate::wa::Command;
use view::CallView;

struct Calls {
    main: AnyWindowHandle,
    window: Option<(AnyWindowHandle, Entity<CallView>)>,
    opening: bool,
    /// Closes the window once it has faded; a call that comes before then keeps it.
    leaving: Option<Task<()>>,
    /// Rings for as long as it is kept.
    sound: Option<crate::call::Sound>,
}
impl Global for Calls {}

/// Watches the hub and opens and closes the window. `window` is the main one.
pub fn install(window: &mut Window, cx: &mut App) {
    cx.set_global(Calls { main: window.window_handle(), window: None, opening: false, leaving: None, sound: None });
    let hub = cx.hub();
    cx.subscribe(&hub, |_, event, cx| {
        if *event == HubEvent::Call {
            follow(cx)
        }
    })
    .detach();
    // Somebody may have called while the main window was opening.
    cx.defer(follow);
}

/// Calls somebody, or everybody in a group once that was asked about. Whatever offers to call comes here.
pub fn place(chat: &str, video: bool, window: &mut Window, cx: &mut App) {
    let hub = cx.hub();
    if ChatKind::of(chat) != ChatKind::Group {
        return hub.read(cx).send(Command::Call { chat: chat.to_owned(), video });
    }
    let group = hub.read(cx).groups.get(chat).cloned();
    if group.as_ref().is_some_and(|g| has_left(g)) {
        return nav::toast(Toast::new("You are no longer in this group").icon("info"), window, cx);
    }
    let others = group.map_or(0, |g| g.members.iter().filter(|m| !m.me).count());
    let title = format!("Call everyone in {}?", kit::private(&hub.read(cx).name(chat), cx));
    let chat = chat.to_owned();
    // The question says that there will be no pictures, so none are asked for.
    let call = move |_: &mut Window, cx: &mut App| cx.hub().read(cx).send(Command::Call { chat: chat.clone(), video: false });
    nav::propose(title, effect(others, video), "Call", call, window, cx)
}

/// What a call to a group does to the `others` in it, who may not be known yet.
fn effect(others: usize, video: bool) -> String {
    let rings = if others == 0 { "Everybody's phone will ring.".to_owned() } else { format!("{} will ring.", fmt::plural(others, "phone")) };
    if video { format!("{rings} Group calls have no pictures in Tern yet, so this is a voice call.") } else { rings }
}

/// The call that is going on in a few words, for the main window: "Call with Maya" and "02:13". They are apart so that
/// a long name is cut off and not the time. Nothing while somebody is only calling.
pub fn status(cx: &App) -> Option<(String, String)> {
    let hub = cx.hub();
    let call = hub.read(cx).call.as_ref()?;
    if is_offer(call) {
        return None;
    }
    let who = if cx.settings().discreet { "Call".to_owned() } else { format!("Call with {}", name(call, cx)) };
    Some((who, state(call, now_ms())))
}

/// Brings the window of the call to the front, with the keyboard.
pub fn raise(cx: &mut App) {
    let shown = cx.try_global::<Calls>().and_then(|c| c.window.clone());
    if let Some((window, view)) = shown {
        window.update(cx, |_, window, cx| view.update(cx, |v, cx| v.raise(window, cx))).ok();
    }
}

/// Runs `f` in the main window, brought to the front.
fn in_main(cx: &mut App, f: impl FnOnce(&mut Window, &mut App) + 'static) {
    let main = cx.global::<Calls>().main;
    cx.defer(move |cx| {
        main.update(cx, |_, window, cx| {
            if !off_screen() {
                shell::bring_back(window, cx);
            }
            f(window, cx)
        })
        .ok();
    });
}

/// The driver that takes pictures never shows a window and makes no sound.
pub(super) fn off_screen() -> bool {
    #[cfg(feature = "shots")]
    return crate::shots::playing();
    #[cfg(not(feature = "shots"))]
    false
}

/// Makes the window say what the hub knows: opens it, changes it or lets it go.
fn follow(cx: &mut App) {
    let hub = cx.hub();
    let call = hub.read(cx).call.clone();
    let ringing = call.as_ref().is_some_and(|c| {
        let chat = hub.read(cx).chat(&c.chat);
        let hour = chrono::Timelike::hour(&crate::ui::fmt::local(now()));
        is_offer(c) && !off_screen() && rings(cx.settings(), chat.as_deref(), hour)
    });
    let own = crate::call::own_ringtone(&hub.read(cx).root);
    let calls = cx.global_mut::<Calls>();
    match (ringing, &calls.sound) {
        (true, None) => calls.sound = Some(crate::call::ring(own)),
        (false, Some(_)) => calls.sound = None,
        _ => {}
    }
    match (call, calls.window.clone()) {
        (Some(call), Some((window, view))) => {
            calls.leaving = None;
            window.update(cx, |_, window, cx| view.update(cx, |v, cx| v.follow(call, window, cx))).ok();
        }
        (Some(call), None) if !calls.opening => {
            calls.opening = true;
            open(call, cx)
        }
        (None, Some((window, view))) => {
            let wait = window.update(cx, |_, _, cx| view.update(cx, |v, cx| v.leave(cx))).unwrap_or_default();
            let leaving = cx.spawn(async move |cx| {
                cx.background_executor().timer(wait).await;
                cx.update(|cx| {
                    cx.global_mut::<Calls>().window = None;
                    window.update(cx, |_, window, _| window.remove_window()).ok();
                });
            });
            cx.global_mut::<Calls>().leaving = Some(leaving);
        }
        _ => {}
    }
}

fn open(call: Call, cx: &mut App) {
    let main = cx.global::<Calls>().main;
    let main = main.update(cx, |_, window, _| platform::handle(window)).ok().flatten();
    let options = WindowOptions {
        // Where it really goes is said in the pixels of the desktop, once there is a window to ask.
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), size(px(200.), px(120.))))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        // It is never the active window while one does something else, and still shows a moving picture.
        inactive_frame_interval: None,
        app_id: Some(platform::APP_ID.clone()),
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| cx.new(|cx| CallView::new(call, main, window, cx)));
    cx.spawn(async move |cx| {
        let opened = opened.await;
        let zoom = cx.update(|cx| {
            cx.global_mut::<Calls>().opening = false;
            cx.settings().zoom
        });
        let window = match opened {
            Ok(w) => w,
            Err(error) => return log::error!("opening the window of a call: {error:#}"),
        };
        let Ok((view, handle)) = window.update(cx, |_, window, cx| (cx.entity(), platform::handle(window))) else { return };
        if let Some(handle) = handle {
            // Windows answers these at once, by calling back into the app, so nothing may be borrowed here.
            desk::bare(handle);
            if zoom != 1. {
                platform::announce_scale(handle, zoom);
            }
            if let Ok(place) = window.update(cx, |view, window, _| view.place(window)) {
                desk::put(handle, place);
            }
            if !off_screen() {
                desk::show(handle);
            }
        }
        cx.update(|cx| {
            cx.global_mut::<Calls>().window = Some((window.into(), view));
            // The call may have changed, or be over, by now.
            follow(cx)
        });
    })
    .detach();
}

/// Somebody calls and I have not answered.
fn is_offer(call: &Call) -> bool {
    call.incoming && call.phase == CallPhase::Ringing
}

/// Whether a call may make a sound. It is always shown: silence is what was asked for, not absence.
fn rings(s: &Settings, chat: Option<&Chat>, hour: u32) -> bool {
    if !s.ringtone {
        return false;
    }
    let Some(chat) = chat else { return !s.is_quiet(hour) };
    match chat.alert {
        AlertRule::Never => false,
        AlertRule::Always => true,
        _ => !chat.is_muted(now()) && !(chat.is_group() && !s.notify_groups) && !s.is_quiet(hour),
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The name as it may be shown.
fn name(call: &Call, cx: &App) -> String {
    let hub = cx.hub();
    let hub = hub.read(cx);
    if hub.locked {
        return "Somebody".into();
    }
    if hub.chat(&call.chat).is_some_and(|c| c.locked) {
        return "Locked chat".into();
    }
    let name = if call.name.is_empty() { hub.name(&call.chat) } else { call.name.clone() };
    kit::private(&name, cx)
}

/// The picture of the person or group, unless it is not to be seen.
fn face(call: &Call, cx: &App) -> Option<String> {
    let hub = cx.hub();
    let hub = hub.read(cx);
    match hub.chat(&call.chat) {
        _ if hub.locked => None,
        Some(chat) if chat.locked => None,
        Some(chat) => chat.avatar.clone(),
        None => hub.store.contact(&call.chat).ok().flatten().and_then(|p| p.avatar),
    }
}

/// How far the call is, in a word, or how long it has lasted.
fn state(call: &Call, now_ms: i64) -> String {
    match &call.phase {
        CallPhase::Ringing => "Ringing".into(),
        CallPhase::Calling { rings: false } => "Calling".into(),
        CallPhase::Calling { rings: true } => "Ringing".into(),
        CallPhase::Connecting => "Connecting".into(),
        CallPhase::Active { since } => clock((now_ms - since) / 1000),
        CallPhase::Reconnecting { .. } => "Reconnecting".into(),
        CallPhase::Ended(why) if why.trim().is_empty() => "Call ended".into(),
        CallPhase::Ended(why) => why.clone(),
    }
}

/// 02:13, and 1:02:13 once it takes an hour.
fn clock(seconds: i64) -> String {
    let s = seconds.max(0);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(jid: &str) -> Chat {
        Chat {
            jid: jid.into(),
            name: "Noor".into(),
            kind: ChatKind::of(jid),
            last_ts: 0,
            preview: None,
            unread: 0,
            marked_unread: false,
            mentions: 0,
            pinned: 0,
            archived: false,
            muted_until: 0,
            locked: false,
            favorite: false,
            avatar: None,
            draft: String::new(),
            draft_quote: None,
            note: String::new(),
            folders: vec![],
            ephemeral: 0,
            appearance: None,
            alert: AlertRule::Default,
        }
    }

    #[test]
    fn a_call_rings_unless_silence_was_asked_for() {
        let s = Settings { focus_hours: true, focus_from: 22, focus_to: 7, ..Default::default() };
        let noor = chat("1@s.whatsapp.net");
        assert!(rings(&s, Some(&noor), 12) && rings(&s, None, 12));
        assert!(!rings(&s, Some(&noor), 23) && !rings(&s, None, 23));
        assert!(rings(&s, Some(&Chat { alert: AlertRule::Always, ..noor.clone() }), 23));
        assert!(!rings(&s, Some(&Chat { alert: AlertRule::Never, ..noor.clone() }), 12));
        assert!(!rings(&s, Some(&Chat { muted_until: i64::MAX, ..noor.clone() }), 12));
        assert!(!rings(&Settings { ringtone: false, ..s.clone() }, Some(&noor), 12));
        let group = chat("1@g.us");
        assert!(rings(&s, Some(&group), 12));
        assert!(!rings(&Settings { notify_groups: false, ..s }, Some(&group), 12));
    }

    #[test]
    fn a_group_is_told_how_many_phones_ring() {
        assert_eq!(effect(3, false), "3 phones will ring.");
        assert_eq!(effect(1, false), "1 phone will ring.");
        assert_eq!(effect(0, false), "Everybody's phone will ring.");
        assert!(effect(3, true).starts_with("3 phones will ring. ") && effect(3, true).ends_with("a voice call."));
    }

    /// A button that sent the command itself would ring a whole group without a question.
    #[test]
    fn nothing_else_places_calls() {
        let mut dirs = vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui"))];
        let mut found = vec![];
        while let Some(dir) = dirs.pop() {
            for path in std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    dirs.push(path)
                } else if std::fs::read_to_string(&path).unwrap().contains("Command::Call {") {
                    found.push(path.file_name().unwrap().to_owned())
                }
            }
        }
        assert_eq!(found, ["call.rs"]);
    }

    #[test]
    fn the_state_of_a_call_in_words() {
        let mut call = Call::incoming("1".into(), "a".into(), "Noor".into(), false);
        assert!(is_offer(&call));
        call.phase = CallPhase::Active { since: 10_000 };
        assert_eq!(state(&call, 143_400), "02:13");
        assert_eq!(state(&call, 9_000), "00:00", "a clock that is a little behind");
        assert_eq!(clock(3733), "1:02:13");
        call.phase = CallPhase::Ended(String::new());
        assert_eq!(state(&call, 0), "Call ended");
        call.phase = CallPhase::Ended("No answer".into());
        assert_eq!(state(&call, 0), "No answer");
        assert!(!is_offer(&call));
    }
}
