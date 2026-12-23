//! What others see, what this computer shows, and who gets in.

use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, Window, div, prelude::FluentBuilder, px};

use super::passcode::{self, Task};
use super::{SettingsPane, policy_toggle, toggle};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::{ActiveSettings, change};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::nav::{self, Menu};
use crate::wa::Command;

/// WhatsApp's name of each account-wide rule, ours, and the values it takes.
const RULES: &[(&str, &str, &str, &[&str])] = &[
    ("last", "Last seen", "Who can see when you were last here", &["all", "contacts", "contact_blacklist", "none"]),
    ("online", "Online", "Who can see that you are here now", &["all", "match_last_seen"]),
    ("profile", "Profile photo", "Who can see your photo", &["all", "contacts", "contact_blacklist", "none"]),
    ("status", "About", "Who can read your about text", &["all", "contacts", "contact_blacklist", "none"]),
    ("readreceipts", "Read receipts", "Off also hides theirs from you. Groups always send them.", &["all", "none"]),
    ("groupadd", "Groups", "Who can add you to a group without asking", &["all", "contacts", "contact_blacklist"]),
];

fn value_label(category: &str, value: &str) -> &'static str {
    match (category, value) {
        ("readreceipts", "all") => "On",
        ("readreceipts", _) => "Off",
        (_, "all") => "Everyone",
        (_, "contacts") => "My contacts",
        (_, "contact_blacklist") => "My contacts except…",
        (_, "match_last_seen") => "Same as last seen",
        (_, "none") => "Nobody",
        _ => "Set on your phone",
    }
}

const LOCK_AFTER: [u32; 5] = [0, 1, 5, 15, 60];
fn after_label(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        60 => "After 1 hour".into(),
        1 => "After 1 minute".into(),
        m => format!("After {m} minutes"),
    }
}

/// A button showing the current value, which opens the others.
fn chooser(id: (&'static str, usize), label: String, menu: impl Fn() -> Menu + 'static, off: bool, cx: &App) -> AnyElement {
    row()
        .flex_none()
        .relative()
        .child(button(id, label).disabled(off).on_open(move |at, window, cx| nav::menu(menu(), at, window, cx)))
        .child(icon("caret-down", 12., cx.look().t.text3).ml(px(6.)))
        .into_any_element()
}

impl SettingsPane {
    pub(super) fn privacy(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = cx.settings().clone();
        let t = cx.look().t.clone();
        let ghost = !s.send_read && !s.send_typing && !s.appear_online;
        let seen = {
            let mut hidden = vec![];
            if !s.send_read {
                hidden.push("whether you read a message");
            }
            if !s.send_typing {
                hidden.push("when you type or record");
            }
            if !s.appear_online {
                hidden.push("that you are online on this computer");
            }
            match hidden.as_slice() {
                [] => "Others see when you read, type and are online.".to_owned(),
                [one] => format!("Others cannot see {one}."),
                [rest @ .., last] => format!("Others cannot see {} or {last}.", rest.join(", ")),
            }
        };
        let flip = move |on: bool, _: &mut Window, cx: &mut App| {
            change(cx, |s| (s.send_read, s.send_typing, s.appear_online) = (!on, !on, !on));
            super::tell_backend(cx)
        };
        let ghost_card = section("Ghost mode", cx)
            .note("Only for this computer: your phone keeps doing what it is set to do. Playing a voice message also stays unseen while read receipts are off.")
            .row(
                row()
                    .px(px(14.))
                    .py(px(12.))
                    .gap(px(14.))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(40.))
                            .rounded(px(12.))
                            .bg(if ghost { t.accent.opacity(0.16) } else { t.field })
                            .child(icon(if ghost { "ghost-fill" } else { "ghost" }, 22., if ghost { t.accent_ink } else { t.text2 })),
                    )
                    .child(grow().child("Ghost mode").child(hint(seen, cx)))
                    .child(switch("ghost", "Ghost mode", ghost, flip)),
            )
            .row(policy_toggle("reads", "Send read receipts", "Their ticks turn blue when you have read a message", s.send_read, |s, on| s.send_read = on, cx))
            .row(policy_toggle("typing", "Show when I type", "They see typing and recording", s.send_typing, |s, on| s.send_typing = on, cx))
            .row(policy_toggle("online", "Appear online", "They see online while Tern is in front. Off may also hide their last seen from you.", s.appear_online, |s, on| s.appear_online = on, cx));

        let here = section("On this computer", cx)
            .row(policy_toggle("deleted", "Keep deleted messages", "Messages others delete stay readable here, marked as deleted", s.keep_deleted, |s, on| s.keep_deleted = on, cx))
            .row(toggle("discreet", "Discreet mode", "Hides names, messages and pictures from people beside you. Ctrl+Shift+H", s.discreet, |s, on| s.discreet = on, cx))
            .row(setting(
                "Hide from screenshots",
                "Tern is left out of screenshots, recordings and shared screens",
                switch("capture", "Hide from screenshots", s.block_capture, |on, window, cx| {
                    change(cx, |s| s.block_capture = on);
                    crate::platform::block_capture(window, on)
                }),
                cx,
            ));

        let has_code = s.lock_code.is_some();
        let lock = section("Passcode", cx)
            .note("Keeps people at this computer out of Tern. It does not encrypt the archive on disk.")
            .row(setting(
                if has_code { "Passcode is on" } else { "Passcode" },
                if has_code { "Ctrl+Shift+L locks Tern at once" } else { "Ask for a code before showing anything" },
                row()
                    .flex_none()
                    .gap(px(8.))
                    .when(!has_code, |el| el.child(button("set-code", "Set passcode…").primary().on_click(|_, w, cx| passcode::open(Task::Set, w, cx))))
                    .when(has_code, |el| {
                        el.child(button("change-code", "Change…").on_click(|_, w, cx| passcode::open(Task::Change, w, cx)))
                            .child(button("remove-code", "Remove…").danger().on_click(|_, w, cx| passcode::open(Task::Remove, w, cx)))
                    }),
                cx,
            ))
            .when(has_code, |c| {
                let now = s.lock_after;
                let menu = move || {
                    LOCK_AFTER.iter().fold(Menu::new(), |m, &v| m.item("timer", after_label(v), move |_, cx| change(cx, |s| s.lock_after = v)).checked(v == now))
                };
                c.row(setting("Lock automatically", "When Tern has not been used for a while", chooser(("after", 0), after_label(now), menu, false, cx), cx))
            });

        vec![ghost_card.into_any_element(), here.into_any_element(), lock.into_any_element(), account_rules(cx), blocked(cx)]
    }
}

