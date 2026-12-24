//! The list that opens above the field while typing `@`, `:` or `/`.

use std::ops::Range;

use emojis::Emoji;
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Role, ScrollStrategy, StatefulInteractiveElement,
    Styled, UniformListScrollHandle, Window, deferred, div, prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::input::InlineToken;

use super::Composer;
use super::text::{Filled, Query, Trigger, addressed, fill, query};
use crate::hub::ActiveHub;
use crate::model::{EVERYONE, GroupInfo, now, phone_label, user_of};
use crate::motion::enter;
use crate::settings::ActiveSettings;
use crate::theme::Look;
use crate::ui::kit::*;
use crate::ui::{fmt, picker};

/// In a larger group only an admin may name everybody at once.
const SMALL_GROUP: usize = 32;

pub(super) fn may_name_all(group: &GroupInfo) -> bool {
    group.i_am_admin || group.members.len() <= SMALL_GROUP
}

const ROW: f32 = 40.;
const SHOWN: usize = 6;

pub(super) enum Choice {
    Person { jid: String, name: String, avatar: Option<String> },
    Emoji(&'static Emoji),
    /// What is shown is what goes in.
    Snippet { shortcut: String, filled: Filled },
}

/// What a row is called for a screen reader.
fn spoken(choice: &Choice) -> String {
    match choice {
        Choice::Person { jid, .. } if jid == EVERYONE => "Everyone in this group".into(),
        Choice::Person { name, .. } => name.clone(),
        Choice::Emoji(e) => e.name().to_owned(),
        Choice::Snippet { shortcut, filled } => format!("{}: {}", shortcut.trim_start_matches('/'), filled.text.chars().take(200).collect::<String>()),
    }
}

pub(super) struct Popup {
    query: Query,
    choices: Vec<Choice>,
    at: usize,
    scroll: UniformListScrollHandle,
}

impl Composer {
    /// Opens, refreshes or closes the popup for what is before the cursor now.
    pub(super) fn refresh_popup(&mut self, cx: &mut Context<Self>) {
        let input = self.input.read(cx);
        let (text, cursor, sel) = (input.value(), input.cursor(), input.selected_range());
        let in_token = |at: usize| input.tokens().iter().any(|s| s.range().contains(&at));
        let found = query(&text, cursor, self.is_group && self.tray.is_empty()).filter(|q| sel.is_empty() && !in_token(q.start));
        let Some(found) = found else {
            self.dismissed = None;
            self.popup = None;
            return;
        };
        if self.dismissed == Some(found.start) {
            return;
        }
        let choices = self.choices(&found, cx);
        if choices.is_empty() {
            self.popup = None;
            return;
        }
        let scroll = self.popup.take().filter(|p| p.query.kind == found.kind).map(|p| p.scroll).unwrap_or_default();
        scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.popup = Some(Popup { query: found, choices, at: 0, scroll });
    }

    fn choices(&self, q: &Query, cx: &mut Context<Self>) -> Vec<Choice> {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let needle = q.text.to_lowercase();
        match q.kind {
            Trigger::Mention => {
                let Some(group) = hub.groups.get(&self.chat) else { return vec![] };
                let mut people: Vec<(bool, String, String)> = group
                    .members
                    .iter()
                    .filter(|m| !m.me && !hub.is_me(&m.jid))
                    .map(|m| (m.jid.clone(), if m.name.is_empty() { hub.name(&m.jid) } else { m.name.clone() }))
                    .filter_map(|(jid, name)| {
                        let low = name.to_lowercase();
                        let first = low.starts_with(&needle);
                        (first || low.split_whitespace().any(|w| w.starts_with(&needle)) || jid.starts_with(&needle))
                            .then_some((!first, name, jid))
                    })
                    .collect();
                people.sort_by_cached_key(|p| (p.0, p.1.to_lowercase()));
                let all = may_name_all(group) && ["all", "everyone"].iter().any(|w| w.starts_with(&needle));
                let all = all.then(|| (false, user_of(EVERYONE).to_owned(), EVERYONE.to_owned()));
                all.into_iter()
                    .chain(people)
                    .map(|(_, name, jid)| {
                        let avatar = hub.chat(&jid).and_then(|c| c.avatar.clone()).or_else(|| {
                            hub.store.contact(&jid).ok().flatten().and_then(|c| c.avatar)
                        });
                        Choice::Person { jid, name, avatar }
                    })
                    .collect()
            }
            Trigger::Emoji => picker::search(&q.text, 24).into_iter().map(Choice::Emoji).collect(),
            Trigger::Snippet => hub
                .store
                .snippets()
                .unwrap_or_default()
                .into_iter()
                .filter(|s| s.shortcut.trim_start_matches('/').to_lowercase().starts_with(&needle))
                .map(|s| Choice::Snippet { filled: self.filled(&s.text, cx), shortcut: s.shortcut })
                .collect(),
        }
    }

    /// A snippet as it is for this chat and at this moment.
    fn filled(&self, text: &str, cx: &App) -> Filled {
        let hub = cx.hub();
        let hub = hub.read(cx);
        fill(text, |blank| match blank {
            "name" if self.is_group => hub.name(&self.chat),
            "name" if hub.is_me(&self.chat) => addressed(&hub.me.name).to_owned(),
            "name" => addressed(&hub.name(&self.chat)).to_owned(),
            "time" => fmt::time(now(), cx.settings().clock_24h),
            "date" => fmt::date(now()),
            _ => cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default().trim_end().to_owned(),
        })
    }

    pub(super) fn dismiss_popup(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(popup) = self.popup.take() else { return false };
        // It must not come straight back with the next letter.
        self.dismissed = Some(popup.query.start);
        cx.notify();
        true
    }

