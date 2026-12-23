//! Searching from the list: chats by name at once, contacts, and messages from the archive.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder, px,
};

use super::Sidebar;
use super::row::{chat_menu, first_name, frame, line, lines, when, words};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::{SearchFilter, name_mentions};
use crate::theme::ActiveLook;
use crate::ui::fmt;
use crate::ui::kit::{self, *};
use crate::ui::nav;
use crate::wa::Command;

const MESSAGES: usize = 60;
const CHATS: usize = 30;
/// A keystroke that is quickly followed by another is not worth a search.
const PAUSE: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Photos,
    Videos,
    Links,
    Documents,
    Voice,
    FromMe,
}

impl Scope {
    const ALL: [(Scope, &'static str, &'static str); 6] = [
        (Scope::Photos, "Photos", "image"),
        (Scope::Videos, "Videos", "video-camera"),
        (Scope::Links, "Links", "link"),
        (Scope::Documents, "Documents", "file"),
        (Scope::Voice, "Voice", "microphone"),
        (Scope::FromMe, "From me", "user"),
    ];
    fn filter(self) -> SearchFilter {
        let kind = |k| SearchFilter { kind: Some(k), ..Default::default() };
        match self {
            Scope::Photos => kind(Kind::Image),
            Scope::Videos => kind(Kind::Video),
            Scope::Links => SearchFilter { links: true, ..Default::default() },
            Scope::Documents => kind(Kind::Document),
            Scope::Voice => kind(Kind::Voice),
            Scope::FromMe => SearchFilter { from_me: Some(true), ..Default::default() },
        }
    }
}

/// One line of the results, in the order they are shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Chat(usize),
    Contact(usize),
    Number(String),
    Message(usize),
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    pub scope: Option<Scope>,
    pub chats: Vec<Arc<Chat>>,
    people: Vec<Contact>,
    everyone: Option<Arc<Vec<Contact>>>,
    messages: Vec<Message>,
    pub hits: Vec<Hit>,
    busy: bool,
    failed: bool,
    /// The number being looked up, and whether the answer was that nobody has it.
    asking: Option<String>,
    unknown: Option<String>,
    scroll: ScrollHandle,
    task: Option<Task<()>>,
}

impl Search {
    pub fn is_on(&self) -> bool {
        !self.query.is_empty() || self.scope.is_some()
    }
    /// Brings a result into view. Headings count as children of the scroller too.
    pub fn show(&self, at: usize) {
        if let Some(hit) = self.hits.get(at) {
            let kind = std::mem::discriminant(hit);
            let mut headings = 0;
            let mut last = None;
            for h in &self.hits[..=at] {
                let d = std::mem::discriminant(h);
                if last != Some(d) {
                    headings += 1;
                    last = Some(d);
                }
            }
            debug_assert_eq!(last, Some(kind));
            self.scroll.scroll_to_item(at + headings);
        }
    }
}

/// The digits of something that can only be a phone number.
pub fn number_in(query: &str) -> Option<String> {
    let query = query.trim();
    let plausible = query.chars().all(|c| c.is_ascii_digit() || " +-().".contains(c));
    let digits: String = query.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.strip_prefix("00").map(str::to_owned).unwrap_or(digits);
    (plausible && (7..=15).contains(&digits.len())).then_some(digits)
}

/// The part of a long message around its first match, so the match is what is seen.
pub fn excerpt(text: &str, query: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // The archive finds words in any order, so the whole query need not occur.
    let first = find_all(&flat, query)
        .into_iter()
        .next()
        .or_else(|| query.split_whitespace().find_map(|w| find_all(&flat, w).into_iter().next()));
    let Some(found) = first else { return flat };
    let before = flat[..found.start].chars().count();
    if before <= 22 || flat.chars().count() <= 34 {
        return flat;
    }
    let start = flat.char_indices().nth(before - 18).map_or(0, |(i, _)| i);
    // Begin at a word, unless the next one is already past the match.
    let start = flat[start..found.start].find(' ').map_or(start, |i| start + i + 1);
    format!("…{}", &flat[start..])
}

/// Whether every word of the query starts a word of the name, or the name contains the query.
pub fn name_matches(name: &str, query: &str) -> bool {
    let (name, query) = (name.to_lowercase(), query.trim().to_lowercase());
    !query.is_empty()
        && (name.contains(&query)
            || query.split_whitespace().all(|q| name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q))))
}