fn account_rules(cx: &App) -> AnyElement {
    let hub = cx.hub();
    let h = hub.read(cx);
    let (online, known) = (h.is_online(), h.privacy.clone());
    let card = section("Your WhatsApp account", cx).note("These belong to your account and count on your phone too. Lists of exceptions are kept on your phone.");
    if known.is_empty() {
        let t = &cx.look().t;
        return card
            .row(
                row()
                    .px(px(14.))
                    .py(px(14.))
                    .gap(px(10.))
                    .map(|el| if online { el.child(spinner(16., t.text3, cx)) } else { el.child(icon("warning-circle", 16., t.text3)) })
                    .child(grow().child(hint(if online { "Asking WhatsApp for your privacy settings" } else { "These can be read while Tern is connected." }, cx)))
                    .child(button("privacy-again", "Try again").small().disabled(!online).on_click(|_, _, cx| cx.hub().read(cx).send(Command::LoadPrivacy))),
            )
            .into_any_element();
    }
    let rows = RULES.iter().enumerate().filter_map(|(i, (category, label, about, values))| {
        let value = known.iter().find(|(c, _)| c == category)?.1.clone();
        let now = value.clone();
        let menu = move || {
            values.iter().filter(|v| **v != "contact_blacklist" || now == **v).fold(Menu::new(), |m, &v| {
                m.item(glyph(v), value_label(category, v), move |_, cx| {
                    cx.hub().read(cx).send(Command::SetPrivacy { category: (*category).into(), value: v.into() })
                })
                .checked(now == v)
            })
        };
        Some(setting(*label, *about, chooser(("rule", i), value_label(category, &value).to_owned(), menu, !online, cx), cx).into_any_element())
    });
    let rows: Vec<_> = rows.collect();
    card.rows(rows).into_any_element()
}
fn glyph(value: &str) -> &'static str {
    match value {
        "all" => "globe",
        "contacts" => "users",
        "contact_blacklist" => "user",
        "none" => "eye-slash",
        _ => "clock",
    }
}

fn blocked(cx: &App) -> AnyElement {
    let hub = cx.hub();
    let h = hub.read(cx);
    let mut people: Vec<(String, String, Option<String>)> =
        h.blocked.iter().map(|jid| (jid.clone(), h.name(jid), h.chat(jid).and_then(|c| c.avatar.clone()))).collect();
    people.sort_by_key(|p| p.1.to_lowercase());
    let online = h.is_online();
    let card = section("Blocked contacts", cx).note("They cannot message or call you. Block someone from their chat's info panel.");
    if people.is_empty() {
        return card.row(row().px(px(14.)).py(px(14.)).gap(px(10.)).child(icon("prohibit", 18., cx.look().t.text3)).child(hint("Nobody is blocked.", cx))).into_any_element();
    }
    card.rows(people.into_iter().enumerate().map(|(i, (jid, name, face))| {
        let who = jid.clone();
        row()
            .min_h(px(52.))
            .px(px(14.))
            .py(px(8.))
            .gap(px(12.))
            .child(avatar(&jid, &name, face.as_deref(), 34.))
            .child(
                grow()
                    .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(private(&name, cx)))
                    .child(hint(private(&phone_label(&jid), cx), cx)),
            )
            .child(
                button(("unblock", i), "Unblock")
                    .disabled(!online)
                    .on_click(move |_, _, cx| cx.hub().read(cx).send(Command::Block { jid: who.clone(), on: false })),
            )
            .into_any_element()
    }))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_allowed_value_has_a_name() {
        for (category, _, _, values) in RULES {
            for v in *values {
                assert_ne!(value_label(category, v), "Set on your phone", "{category} {v}");
            }
        }
        assert_eq!(value_label("last", "something new"), "Set on your phone");
    }
}