    pub(super) fn move_popup(&mut self, by: isize, cx: &mut Context<Self>) -> bool {
        let Some(popup) = &mut self.popup else { return false };
        popup.at = (popup.at as isize + by).rem_euclid(popup.choices.len() as isize) as usize;
        popup.scroll.scroll_to_item(popup.at, ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    /// Puts the chosen row in the text. False when there is no popup.
    pub(super) fn accept(&mut self, at: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(mut popup) = self.popup.take() else { return false };
        let at = at.unwrap_or(popup.at);
        if at >= popup.choices.len() {
            return false;
        }
        let start = popup.query.start;
        let end = start + 1 + popup.query.text.len();
        let choice = popup.choices.swap_remove(at);
        self.input.update(cx, |s, cx| match choice {
            Choice::Person { jid, name, .. } => {
                let name: String = name.chars().filter(|c| !c.is_control()).collect();
                let label = format!("@{name}");
                if s.replace_range_with_token(start..end, InlineToken::new(jid, label.clone()), window, cx).is_ok() {
                    let after = start + label.len();
                    s.set_selected_range(after..after, cx);
                    s.insert(" ", window, cx);
                }
            }
            Choice::Emoji(e) => {
                let glyph = picker::toned(e, cx.settings().skin_tone);
                s.set_selected_range(start..end, cx);
                s.replace(glyph, window, cx);
                picker::remember(glyph, cx);
            }
            Choice::Snippet { filled, .. } => {
                s.set_selected_range(start..end, cx);
                s.replace(filled.text, window, cx);
                if let Some(at) = filled.cursor {
                    s.set_selected_range(start + at..start + at, cx);
                }
            }
        });
        self.changed(window, cx);
        self.focus(window, cx);
        true
    }

    pub(super) fn render_popup(&self, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popup = self.popup.as_ref()?;
        let t = &look.t;
        let title = match popup.query.kind {
            Trigger::Mention => "Mention someone",
            Trigger::Emoji => "Emoji",
            Trigger::Snippet => "Snippets",
        };
        let rows = popup.choices.len();
        let list = uniform_list(
            "popup-rows",
            rows,
            cx.processor(|this, range: Range<usize>, _, cx| range.filter_map(|i| this.popup_row(i, cx)).collect::<Vec<_>>()),
        )
        .track_scroll(&popup.scroll)
        .h(px(rows.min(SHOWN) as f32 * ROW))
        .w_full();
        let card = surface(look)
            .id("popup")
            .occlude()
            .w_full()
            .max_w(px(420.))
            .p(px(5.))
            .role(Role::ListBox)
            .aria_label(title)
            .child(
                row()
                    .justify_between()
                    .px(px(8.))
                    .pt(px(3.))
                    .pb(px(5.))
                    .child(heading(title, cx))
                    .child(div().text_size(px(11.)).text_color(t.text3).child("Enter to insert, Esc to close")),
            )
            .child(list)
            // The message field keeps the keyboard.
            .child(say("said", popup.choices.get(popup.at).map(spoken).unwrap_or_default()));
        Some(
            deferred(
                div()
                    .absolute()
                    .left(px(GUTTER))
                    .right(px(GUTTER))
                    .bottom(gpui::relative(1.))
                    .pb(px(6.))
                    .child(enter(card, "popup-in", look.a.motion.popover, 0., 140, look)),
            )
            .into_any_element(),
        )
    }

    fn popup_row(&self, i: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::theme::ActiveLook;
        let t = cx.look().t.clone();
        let popup = self.popup.as_ref()?;
        let on = popup.at == i;
        let line = |text: String| div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().text_size(px(13.)).child(words(text));
        let quiet = |text: String| line(text).flex_1().text_size(px(12.)).text_color(t.text2);
        let base = div()
            .id(("choice", i))
            .flex()
            .items_center()
            .h(px(ROW))
            .w_full()
            .px(px(8.))
            .gap(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .role(Role::ListBoxOption)
            .aria_label(spoken(popup.choices.get(i)?))
            .aria_selected(on)
            .when(on, |el| el.bg(t.selected))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if let Some(p) = &mut this.popup
                    && p.at != i
                {
                    p.at = i;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.accept(Some(i), window, cx);
            }));
        Some(match popup.choices.get(i)? {
            Choice::Person { jid, name, .. } if jid == EVERYONE => base
                .child(div().size(px(28.)).flex_none().rounded_full().bg(t.accent.opacity(0.16)).flex().items_center().justify_center().child(icon("users-three", 16., t.accent_ink)))
                .child(line(name.clone()))
                .child(quiet("Everyone in this group".into()))
                .into_any_element(),
            Choice::Person { jid, name, avatar: path } => {
                let number = phone_label(jid);
                base.child(avatar(jid, name, path.as_deref(), 28.))
                    .child(line(private(name, cx)))
                    .when(number != *name && !jid.ends_with("@lid"), |el| el.child(quiet(private(&number, cx))))
                    .into_any_element()
            }
            Choice::Emoji(e) => base
                .child(row().w(px(28.)).flex_none().justify_center().child(crate::ui::kit::emoji(picker::toned(e, cx.settings().skin_tone), 22.)))
                .child(line(format!(":{}:", e.shortcode().map_or_else(|| e.name().replace(' ', "_"), str::to_owned))))
                .child(quiet(e.name().to_owned()))
                .into_any_element(),
            Choice::Snippet { shortcut, filled } => base
                .child(line(format!("/{}", shortcut.trim_start_matches('/'))).flex_none().text_color(t.accent_ink))
                // As much as a line can have; somebody may have copied a book.
                .child(quiet(filled.text.chars().take(200).collect::<String>().replace('\n', " ")))
                .into_any_element(),
        })
    }
}
