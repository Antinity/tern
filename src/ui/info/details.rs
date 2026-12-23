//! One message: when it was sent, who has it, and what it said before.

use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px,
};

use super::{Info, gap, line};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::{Store, name_mentions};
use crate::theme::ActiveLook;
use crate::ui::kit::*;
use crate::ui::{fmt, nav};

pub(super) struct Facts {
    message: Message,
    read: Vec<(String, i64)>,
    delivered: Vec<(String, i64)>,
    /// What it said earlier, and when that was replaced; oldest first.
    edits: Vec<(i64, String)>,
}

/// Who read a message and who received it, each person once. Whoever read it has received it, also when
/// only the second was ever told.
fn split(receipts: &[(String, Delivery, i64)]) -> (Vec<(String, i64)>, Vec<(String, i64)>) {
    let mut read: Vec<(String, i64)> = vec![];
    for (who, _, ts) in receipts.iter().filter(|r| r.1 >= Delivery::Read) {
        // Played comes after read; the first moment is when they saw it.
        match read.iter_mut().find(|r| r.0 == *who) {
            Some(r) => r.1 = r.1.min(*ts),
            None => read.push((who.clone(), *ts)),
        }
    }
    let mut delivered: Vec<(String, i64)> = receipts.iter().filter(|r| r.1 == Delivery::Delivered).map(|r| (r.0.clone(), r.2)).collect();
    let silent: Vec<_> = read.iter().filter(|r| !delivered.iter().any(|d| d.0 == r.0)).cloned().collect();
    delivered.extend(silent);
    delivered.sort_by_key(|d| std::cmp::Reverse(d.1));
    (read, delivered)
}

impl Facts {
    pub(super) fn read(store: &Store, chat: &str, id: &str) -> Option<Self> {
        let message = store.message(chat, id).ok().flatten()?;
        let (read, delivered) = split(&store.receipts(chat, id).unwrap_or_default());
        let edits = store.edits(chat, id).unwrap_or_default();
        Some(Self { message, read, delivered, edits })
    }
}

