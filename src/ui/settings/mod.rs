//! Settings: a list of sections at the left, the section at the right.
//!
//! Each section is a file that returns its groups in order; the search index names a setting's
//! section and group, so a result can scroll to it.

mod emoji;
mod general;
pub mod looks;
pub mod motion;
mod passcode;
mod privacy;
mod search;
mod storage;
mod studio;

use gpui::{
    AnyElement, App, AppContext, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Subscription, Window, WindowControlArea, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, Settings, change};
use crate::theme::{ActiveLook, NavStyle};
use crate::ui::kit::*;
use crate::ui::shell::{bottom_bar, captions_width, lights_width};
use crate::wa::Command;

pub use studio::{accents, documents, file_name, mini_bubble, pick_picture, swatch, wallpaper_tile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Account,
    Appearance,
    Chats,
    Notifications,
    Privacy,
    Storage,
    Shortcuts,
    About,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Section::Account,
        Section::Appearance,
        Section::Chats,
        Section::Notifications,
        Section::Privacy,
        Section::Storage,
        Section::Shortcuts,
        Section::About,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Section::Account => "Account",
            Section::Appearance => "Appearance",
            Section::Chats => "Chats",
            Section::Notifications => "Notifications",
            Section::Privacy => "Privacy",
            Section::Storage => "Storage",
            Section::Shortcuts => "Shortcuts",
            Section::About => "About",
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Section::Account => "user",
            Section::Appearance => "palette",
            Section::Chats => "chat-circle",
            Section::Notifications => "bell",
            Section::Privacy => "lock-key",
            Section::Storage => "hard-drives",
            Section::Shortcuts => "keyboard",
            Section::About => "info",
        }
    }
}

/// Below this the list of sections keeps only its icons.
const NARROW: f32 = 900.;
const PAGE: f32 = 760.;

/// The one-line fields of all sections. They live as long as the pane, so nothing typed is lost by
/// looking at another section.
struct Fields {
    search: Entity<InputState>,
    name: Entity<InputState>,
    about: Entity<InputState>,
    profile: Entity<InputState>,
    accent: Entity<InputState>,
    look: Entity<InputState>,
    keyword: Entity<InputState>,
    shortcut: Entity<InputState>,
    snippet: Entity<InputState>,
}

pub struct SettingsPane {
    section: Section,
    focus: FocusHandle,
    list_focus: FocusHandle,
    scroll: ScrollHandle,
    fields: Fields,
    me: Option<Contact>,
    snippets: Vec<Snippet>,
    starts_with_windows: bool,
    storage: storage::Usage,
    /// How many times "Replay motion" ran, and the step it is at while it runs.
    replay: (usize, Option<u8>),
    /// The licence unfolded on the About page.
    licence: Option<usize>,
    _subs: Vec<Subscription>,
}

impl Focusable for SettingsPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsPane {
    pub fn new(section: Section, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut input = |placeholder: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let fields = Fields {
            search: input("Search settings"),
            name: input("Your name"),
            about: input("A few words about you"),
            profile: input("work"),
            accent: input("#1DAA61"),
            look: input("Name this look"),
            keyword: input("Add a word"),
            shortcut: input("hello"),
            snippet: input("The text it stands for"),
        };
        let hub = cx.hub();
        let enter = |field: &Entity<InputState>, run: fn(&mut Self, &mut Window, &mut Context<Self>), window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(field, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => run(this, window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
        };
        let subs = vec![
            enter(&fields.search, Self::open_first_result, window, cx),
            enter(&fields.name, Self::save_name, window, cx),
            enter(&fields.about, Self::save_about, window, cx),
            enter(&fields.profile, Self::open_profile, window, cx),
            enter(&fields.accent, Self::apply_hex, window, cx),
            enter(&fields.look, Self::save_look, window, cx),
            enter(&fields.keyword, Self::add_keyword, window, cx),
            enter(&fields.shortcut, Self::add_snippet, window, cx),
            enter(&fields.snippet, Self::add_snippet, window, cx),
            cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, window, cx| match event {
                HubEvent::Connection => {
                    this.load_me(window, cx);
                    cx.notify()
                }
                HubEvent::Chats | HubEvent::Privacy => {
                    this.load_me(window, cx);
                    cx.notify()
                }
                _ => {}
            }),
        ];
        let mut this = Self {
            section,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            fields,
            me: None,
            snippets: vec![],
            starts_with_windows: false,
            storage: storage::Usage::default(),
            replay: (0, None),
            licence: None,
            _subs: subs,
        };
        this.show(section, window, cx);
        this
    }

    pub fn show(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.fields.search.update(cx, |s, cx| s.set_value("", window, cx));
        match section {
            Section::Account => {
                self.load_me(window, cx);
                self.starts_with_windows = crate::platform::starts_with_windows();
            }
            Section::Chats => self.load_snippets(cx),
            Section::Privacy => cx.hub().read(cx).send(Command::LoadPrivacy),
            Section::Storage => self.measure(cx),
            _ => {}
        }
        cx.notify();
    }

