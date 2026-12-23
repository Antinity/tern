//! Setting, changing and removing the passcode.

use gpui::{
    App, AppContext, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, ParentElement, Render, Styled,
    Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use crate::settings::{ActiveSettings, change, check_code, hash_code};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav::{self, Toast};

pub const SHORTEST: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Task {
    Set,
    Change,
    Remove,
}

pub struct PasscodeDialog {
    task: Task,
    current: Entity<InputState>,
    new: Entity<InputState>,
    again: Entity<InputState>,
    busy: bool,
    problem: Option<&'static str>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<DismissEvent> for PasscodeDialog {}
impl Focusable for PasscodeDialog {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.task == Task::Set { &self.new } else { &self.current }.read(cx).focus_handle(cx)
    }
}

/// What is wrong with a new code, before anything is hashed.
fn problem(new: &str, again: &str) -> Option<&'static str> {
    match () {
        _ if new.chars().count() < SHORTEST => Some("Use at least 4 characters."),
        _ if new != again => Some("The two codes are not the same."),
        _ => None,
    }
}

pub fn open(task: Task, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| PasscodeDialog::new(task, window, cx));
    nav::dialog(view, window, cx);
}

impl PasscodeDialog {
    fn new(task: Task, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut input = |placeholder: &'static str| cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(placeholder));
        let (current, new, again) = (input("Current passcode"), input("New passcode"), input("New passcode again"));
        let subs = [&current, &new, &again]
            .map(|f| {
                cx.subscribe_in(f, window, |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.go(window, cx),
                    InputEvent::Change => {
                        this.problem = None;
                        cx.notify()
                    }
                    _ => {}
                })
            })
            .into();
        Self { task, current, new, again, busy: false, problem: None, _subs: subs }
    }

    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let read = |f: &Entity<InputState>| f.read(cx).value().to_string();
        let (task, current, new, again) = (self.task, read(&self.current), read(&self.new), read(&self.again));
        if task != Task::Remove && let Some(p) = problem(&new, &again) {
            self.problem = Some(p);
            cx.notify();
            return;
        }
        let stored = cx.settings().lock_code.clone();
        self.busy = true;
        cx.notify();
        // Hashing is slow on purpose, so it happens away from the interface.
        let work = cx.background_spawn(async move {
            if task != Task::Set && !stored.is_none_or(|s| check_code(&current, &s)) {
                return Err("That is not the current passcode.");
            }
            Ok((task != Task::Remove).then(|| hash_code(&new)))
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match done {
                    Ok(code) => {
                        let said = match task {
                            Task::Set => "Passcode set. Ctrl+Shift+L locks Tern.",
                            Task::Change => "Passcode changed",
                            Task::Remove => "Passcode removed",
                        };
                        cx.defer(move |cx| change(cx, |s| s.lock_code = code));
                        nav::toast(Toast::new(said).icon("lock-key"), window, cx);
                        cx.emit(DismissEvent)
                    }
                    Err(p) => this.problem = Some(p),
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }
}

impl Render for PasscodeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let (title, verb, about) = match self.task {
            Task::Set => ("Set a passcode", "Set passcode", "Tern asks for it when it starts and when it locks. If you forget it, the only way back in is to remove Tern's data and link your phone again."),
            Task::Change => ("Change passcode", "Change passcode", ""),
            Task::Remove => ("Remove passcode", "Remove passcode", "Anyone who can use this computer can then open Tern."),
        };
        let submit = button("go", verb).busy(self.busy).on_click(cx.listener(|this, _, window, cx| this.go(window, cx)));
        dialog(title, 380., cx)
            .when(!about.is_empty(), |d| d.child(div().text_color(t.text2).line_height(px(19.)).child(about)))
            .when(self.task != Task::Set, |d| d.child(field(&self.current, Some("lock-key"), cx)))
            .when(self.task != Task::Remove, |d| d.child(field(&self.new, Some("lock-key"), cx)).child(field(&self.again, Some("lock-key"), cx)))
            .when_some(self.problem, |d, p| d.child(hint(p, cx).text_color(t.danger)))
            .action(button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
            .action(if self.task == Task::Remove { submit.danger() } else { submit.primary() })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn new_codes_are_long_enough_and_typed_twice() {
        assert!(super::problem("123", "123").is_some());
        assert!(super::problem("1234", "1235").is_some());
        assert!(super::problem("1234", "1234").is_none());
        assert!(super::problem("éééé", "éééé").is_none());
    }
}