impl Info {
    pub(super) fn details(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(facts) = &self.message else {
            return div().flex_1().child(empty("chat-circle", "This message is gone", "It was deleted from this computer.", cx)).into_any_element();
        };
        let t = cx.look().t.clone();
        let m = &facts.message;
        let (now, h24) = (now(), cx.settings().clock_24h);
        let group = ChatKind::of(&m.chat) == ChatKind::Group;
        let sender = if m.from_me { "You".to_owned() } else { private(&m.sender_name, cx) };
        // Copied as it was written, but with names in place of numbers.
        let named = name_mentions(&m.text, &m.detail.mentions);
        let text = if m.deleted && m.text.is_empty() { "This message was deleted".to_owned() } else { named.clone() };
        let fill = if m.from_me { t.own } else { t.field };
        let ink = if m.from_me { t.own_text } else { t.text };
        let quoted = col()
            .mx(px(GUTTER))
            .mt(px(16.))
            .p(px(12.))
            .gap(px(6.))
            .rounded(px(12.))
            .bg(fill)
            .text_color(ink)
            .child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).child(words(sender)))
            .when(m.kind.is_visual(), |el| el.child(div().size(px(120.)).child(self.tile(m, cx))))
            .when(!m.kind.is_visual() && m.kind != Kind::Text, |el| {
                el.child(row().gap(px(6.)).when_some(m.kind.icon(), |el, i| el.child(icon(i, 15., ink))).child(div().text_size(px(13.)).child(m.kind.label())))
            })
            .when(!text.is_empty(), |el| {
                el.child(div().id("quoted").max_h(px(220.)).overflow_y_scroll().text_size(px(14.)).line_height(px(20.)).child(shown(&text, cx)))
            });

        let fact = |label: &'static str, value: String, cx: &App| {
            row()
                .items_start()
                .px(px(GUTTER))
                .py(px(5.))
                .gap(px(12.))
                .text_size(px(13.))
                .line_height(px(18.))
                .child(div().w(px(84.)).flex_none().text_color(cx.look().t.text2).child(label))
                .child(grow().child(words(value)))
        };
        let mut facts_col = col().pt(px(12.)).child(fact(if m.from_me { "Sent" } else if m.is_post() { "Posted" } else { "Received" }, fmt::moment(m.ts, now, h24), cx));
        if let Some(post) = &m.detail.post {
            let liked: u64 = post.reactions.iter().map(|r| r.1).sum();
            for (label, n) in [("Views", post.views), ("Reactions", Some(liked).filter(|n| *n > 0)), ("Forwarded", post.forwards)] {
                if let Some(n) = n {
                    facts_col = facts_col.child(fact(label, fmt::thousands(n as usize), cx));
                }
            }
        }
        if m.from_me && !group {
            let when = |list: &[(String, i64)]| list.first().map(|r| fmt::moment(r.1, now, h24));
            let read = when(&facts.read).or_else(|| (m.status >= Delivery::Read).then(|| "Yes".into()));
            let delivered = when(&facts.delivered).or_else(|| (m.status >= Delivery::Delivered).then(|| "Yes".into()));
            facts_col = facts_col
                .child(fact("Delivered", delivered.unwrap_or_else(|| "Not yet".into()), cx))
                .child(fact("Read", read.unwrap_or_else(|| "Not yet".into()), cx));
        }
        facts_col = facts_col.child(fact("Kind", if m.detail.forwarded { format!("{}, forwarded", m.kind.label()) } else { m.kind.label().into() }, cx));
        if let Some(media) = &m.detail.media {
            if media.size > 0 {
                facts_col = facts_col.child(fact("Size", human_size(media.size), cx));
            }
            if media.width > 0 && media.height > 0 {
                facts_col = facts_col.child(fact("Dimensions", format!("{} × {}", media.width, media.height), cx));
            }
            if media.seconds > 0 {
                facts_col = facts_col.child(fact("Length", clock(media.seconds), cx));
            }
            if !media.file_name.is_empty() {
                facts_col = facts_col.child(fact("File", private(&media.file_name, cx), cx));
            }
        }
        if m.detail.ephemeral > 0 {
            facts_col = facts_col.child(fact("Disappears", format!("After {}", fmt::span(m.detail.ephemeral as i64)), cx));
        }
        if let Some(error) = &m.detail.error {
            facts_col = facts_col.child(fact("Problem", error.clone(), cx).text_color(t.danger));
        }

        let people = |title: String, list: &[(String, i64)], glyph: &'static str, cx: &mut Context<Self>| {
            let faces: Vec<_> = {
                let hub = cx.hub();
                let h = hub.read(cx);
                let members = h.groups.get(&m.chat).map(|g| g.members.clone()).unwrap_or_default();
                list.iter()
                    .map(|(name, ts)| {
                        let jid = members.iter().find(|x| x.name == *name).map(|x| x.jid.clone()).unwrap_or_else(|| name.clone());
                        let picture = h.store.contact(&jid).ok().flatten().and_then(|c| c.avatar);
                        (jid, name.clone(), picture, *ts)
                    })
                    .collect()
            };
            col()
                .child(gap(cx))
                .child(row().px(px(GUTTER)).pb(px(4.)).gap(px(7.)).child(icon(glyph, 15., if glyph == "checks" { t.read } else { t.text3 })).child(heading(title, cx)))
                .when(faces.is_empty(), |el| el.child(div().px(px(GUTTER)).py(px(4.)).child(hint("Nobody yet", cx))))
                .children(faces.into_iter().map(|(jid, name, picture, ts)| {
                    row()
                        .h(px(44.))
                        .px(px(GUTTER))
                        .gap(px(12.))
                        .child(avatar(&jid, &name, picture.as_deref(), 32.))
                        .child(
                            grow()
                                .child(div().text_size(px(13.)).line_height(px(17.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(&name, cx)))
                                .child(hint(fmt::moment(ts, now, h24), cx)),
                        )
                }))
        };
        let receipts = (m.from_me && group).then(|| {
            let read = people(format!("Read by {}", facts.read.len()), &facts.read, "checks", cx);
            let got = people(format!("Delivered to {}", facts.delivered.len()), &facts.delivered, "check", cx);
            col().child(read).child(got)
        });
        let earlier = (!facts.edits.is_empty()).then(|| {
            col()
                .child(gap(cx))
                .child(div().px(px(GUTTER)).pb(px(6.)).child(heading("Earlier versions", cx)))
                .children(facts.edits.iter().rev().map(|(ts, text)| {
                    col()
                        .mx(px(GUTTER))
                        .mb(px(6.))
                        .p(px(10.))
                        .gap(px(3.))
                        .rounded(px(10.))
                        .bg(t.field)
                        .child(div().text_size(px(13.)).line_height(px(19.)).child(shown(&name_mentions(text, &m.detail.mentions), cx)))
                        .child(hint(format!("Until {}", fmt::moment(*ts, now, h24)), cx))
                }))
        });
        let (id, chat, mid, body) = (m.id.clone(), m.chat.clone(), m.id.clone(), named);
        col()
            .id("details")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                col()
                    .flex_none()
                    .pb(px(20.))
                    .child(quoted)
                    .child(facts_col)
                    .children(receipts)
                    .children(earlier)
                    .child(gap(cx))
                    .child(line("show", "chat-circle", if m.is_post() { "Show in the channel" } else { "Show in chat" }, "", false, cx).on_click(move |_, window, cx| nav::open_message(chat.clone(), mid.clone(), window, cx)))
                    .when(!body.is_empty(), |el| el.child(line("copy-text", "copy", "Copy text", "", false, cx).on_click(move |_, window, cx| nav::copy(body.clone(), "Text", window, cx))))
                    .child(line("copy-id", "identification-card", "Copy message ID", "", false, cx).on_click(move |_, window, cx| nav::copy(id.clone(), "Message ID", window, cx))),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everybody_is_listed_once_and_who_read_it_has_it() {
        let r = |who: &str, d, ts| (who.to_owned(), d, ts);
        let (read, delivered) = split(&[
            r("Ada", Delivery::Played, 30),
            r("Ada", Delivery::Read, 20),
            r("Cy", Delivery::Read, 15),
            r("Ada", Delivery::Delivered, 10),
            r("Bo", Delivery::Delivered, 12),
        ]);
        assert_eq!(read, [("Ada".to_owned(), 20), ("Cy".to_owned(), 15)]);
        assert_eq!(delivered, [("Cy".to_owned(), 15), ("Bo".to_owned(), 12), ("Ada".to_owned(), 10)]);
    }
}