    /// Reads who this is, and fills the fields unless something is being typed into them.
    fn load_me(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (contact, name) = {
            let hub = cx.hub();
            let h = hub.read(cx);
            if h.me.jid.is_empty() {
                return;
            }
            (h.store.contact(&h.me.jid).ok().flatten(), h.me.name.clone())
        };
        let about = contact.as_ref().map(|c| c.about.clone()).unwrap_or_default();
        let old = self.me.as_ref().map(|c| (c.name.clone(), c.about.clone())).unwrap_or_default();
        let jid = cx.hub().read(cx).me.jid.clone();
        for (field, was, new) in [(&self.fields.name, &old.0, &name), (&self.fields.about, &old.1, &about)] {
            let untouched = field.read(cx).value().as_ref() == was.as_str();
            if untouched && was != new {
                field.update(cx, |s, cx| s.set_value(new.clone(), window, cx));
            }
        }
        self.me = Some(Contact { jid, name, about, avatar: contact.and_then(|c| c.avatar) });
    }

    fn text(field: &Entity<InputState>, cx: &App) -> String {
        field.read(cx).value().trim().to_owned()
    }

    // ---- finding ------------------------------------------------------------------------------

    fn open_result(&mut self, hit: &search::Entry, window: &mut Window, cx: &mut Context<Self>) {
        self.show(hit.section, window, cx);
        self.scroll.scroll_to_top_of_item(hit.group);
    }
    fn open_first_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(hit) = search::find(&Self::text(&self.fields.search, cx)).first() {
            self.open_result(hit, window, cx)
        }
    }

    fn results(&self, query: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let hits = search::find(query);
        if hits.is_empty() {
            return vec![
                empty("magnifying-glass", "No setting called that", "Try another word, like photo, sound or colour.", cx)
                    .h(px(320.))
                    .into_any_element(),
            ];
        }
        let t = cx.look().t.clone();
        let rows = hits.into_iter().enumerate().map(|(i, hit)| {
            row()
                .id(("hit", i))
                .h(px(44.))
                .px(px(14.))
                .gap(px(12.))
                .rounded(px(11.))
                .cursor_pointer()
                .tab_index(0)
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(t.accent))
                .hover(move |s| s.bg(t.hover))
                .role(Role::Button)
                .aria_label(format!("{}, {}", hit.label, hit.section.label()))
                .child(icon(hit.section.icon(), 18., t.text2))
                .child(grow().child(marked(hit.label, query, cx)))
                .child(div().text_size(px(12.)).text_color(t.text3).child(hit.section.label()))
                .on_click(cx.listener(move |this, _, window, cx| this.open_result(hit, window, cx)))
                .into_any_element()
        });
        let rows: Vec<_> = rows.collect();
        vec![section("Results", cx).rows(rows).into_any_element()]
    }

    // ---- frame --------------------------------------------------------------------------------

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let at = Section::ALL.iter().position(|s| *s == self.section).unwrap_or(0) as isize;
        let to = (at + by).clamp(0, Section::ALL.len() as isize - 1);
        self.show(Section::ALL[to as usize], window, cx);
    }

    fn list(&self, narrow: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let searching = !Self::text(&self.fields.search, cx).is_empty();
        let rows = Section::ALL.map(|s| {
            let on = s == self.section && !searching;
            let (hover, ring) = (t.hover, t.accent);
            row()
                .id(s.label())
                .h(px(36.))
                .gap(px(10.))
                .when(narrow, |el| el.w(px(40.)).justify_center())
                .when(!narrow, |el| el.px(px(10.)))
                .rounded(px(10.))
                .border_1()
                .border_color(gpui::transparent_black())
                .when(on, |el| el.bg(t.selected))
                .when(!on, |el| el.hover(move |st| st.bg(hover)))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |st| st.border_color(ring))
                .role(Role::Tab)
                .aria_selected(on)
                .aria_label(s.label())
                .child(icon(s.icon(), 18., if on { t.accent_ink } else { t.text2 }))
                .when(!narrow, |el| {
                    el.child(div().font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(s.label()))
                })
                .when(narrow, |el| el.tooltip(tip(s.label(), None)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.show(s, window, cx)
                }))
        });
        col()
            .flex_none()
            // As wide as the list of chats when it carries the bottom bar, so that the bar stays put.
            .w(px(if narrow { 64. } else if cx.look().a.nav == NavStyle::Bottom { cx.settings().sidebar_width.clamp(260., 460.) } else { 232. }))
            .h_full()
            .bg(t.sidebar)
            .child(
                bar()
                    .when(!narrow, |el| el.pl(px(GUTTER) + lights_width(false, cx)).child(title("Settings", cx)))
                    .when(narrow, |el| el.justify_center().child(icon("gear-six", 20., t.text2))),
            )
            .when(!narrow, |el| el.child(div().flex_none().px(px(12.)).pb(px(10.)).child(field(&self.fields.search, Some("magnifying-glass"), cx))))
            .child(
                col()
                    .id("sections")
                    .track_focus(&self.list_focus)
                    .role(Role::TabList)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(12.))
                    .pb(px(12.))
                    .gap(px(2.))
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| match e.keystroke.key.as_str() {
                        "up" => this.step(-1, window, cx),
                        "down" => this.step(1, window, cx),
                        _ => {}
                    }))
                    .children(rows),
            )
            .children(bottom_bar(cx))
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.section {
            Section::Account => self.account(cx),
            Section::Appearance => self.studio(window, cx),
            Section::Chats => self.chats(cx),
            Section::Notifications => self.notifications(cx),
            Section::Privacy => self.privacy(cx),
            Section::Storage => self.storage_page(cx),
            Section::Shortcuts => self.shortcuts(cx),
            Section::About => self.about(cx),
        }
    }
}