impl Sidebar {
    pub(super) fn on_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_owned();
        if query == self.search.query {
            return;
        }
        let was_on = self.search.is_on();
        self.search.query = query;
        self.at = None;
        if !was_on {
            self.search.everyone = None;
        }
        self.search_again(window, cx);
    }

    pub(super) fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |s, cx| s.set_value("", window, cx));
        self.search = Search::default();
        self.at = None;
        cx.notify();
    }

    fn set_scope(&mut self, scope: Option<Scope>, window: &mut Window, cx: &mut Context<Self>) {
        self.search.scope = scope;
        self.at = None;
        self.search_again(window, cx);
    }

    fn search_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.unknown = None;
        self.find_chats(cx);
        self.search.scroll.scroll_to_item(0);
        if !self.search.is_on() {
            self.search = Search::default();
            cx.notify();
            return;
        }
        self.search.busy = true;
        self.search.failed = false;
        let store = cx.hub().read(cx).store.clone();
        let (query, scope) = (self.search.query.clone(), self.search.scope);
        let load = self.search.everyone.is_none();
        self.search.task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let work = cx.background_executor().spawn(async move {
                let filter = scope.map(Scope::filter).unwrap_or_default();
                let found = store.search(&query, &filter, MESSAGES);
                let people = load.then(|| store.contacts().unwrap_or_default());
                (found, people)
            });
            let (found, people) = work.await;
            this.update(cx, |this, cx| {
                let s = &mut this.search;
                s.busy = false;
                match found {
                    Ok(list) => s.messages = list,
                    Err(error) => {
                        log::error!("searching: {error:#}");
                        s.messages.clear();
                        s.failed = true;
                    }
                }
                if let Some(people) = people {
                    s.everyone = Some(Arc::new(people));
                }
                this.find_chats(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Everything that needs no waiting: chats and people by name.
    pub(super) fn find_chats(&mut self, cx: &mut Context<Self>) {
        let hub = cx.hub();
        let hub = hub.read(cx);
        let s = &mut self.search;
        let q = s.query.as_str();
        let digits = number_in(q);
        let names = s.scope.is_none() && !q.is_empty();
        s.chats = if names {
            let mut list: Vec<_> = hub
                .chats
                .iter()
                .filter(|c| !c.locked)
                .filter(|c| {
                    name_matches(&c.name, q) || digits.as_ref().is_some_and(|d| c.kind == ChatKind::Direct && user_of(&c.jid).contains(d.as_str()))
                })
                .take(CHATS)
                .cloned()
                .collect();
            let start = q.to_lowercase();
            list.sort_by_key(|c| !c.name.to_lowercase().starts_with(&start));
            list
        } else {
            vec![]
        };
        s.people = match &s.everyone {
            Some(all) if names => all
                .iter()
                .filter(|p| !p.name.is_empty() && name_matches(&p.name, q))
                .filter(|p| p.jid.ends_with("@s.whatsapp.net") && !hub.is_me(&p.jid) && hub.chat(&p.jid).is_none())
                .take(20)
                .cloned()
                .collect(),
            _ => vec![],
        };
        let number = digits.filter(|d| names && !s.chats.iter().any(|c| user_of(&c.jid) == d));
        s.hits = (0..s.chats.len())
            .map(Hit::Chat)
            .chain((0..s.people.len()).map(Hit::Contact))
            .chain(number.map(Hit::Number))
            .chain((0..s.messages.len()).map(Hit::Message))
            .collect();
        self.at = self.at.filter(|i| *i < s.hits.len());
    }

    pub(super) fn open_hit(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let s = &mut self.search;
        match s.hits.get(i) {
            Some(Hit::Chat(n)) => {
                if let Some(c) = s.chats.get(*n) {
                    nav::open_chat(c.jid.clone(), window, cx)
                }
            }
            Some(Hit::Contact(n)) => {
                if let Some(p) = s.people.get(*n) {
                    nav::open_chat(p.jid.clone(), window, cx)
                }
            }
            Some(Hit::Message(n)) => {
                if let Some(m) = s.messages.get(*n) {
                    nav::open_message(m.chat.clone(), m.id.clone(), window, cx)
                }
            }
            Some(Hit::Number(d)) if s.asking.is_none() => {
                let d = d.clone();
                s.unknown = None;
                s.asking = Some(d.clone());
                cx.hub().read(cx).send(Command::FindNumber(d));
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn on_number(&mut self, query: &str, jid: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        // Other places look numbers up as well; only the answer to our own question counts.
        if self.search.asking.as_deref() != Some(query) {
            return;
        }
        self.search.asking = None;
        match jid {
            Some(jid) => nav::open_chat(jid, window, cx),
            None => self.search.unknown = Some(query.to_owned()),
        }
    }

    // ---- drawing --------------------------------------------------------------------------------

    pub(super) fn search_field(&self, cx: &mut Context<Self>) -> impl IntoElement {
        field(&self.input, Some("magnifying-glass"), cx).pr(px(5.)).when(self.search.is_on(), |el| {
            el.child(
                icon_button("clear-search", "x-bold", "Clear search")
                    .size(24., 11.)
                    .round()
                    .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
            )
        })
    }

    pub(super) fn scopes(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        row().id("scopes").flex_none().w_full().h(px(BEAT)).gap(px(6.)).px(px(GUTTER)).overflow_x_scroll().children(Scope::ALL.map(
            |(scope, label, glyph)| {
                let on = self.search.scope == Some(scope);
                let ink = if on { t.accent_ink } else { t.text2 };
                // The icon stands before the label, so both are added here.
                chip(label, "", on, cx)
                    .aria_label(label)
                    .child(icon(glyph, 14., ink))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let to = (this.search.scope != Some(scope)).then_some(scope);
                        this.set_scope(to, window, cx)
                    }))
            },
        ))
    }

    /// The frame every result shares: a picture, a title with something at its right, a second line.
    #[allow(clippy::too_many_arguments)]
    fn result(
        &self,
        i: usize,
        face: AnyElement,
        name: AnyElement,
        right: Option<String>,
        below: Option<AnyElement>,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let look = cx.look().clone();
        let t = look.t.clone();
        let (first, second, between) = lines(&look);
        let inner = row().size_full().min_w_0().gap(px(12.)).child(face).child(
            col()
                .flex_1()
                .min_w_0()
                .gap(px(between))
                .child(
                    row()
                        .h(px(first))
                        .gap(px(8.))
                        .child(line(name).flex_1().text_size(px(14.)).line_height(px(first)).font_weight(FontWeight::MEDIUM))
                        .when_some(right, |el, r| el.child(when(r, t.text3))),
                )
                .when_some(below, |el, b| {
                    el.child(row().h(px(second)).gap(px(4.)).text_size(px(13.)).line_height(px(second)).text_color(t.text2).child(b))
                }),
        );
        frame(&look, selected, self.at == Some(i), "chat", inner)
            .id(("hit", i))
            .cursor_pointer()
            .role(Role::ListItem)
            .aria_selected(self.at == Some(i))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.at = Some(i);
                this.open_hit(i, window, cx)
            }))
    }

    fn hit(&self, i: usize, hit: &Hit, cx: &mut Context<Self>) -> Option<AnyElement> {
        let look = cx.look().clone();
        let t = look.t.clone();
        let s = &self.search;
        let size = f32::from(look.row_avatar());
        let hidden = cx.settings().discreet;
        let mark = |text: &str, cx: &App| {
            if hidden { SharedString::from(private(text, cx)).into_any_element() } else { marked(text, &s.query, cx).into_any_element() }
        };
        match hit {
            Hit::Chat(n) => {
                let c = s.chats.get(*n)?;
                let face = avatar(&c.jid, &c.name, c.avatar.as_deref(), size).into_any_element();
                let about = match &c.preview {
                    _ if c.archived => "Archived".to_owned(),
                    Some(p) if !p.deleted => private(&words(p.kind, &p.text), cx),
                    _ => phone_or_group(c),
                };
                let selected = self.current.as_deref() == Some(c.jid.as_str());
                let time = fmt::row(c.last_ts, now(), cx.settings().clock_24h);
                let menu = c.clone();
                let name = mark(&c.name, cx);
                Some(
                    self.result(i, face, name, Some(time), Some(line(kit::words(about)).into_any_element()), selected, cx)
                        .aria_label(private(&c.name, cx))
                        .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            nav::menu(chat_menu(&menu, cx), e.position, window, cx)
                        })
                        .into_any_element(),
                )
            }
            Hit::Contact(n) => {
                let p = s.people.get(*n)?;
                let face = avatar(&p.jid, &p.name, p.avatar.as_deref(), size).into_any_element();
                let about = if p.about.is_empty() { phone_label(&p.jid) } else { p.about.clone() };
                let below = line(shown(&about, cx)).into_any_element();
                let name = mark(&p.name, cx);
                Some(self.result(i, face, name, None, Some(below), false, cx).aria_label(private(&p.name, cx)).into_any_element())
            }
            Hit::Number(d) => {
                let label = phone_label(&format!("{d}@s.whatsapp.net"));
                let asking = s.asking.as_ref() == Some(d);
                let face = div()
                    .size(px(size))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(look.avatar_radius(px(size)))
                    .bg(t.accent.opacity(0.16))
                    .child(if asking { spinner(size * 0.42, t.accent_ink, cx) } else { icon("phone", size * 0.42, t.accent_ink).into_any_element() })
                    .into_any_element();
                let below = if s.unknown.as_ref() == Some(d) {
                    line("This number is not on WhatsApp").text_color(t.danger)
                } else if asking {
                    line("Looking it up…")
                } else {
                    line("Not in your chats yet")
                };
                let title = format!("Message {label}");
                Some(
                    self.result(i, face, SharedString::from(title.clone()).into_any_element(), None, Some(below.into_any_element()), false, cx)
                        .aria_label(title)
                        .into_any_element(),
                )
            }
            Hit::Message(n) => {
                let m = s.messages.get(*n)?;
                let (name, face) = {
                    let hub = cx.hub();
                    let hub = hub.read(cx);
                    (hub.name(&m.chat), hub.chat(&m.chat).and_then(|c| c.avatar.clone()))
                };
                let face = avatar(&m.chat, &name, face.as_deref(), size).into_any_element();
                let who = match m.from_me {
                    true => Some("You:".to_owned()),
                    false if m.chat.ends_with("@g.us") => Some(format!("{}:", private(first_name(&m.sender_name), cx))),
                    false => None,
                };
                let text = name_mentions(&m.text, &m.detail.mentions);
                let text = match m.detail.media.as_ref().filter(|_| text.trim().is_empty()) {
                    Some(f) if !f.file_name.is_empty() => f.file_name.clone(),
                    _ if text.trim().is_empty() => m.kind.label().to_owned(),
                    _ => excerpt(&text, &s.query),
                };
                let below = row()
                    .min_w_0()
                    .gap(px(4.))
                    .when_some(who, |el, who| el.child(div().flex_none().child(kit::words(who))))
                    .when_some(m.kind.icon(), |el, g| el.child(icon(g, 14., t.text3)))
                    .child(line(mark(&text, cx)))
                    .into_any_element();
                let time = fmt::row(m.ts, now(), cx.settings().clock_24h);
                let title = private(&name, cx);
                Some(
                    self.result(i, face, kit::words(title.clone()).into_any_element(), Some(time), Some(below), false, cx)
                        .aria_label(format!("Message in {title}"))
                        .into_any_element(),
                )
            }
        }
    }

    pub(super) fn results(&self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let s = &self.search;
        if s.hits.is_empty() {
            let t = cx.look().t.clone();
            return match (s.busy, s.failed) {
                (true, _) => col().size_full().items_center().pt(px(72.)).child(spinner(20., t.text3, cx)).into_any_element(),
                (_, true) => empty("warning-circle", "The search did not work", "Change the words to try again.", cx).into_any_element(),
                _ if s.query.is_empty() => empty("magnifying-glass", "Nothing here yet", "Nothing of this kind was sent or received.", cx).into_any_element(),
                _ => empty(
                    "magnifying-glass",
                    "No results",
                    format!("Nothing matches “{}”. Try fewer words or another filter.", s.query.chars().take(40).collect::<String>()),
                    cx,
                )
                .into_any_element(),
            };
        }
        let mut out: Vec<AnyElement> = vec![];
        let mut last = None;
        for (i, hit) in s.hits.iter().enumerate() {
            let label = match hit {
                Hit::Chat(_) => "Chats",
                Hit::Contact(_) => "Contacts",
                Hit::Number(_) => "New number",
                Hit::Message(_) => "Messages",
            };
            if last != Some(label) {
                last = Some(label);
                out.push(heading(label, cx).flex_none().px(px(GUTTER)).pt(px(if i == 0 { 4. } else { 12. })).pb(px(4.)).into_any_element());
            }
            out.push(self.hit(i, hit, cx).unwrap_or_else(|| div().into_any_element()));
        }
        col()
            .id("results")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&s.scroll)
            .role(Role::List)
            .aria_label("Search results")
            .pb(px(8.))
            .children(out)
            .into_any_element()
    }
}