impl Render for SettingsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        // The bottom bar needs the width of a list, whatever the window has.
        let bottom = look.a.nav == NavStyle::Bottom;
        let narrow = window.viewport_size().width < px(NARROW) && !bottom;
        let query = Self::text(&self.fields.search, cx);
        let groups = if query.is_empty() { self.page(window, cx) } else { self.results(&query, cx) };
        let heading = if query.is_empty() { self.section.label() } else { "Search" };
        row()
            .items_start()
            .size_full()
            .track_focus(&self.focus)
            .child(self.list(narrow, cx))
            .child(div().flex_none().w(px(1.)).h_full().bg(t.line))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(t.panel)
                    .child(
                        row()
                            .h(px(BAR))
                            .flex_none()
                            .px(px(24.))
                            .window_control_area(WindowControlArea::Drag)
                            .child(row().w_full().max_w(px(PAGE)).mx_auto().child(grow().child(title(heading, cx))).when(narrow, |el| {
                                el.child(div().w(px(220.)).occlude().child(field(&self.fields.search, Some("magnifying-glass"), cx)))
                            }))
                            .child(div().flex_none().w(captions_width(cx))),
                    )
                    .child(
                        col()
                            .id("settings-page")
                            .track_scroll(&self.scroll)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(24.))
                            .pb(px(32.))
                            .children(groups.into_iter().map(|g| div().flex_none().w_full().max_w(px(PAGE)).mx_auto().pt(px(8.)).pb(px(14.)).child(g))),
                    ),
            )
    }
}

// ---- shared by the sections ----------------------------------------------------------------------

/// A switch for one yes-or-no preference.
fn toggle(id: &'static str, label: &'static str, about: &'static str, on: bool, set: fn(&mut Settings, bool), cx: &App) -> AnyElement {
    setting(label, about, switch(id, label, on, move |on, _, cx| change(cx, |s| set(s, on))), cx).into_any_element()
}

/// The same for preferences the backend acts on, which has to be told.
fn policy_toggle(id: &'static str, label: &'static str, about: &'static str, on: bool, set: fn(&mut Settings, bool), cx: &App) -> AnyElement {
    let flip = move |on: bool, _: &mut Window, cx: &mut App| {
        change(cx, |s| set(s, on));
        tell_backend(cx)
    };
    setting(label, about, switch(id, label, on, flip), cx).into_any_element()
}
fn tell_backend(cx: &App) {
    cx.hub().read(cx).sync_policy(cx)
}

/// A choice drawn as a picture. The caller adds the picture, a label and what happens on a click.
fn tile(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &App) -> Stateful<gpui::Div> {
    let t = &cx.look().t;
    let (hover, ring) = (t.hover, t.accent);
    col()
        .id(id)
        .flex_none()
        .items_center()
        .p(px(4.))
        .gap(px(4.))
        .rounded(px(11.))
        .border_2()
        .border_color(if on { t.accent } else { gpui::transparent_black() })
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_color(ring.opacity(0.7)))
        .when(!on, |el| el.hover(move |s| s.bg(hover)))
        .role(Role::RadioButton)
        .aria_selected(on)
        .aria_label(label.into())
}
fn tile_label(text: impl Into<SharedString>, on: bool, cx: &App) -> gpui::Div {
    let t = &cx.look().t;
    div()
        .text_size(px(11.5))
        .line_height(px(15.))
        .whitespace_nowrap()
        .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(if on { t.accent_ink } else { t.text2 })
        .child(text.into())
}

fn slider_with_value(slider: Slider, value: impl Into<SharedString>, cx: &App) -> gpui::Div {
    row()
        .flex_none()
        .w(px(248.))
        .gap(px(10.))
        .child(div().flex_1().min_w_0().child(slider))
        .child(div().flex_none().w(px(48.)).text_right().text_size(px(12.)).text_color(cx.look().t.text2).child(value.into()))
}

/// Up and down around a value, for numbers too few to need a slider.
fn stepper(id: &'static str, label: &'static str, value: String, step: impl Fn(i32, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let step = std::rc::Rc::new(step);
    let less = step.clone();
    row()
        .flex_none()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(10.))
        .bg(cx.look().t.field)
        .child(icon_button((id, 0usize), "minus-bold", format!("{label}: earlier")).size(26., 12.).on_click(move |_, w, cx| less(-1, w, cx)))
        .child(div().min_w(px(58.)).text_center().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(value))
        .child(icon_button((id, 1usize), "plus-bold", format!("{label}: later")).size(26., 12.).on_click(move |_, w, cx| step(1, w, cx)))
        .into_any_element()
}