fn phone_or_group(c: &Chat) -> String {
    if c.is_group() { "Group".into() } else { phone_label(&c.jid) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_recognised_however_they_are_written() {
        assert_eq!(number_in("+31 6 1234-5678").as_deref(), Some("31612345678"));
        assert_eq!(number_in("0031612345678").as_deref(), Some("31612345678"));
        assert_eq!(number_in("2024"), None);
        assert_eq!(number_in("call 31612345678"), None);
        assert_eq!(number_in(""), None);
    }

    #[test]
    fn excerpts_start_near_the_match() {
        assert_eq!(excerpt("the rope", "rope"), "the rope");
        let long = "I looked everywhere in the shed and then finally I found the second rope under the first";
        let cut = excerpt(long, "second rope");
        assert!(cut.starts_with('…') && cut.contains("second rope") && cut.find("second").unwrap() < 28, "{cut}");
        assert!(excerpt("äöü äöü äöü äöü äöü äöü äöü", "ü").contains('ü'));
        assert_eq!(excerpt("nothing\nhere", "zzz"), "nothing here");
    }

    #[test]
    fn names_match_by_word_starts() {
        assert!(name_matches("Tomasz Zieliński", "zie"));
        assert!(name_matches("Hendrik Bakker (landlord)", "hen land"));
        assert!(!name_matches("Lena Vos", "vol"));
        assert!(!name_matches("Lena", " "));
    }
}
