//! Settings: a list of sections at the left, the section at the right.
//!
//! Each section is a file that returns its groups in order; the search index names a setting's
//! section and group, so a result can scroll to it.

mod calls;
mod emoji;
mod general;
mod icon;
pub mod looks;
pub mod motion;
mod passcode;
mod privacy;
mod search;
mod shortcuts;
mod storage;
mod studio;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontFeatures, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};

use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, Settings, SettingsGlobal, change};
use crate::theme::{ActiveLook, NavStyle};
use crate::ui::Close;
use crate::ui::kit::*;
use crate::ui::nav::{self, Menu};
use crate::ui::shell::{RAIL, WIDE_RAIL, bottom_bar, captions_width, is_narrow, lights_width, nav_style};
use crate::wa::Command;

pub use studio::{HIGH, accents, documents, file_name, mini_bubble, pick_picture, settled, swatch, wallpaper_tile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Account,
    Appearance,
    Chats,
    Notifications,
    Calls,
    Privacy,
    Storage,
    Shortcuts,
    About,
}

impl Section {
    pub const ALL: [Section; 9] = [
        Section::Account,
        Section::Appearance,
        Section::Chats,
        Section::Notifications,
        Section::Calls,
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
            Section::Calls => "Calls",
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
            Section::Calls => "phone",
            Section::Privacy => "lock-key",
            Section::Storage => "hard-drives",
            Section::Shortcuts => "keyboard",
            Section::About => "info",
        }
    }
}

/// Below this the list of sections keeps only its icons.
const NARROW: f32 = 900.;
/// How wide it is then, and the least the search field above the page needs.
const ICONS: f32 = 64.;
const FIND: f32 = 152.;
/// The widest a page gets. Its title, headings and cards share both edges.
const PAGE: f32 = 760.;
/// The size of my picture at the top of the list.
const FACE: f32 = 56.;
/// What is in a card starts this far from the edge of the card: 14 and its border.
const INSET: f32 = 15.;
/// The ring around a chosen tile and the gap inside it. Tiles hang over by this much, so that the
/// pictures in them, not the rings, are on the edges of the card's content.
const RING: f32 = 6.;
const TILE_GAP: f32 = 4.;
/// A picture in a tile narrower than this says nothing any more.
const LEAST: f32 = 48.;

/// The one-line fields of all sections. They live as long as the pane, so nothing typed is lost by
/// looking at another section.
struct Fields {
    search: Entity<InputState>,
    name: Entity<InputState>,
    about: Entity<InputState>,
    profile: Entity<InputState>,
    accent: Entity<InputState>,
    look: Entity<InputState>,
    /// The new name of the saved look that is being renamed.
    rename: Entity<InputState>,
    keyword: Entity<InputState>,
    shortcut: Entity<InputState>,
    snippet: Entity<InputState>,
    giphy: Entity<InputState>,
    /// The four numbers of a curve of one's own.
    curve: [Entity<InputState>; 4],
}
impl Fields {
    fn all(&self) -> impl Iterator<Item = &Entity<InputState>> {
        [&self.search, &self.name, &self.about, &self.profile, &self.accent, &self.look, &self.rename, &self.keyword, &self.shortcut, &self.snippet, &self.giphy]
            .into_iter()
            .chain(&self.curve)
    }
}

pub struct SettingsPane {
    section: Section,
    focus: FocusHandle,
    list_focus: FocusHandle,
    scroll: ScrollHandle,
    list_scroll: ScrollHandle,
    fields: Fields,
    me: Option<Contact>,
    snippets: Vec<Snippet>,
    starts_with_windows: bool,
    storage: storage::Usage,
    /// How many times "Replay motion" ran, and the step it is at while it runs.
    replay: (usize, Option<u8>),
    stage: motion::Stage,
    /// The saved look whose name is being changed.
    renaming: Option<String>,
    /// The licence unfolded on the About page.
    licence: Option<usize>,
    calls: calls::Calls,
    keys: shortcuts::Keys,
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
            accent: input("1DAA61"),
            look: input("Name this look"),
            rename: input("Name"),
            keyword: input("Add a word"),
            shortcut: input("hello"),
            snippet: input("The text it stands for"),
            giphy: input("Paste your key"),
            curve: ["0.32", "0.72", "0", "1"].map(&mut input),
        };
        let hub = cx.hub();
        let enter = |field: &Entity<InputState>, run: fn(&mut Self, &mut Window, &mut Context<Self>), window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(field, window, move |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => run(this, window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
        };
        let mut subs = vec![
            enter(&fields.search, Self::open_first_result, window, cx),
            enter(&fields.name, Self::save_name, window, cx),
            enter(&fields.about, Self::save_about, window, cx),
            enter(&fields.profile, Self::open_profile, window, cx),
            enter(&fields.accent, Self::apply_hex, window, cx),
            enter(&fields.look, Self::save_look, window, cx),
            enter(&fields.rename, Self::rename_look, window, cx),
            enter(&fields.keyword, Self::add_keyword, window, cx),
            enter(&fields.shortcut, Self::add_snippet, window, cx),
            enter(&fields.snippet, Self::add_snippet, window, cx),
            enter(&fields.giphy, Self::save_giphy, window, cx),
            cx.subscribe_in(&hub, window, |this, _, event: &HubEvent, window, cx| match event {
                HubEvent::Connection => {
                    this.load_me(window, cx);
                    cx.notify()
                }
                HubEvent::Chats | HubEvent::Privacy => {
                    this.load_me(window, cx);
                    this.follow_rounds(cx);
                    cx.notify()
                }
                _ => {}
            }),
            // The slash is drawn in front of the field, so one that is typed as well would be there twice.
            cx.subscribe_in(&fields.shortcut, window, |_, field, event: &InputEvent, window, cx| {
                let text = field.read(cx).value().to_string();
                if matches!(event, InputEvent::Change) && text.starts_with('/') {
                    field.update(cx, |s, cx| s.set_value(text.trim_start_matches('/').to_owned(), window, cx))
                }
            }),
            cx.observe_global_in::<SettingsGlobal>(window, |this, window, cx| {
                this.motion_changed(window, cx);
                this.veil(window, cx)
            }),
        ];
        subs.extend([&fields.name, &fields.about].map(|field| {
            cx.subscribe_in(field, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Focus | InputEvent::Blur) {
                    this.veil(window, cx)
                }
            })
        }));
        subs.extend(fields.curve.iter().enumerate().map(|(i, field)| {
            cx.subscribe_in(field, window, move |this, _, event: &InputEvent, window, cx| this.curve_typed(i, event, window, cx))
        }));
        let mut this = Self {
            section,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            fields,
            me: None,
            snippets: vec![],
            starts_with_windows: false,
            storage: storage::Usage::default(),
            replay: (0, None),
            stage: motion::Stage::new(cx.settings().appearance.motion.clone()),
            renaming: None,
            licence: None,
            calls: calls::Calls::default(),
            keys: shortcuts::Keys::new(cx),
            _subs: subs,
        };
        this.show_curve(window, cx);
        this.load_me(window, cx);
        this.veil(window, cx);
        this.show(section, window, cx);
        this
    }

    pub fn show(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        self.renaming = None;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        // My picture is the first in the list where the bottom bar is.
        let first = usize::from(cx.look().a.nav == NavStyle::Bottom && !icons_only(window, cx));
        self.list_scroll.scroll_to_item(first + Section::ALL.iter().position(|s| *s == section).unwrap_or(0));
        self.fields.search.update(cx, |s, cx| s.set_value("", window, cx));
        match section {
            Section::Account => {
                self.load_me(window, cx);
                self.starts_with_windows = crate::platform::starts_with_windows();
            }
            Section::Chats => {
                self.load_snippets(cx);
                let key = cx.settings().giphy_key.clone().unwrap_or_default();
                self.fields.giphy.update(cx, |s, cx| s.set_value(key, window, cx));
            }
            Section::Privacy => cx.hub().read(cx).send(Command::LoadPrivacy),
            Section::Storage => self.measure(cx),
            Section::Calls => self.find_devices(cx),
            _ => {}
        }
        if section != Section::Calls {
            self.calls.hush();
        }
        self.keys.stop();
        cx.notify();
    }

    /// The Account page at the field that opens another account.
    pub fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Section::Account, window, cx);
        self.scroll.scroll_to_top_of_item(general::ANOTHER);
        self.fields.profile.read(cx).focus_handle(cx).focus(window, cx);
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

    /// In discreet mode my name and about line are dots here too, until somebody goes to change them.
    fn veil(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let discreet = cx.settings().discreet;
        for field in [&self.fields.name, &self.fields.about] {
            let hidden = discreet && !field.read(cx).focus_handle(cx).is_focused(window);
            field.update(cx, |f, cx| f.set_masked(hidden, window, cx));
        }
    }

    /// Leaves the innermost thing: a new name, the search, a field. False when there is only the page left.
    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let field = self.fields.all().find(|f| f.read(cx).focus_handle(cx).is_focused(window)).cloned();
        if self.renaming.take().is_some() {
            self.focus.focus(window, cx);
        } else if !self.fields.search.read(cx).value().is_empty() {
            self.fields.search.update(cx, |s, cx| s.set_value("", window, cx));
            // A result that had the keyboard is gone; the search field keeps it.
            if field.is_none() {
                self.focus.focus(window, cx);
            }
        } else if field.is_some() {
            self.focus.focus(window, cx);
        } else {
            return false;
        }
        cx.notify();
        true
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
                .focus_visible(ring(t.accent_ink))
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

    /// Me at the top of the list, as on an iPhone. The rail has my picture; the bottom bar does not.
    fn me_row(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = cx.look().t.clone();
        let me = self.me.clone();
        let (jid, name, about) = me.as_ref().map_or(("", "", ""), |m| (&m.jid, &m.name, &m.about));
        let face = me.as_ref().and_then(|m| m.avatar.as_deref());
        let line = || div().overflow_hidden().whitespace_nowrap().text_ellipsis();
        row()
            .id("me")
            .flex_none()
            // Two rows and the gap between them, so that the sections below stay on the lines.
            .h(px(2. * 40. + BEAT - 40.))
            .px(px(9.))
            .gap(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(ring(t.accent_ink))
            .hover(move |s| s.bg(t.hover))
            .role(Role::Button)
            .aria_label("Your account")
            .child(avatar(jid, name, face, FACE))
            .child(
                grow()
                    .child(line().text_size(px(16.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).child(if name.is_empty() { words("You") } else { shown(name, cx) }))
                    .child(line().text_size(px(12.)).line_height(px(17.)).text_color(t.text2).child(if about.is_empty() { words("Name, photo and account") } else { shown(about, cx) })),
            )
            .child(icon("caret-right", 14., t.text3))
            .on_click(cx.listener(|this, _, window, cx| this.show(Section::Account, window, cx)))
    }

    /// `strip` is what lies below the sections, above the bottom bar.
    fn list(&self, narrow: bool, strip: Option<AnyElement>, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let searching = !Self::text(&self.fields.search, cx).is_empty();
        // In a narrow window the bar is below the page as well, and the list is like the one beside a rail.
        let bottom = cx.look().a.nav == NavStyle::Bottom && !narrow;
        let lights = narrow && lights_width(false, cx) > px(0.);
        let rows = Section::ALL.map(|s| {
            let on = s == self.section && !searching;
            let hover = t.hover;
            let glyph = icon(s.icon(), 18., if on { t.accent_ink } else { t.text2 });
            let item = row()
                .id(s.label())
                .flex_none()
                .h(px(40.))
                // Under the glass and the words of the search field above.
                .gap(px(9.))
                .when(narrow, |el| el.justify_center())
                .when(!narrow, |el| el.px(px(16.)))
                .rounded(px(10.))
                .border_1()
                .border_color(gpui::transparent_black())
                .when(on, |el| el.bg(t.selected))
                .when(!on, |el| el.hover(move |st| st.bg(hover)))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(ring(t.accent_ink))
                .role(Role::Tab)
                .aria_selected(on)
                .aria_label(s.label())
                .child(glyph)
                .when(!narrow, |el| {
                    el.child(div().font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(s.label()))
                })
                .when(narrow, |el| el.tooltip(tip(s.label(), None)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.list_focus.focus(window, cx);
                    this.show(s, window, cx)
                }));
            in_sight(item)
        });
        col()
            .flex_none()
            .w(px(list_width(narrow, cx)))
            .h_full()
            .bg(t.sidebar)
            .when(!narrow, |el| {
                el.child(bar().pl(px(GUTTER) + lights_width(false, cx)).child(title("Settings", cx)))
                    .child(div().flex_none().px(px(GUTTER)).occlude().child(entry(&self.fields.search, Some("magnifying-glass"), cx)))
            })
            .child(
                follows(col().id("sections"), &self.list_scroll)
                    .track_scroll(&self.list_scroll)
                    .track_focus(&self.list_focus)
                    .role(Role::TabList)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    // The first icon of the narrow list is beside the first of the rail; with the title and
                    // the search field above it, the first row is on the third line. The lights of macOS
                    // take the first line when there is no rail to hold them.
                    .pt(px(if lights { 8. + BEAT } else { 8. }))
                    .pb(px(8.))
                    .gap(px(BEAT - 40.))
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| match e.keystroke.key.as_str() {
                        "up" => this.step(-1, window, cx),
                        "down" => this.step(1, window, cx),
                        _ => {}
                    }))
                    .when(bottom, |el| el.child(in_sight(self.me_row(cx))))
                    .children(rows),
            )
            .children(strip)
            .children(bottom_bar(cx).filter(|_| !narrow))
    }

    /// Above the page: its name, and the search where the list beside it has no room for one. Where not even
    /// both fit, the search is a button that puts the field in the place of the name.
    fn header(&self, narrow: bool, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let search = &self.fields.search;
        let searching = !Self::text(search, cx).is_empty();
        // The window buttons and the gap before them.
        let taken = f32::from(captions_width(cx));
        let left = room(window, cx) + 2. * INSET - if taken > 0. { taken - GUTTER + 8. } else { 0. };
        let tight = left < 2. * FIND + 8.;
        let open = !tight || searching || search.read(cx).focus_handle(cx).is_focused(window);
        let find = |width| div().flex_none().w(px(width)).occlude().child(entry(search, Some("magnifying-glass"), cx));
        let name = title(if searching { "Search" } else { self.section.label() }, cx).overflow_hidden().whitespace_nowrap().text_ellipsis();
        bar().child(
            row()
                .w_full()
                .max_w(px(PAGE))
                .mx_auto()
                .gap(px(8.))
                .when(!(narrow && tight && open), |el| el.child(grow().child(name)))
                .when(narrow, |el| {
                    el.child(match (tight, open) {
                        (false, _) => find((left * 0.4).clamp(FIND, 220.)),
                        (_, true) => find(left),
                        _ => div().flex_none().mr(px(-(32. - 19.) / 2.)).child(icon_button("find", "magnifying-glass", "Search settings").on_bar().on_click(
                            cx.listener(|this, _, window, cx| {
                                this.fields.search.read(cx).focus_handle(cx).focus(window, cx);
                                cx.notify()
                            }),
                        )),
                    })
                    .when(taken > 0., |el| el.child(div().flex_none().w(px(taken - GUTTER))))
                }),
        )
    }

    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match self.section {
            Section::Account => self.account(cx),
            Section::Appearance => self.studio(window, cx),
            Section::Chats => self.chats(window, cx),
            Section::Notifications => self.notifications(cx),
            Section::Calls => self.calls_page(cx),
            Section::Privacy => self.privacy(cx),
            Section::Storage => self.storage_page(cx),
            Section::Shortcuts => self.shortcuts(window, cx),
            Section::About => self.about(cx),
        }
    }
}

impl Render for SettingsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.look().clone();
        let t = look.t.clone();
        let narrow = icons_only(window, cx);
        let query = Self::text(&self.fields.search, cx);
        let groups = if query.is_empty() { self.page(window, cx) } else { self.results(&query, cx) };
        // Beside a rail, icons alone leave it to the rail. Where the bottom bar has the whole width it does too.
        let width = if narrow { f32::from(window.viewport_size().width) } else { list_width(narrow, cx) };
        let strip = if narrow && look.a.nav != NavStyle::Bottom { None } else { crate::ui::update::strip(width, window, cx) };
        let (beside, below) = if narrow { (None, strip) } else { (strip, None) };
        let columns = row()
            .items_start()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(self.list(narrow, beside, cx))
            .child(div().flex_none().w(px(1.)).h_full().bg(t.line))
            .child(
                col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(t.panel)
                    .child(self.header(narrow, window, cx))
                    .child(
                        follows(col().id("settings-page"), &self.scroll)
                            .track_scroll(&self.scroll)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(GUTTER))
                            .pb(px(24.))
                            // The first heading is on the line of the search field.
                            .children(groups.into_iter().map(|g| div().flex_none().w_full().max_w(px(PAGE)).mx_auto().pt(px(8.)).pb(px(16.)).child(g))),
                    ),
            );
        col()
            .id("settings")
            .role(Role::Group)
            .aria_label(format!("Settings, {}", self.section.label()))
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Close, window, cx| {
                if !this.escape(window, cx) {
                    cx.propagate()
                }
            }))
            .child(columns)
            .children(below)
            // As below the list of chats, which has a narrow window to itself.
            .children(bottom_bar(cx).filter(|_| narrow))
    }
}

/// Whether the list of sections shows only icons. The bottom bar needs a list as wide as the one of the
/// chats, until that one fills the window.
pub fn icons_only(window: &Window, cx: &App) -> bool {
    match cx.look().a.nav {
        NavStyle::Bottom => is_narrow(window),
        _ => window.viewport_size().width < px(NARROW),
    }
}

/// How wide the list of sections is. With the bottom bar in it, it is as wide as the list of chats, so
/// that the bar stays where it is.
fn list_width(narrow: bool, cx: &App) -> f32 {
    let lights = f32::from(lights_width(false, cx));
    match () {
        // Where the lights of macOS are above the icons, those are centred below them.
        _ if narrow && lights > 0. => lights + GUTTER,
        _ if narrow => ICONS,
        _ if cx.look().a.nav == NavStyle::Bottom => cx.settings().sidebar_width.clamp(260., 460.),
        _ => 232.,
    }
}

/// The width inside a card, from where labels start to where controls end.
fn room(window: &Window, cx: &App) -> f32 {
    let view = f32::from(window.viewport_size().width);
    let narrow = icons_only(window, cx);
    let rail = match nav_style(window, cx) {
        NavStyle::Rail => RAIL,
        NavStyle::Labels => WIDE_RAIL,
        NavStyle::Bottom => 0.,
    };
    (view - rail - list_width(narrow, cx) - 1. - 2. * GUTTER).min(PAGE) - 2. * INSET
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

/// Columns of equal width that reach both edges of the content of a card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cells {
    room: f32,
    count: u16,
    /// The width left for the picture in a tile.
    pub picture: f32,
}
impl Cells {
    /// As many as fit into `room` with pictures at least `least` wide.
    pub fn fit(room: f32, least: f32) -> Self {
        let count = ((room + 2. * RING + TILE_GAP) / (least + 2. * RING + TILE_GAP)).floor().max(1.);
        Self::of(room, count as u16)
    }
    pub fn of(room: f32, count: u16) -> Self {
        let n = count as f32;
        Self { room, count, picture: ((room + 2. * RING - (n - 1.) * TILE_GAP) / n).floor() - 2. * RING }
    }
    /// The same columns for `n` tiles, or more of them where the last tile would be alone on its row.
    pub fn holding(self, n: usize) -> Self {
        let alone = |c: &Self| n > c.count as usize && n % c.count as usize == 1;
        let more = (self.count..=n as u16).map(|count| Self::of(self.room, count));
        more.take_while(|c| c.count == self.count || c.picture >= LEAST).find(|c| !alone(c)).unwrap_or(self)
    }
    pub fn grid(self, tiles: impl IntoIterator<Item = AnyElement>) -> Div {
        let tiles = tiles.into_iter().map(|tile| in_sight(div().min_w_0().child(tile)));
        div().mx(px(-RING)).child(div().grid().grid_cols(self.count).gap(px(TILE_GAP)).children(tiles))
    }
}

/// A choice drawn as a picture. The caller adds the picture, a label and what happens on a click.
pub fn tile(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool, cx: &App) -> Stateful<Div> {
    let t = &cx.look().t;
    // The accent says which one is chosen.
    let (hover, line) = (t.hover, t.text);
    col()
        .id(id)
        .min_w_0()
        .items_center()
        .p(px(RING - 2.))
        .gap(px(4.))
        .rounded(px(11.))
        .border_2()
        .border_color(if on { t.accent } else { gpui::transparent_black() })
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| s.border_color(line))
        .when(!on, |el| el.hover(move |s| s.bg(hover)))
        .role(Role::RadioButton)
        .aria_toggled(on.into())
        .aria_label(label.into())
}
pub fn tile_label(text: impl Into<SharedString>, on: bool, cx: &App) -> Div {
    let t = &cx.look().t;
    div()
        .text_size(px(12.))
        .line_height(px(15.))
        .whitespace_nowrap()
        .font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(if on { t.accent_ink } else { t.text2 })
        .child(text.into())
}

/// Digits of one width, so that a number that changes does not push its neighbours about.
pub fn steady() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]))
}

/// A field as high as the buttons beside it.
pub fn entry(input: &Entity<InputState>, glyph: Option<&str>, cx: &App) -> Div {
    field(input, glyph, cx).h(px(STRIP))
}

/// A small icon button at the end of a row: its glyph, not its frame, is where the other controls end.
fn flush(button: IconButton) -> Div {
    div().flex_none().mr(px(-6.)).child(button.size(28., 16.))
}

fn slider_with_value(slider: Slider, value: impl Into<SharedString>, cx: &App) -> Div {
    let value = value.into();
    row()
        .flex_none()
        .w(px(248.))
        .gap(px(10.))
        .child(div().flex_1().min_w_0().child(slider.said(value.clone())))
        .child(div().flex_none().w(px(48.)).text_right().text_size(px(12.)).font_features(steady()).text_color(cx.look().t.text2).child(value))
}

/// Up and down around a value, for numbers too few to need a slider. `ways` names the two directions.
fn stepper(id: &'static str, label: &'static str, ways: [&'static str; 2], value: String, step: impl Fn(i32, &mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let step = std::rc::Rc::new(step);
    let less = step.clone();
    row()
        .flex_none()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(9.))
        .bg(cx.look().t.field)
        .child(icon_button((id, 0usize), "minus-bold", format!("{label}: {}", ways[0])).size(28., 12.).on_click(move |_, w, cx| less(-1, w, cx)))
        .child(div().w(px(58.)).text_center().text_size(px(13.)).font_features(steady()).font_weight(FontWeight::MEDIUM).child(value))
        .child(icon_button((id, 1usize), "plus-bold", format!("{label}: {}", ways[1])).size(28., 12.).on_click(move |_, w, cx| step(1, w, cx)))
        .into_any_element()
}

/// A button showing the current value, which opens the others.
fn chooser(id: impl Into<ElementId>, name: &'static str, value: impl Into<SharedString>, menu: impl Fn() -> Menu + 'static, off: bool, cx: &App) -> AnyElement {
    let t = &cx.look().t;
    let (hover, press) = (t.press, t.selected);
    let value = value.into();
    let at = std::rc::Rc::new(std::cell::Cell::new(Bounds::default()));
    let set = at.clone();
    row()
        .id(id)
        .relative()
        .flex_none()
        .h(px(32.))
        .max_w(px(260.))
        .pl(px(13.))
        .pr(px(9.))
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(t.field)
        .font_weight(FontWeight::MEDIUM)
        .role(Role::Button)
        .aria_label(format!("{name}: {value}"))
        .child(gpui::canvas(move |b, _, _| set.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
        .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(value))
        .child(icon("caret-down-bold", 11., t.text2))
        .when(off, |el| unusable(el).opacity(0.45))
        .when(!off, |el| {
            el.tab_index(0)
                .cursor_pointer()
                .focus_visible(ring(t.accent_ink))
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press))
                .on_click(move |_, window, cx| nav::menu(menu(), at.get(), window, cx))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_fill_the_card_and_never_vanish() {
        let six = Cells::fit(730., 104.);
        assert_eq!(six.count, 6);
        // Six rings, five gaps and the pictures are the content and the overhang, give or take a pixel each.
        let all = 6. * (six.picture + 2. * RING) + 5. * TILE_GAP;
        assert!((730. + 2. * RING - all).abs() < 6., "{all}");
        assert_eq!(Cells::fit(40., 104.).count, 1);
        assert_eq!(Cells::of(730., 3).count, 3);
    }

    #[test]
    fn no_tile_is_alone_on_the_last_row() {
        let six = Cells::fit(730., 100.);
        assert_eq!((six.count, six.holding(6), six.holding(12)), (6, six, six), "what comes out even stays");
        assert_eq!((six.holding(7).count, six.holding(1).count), (7, 6));
        // The page from the narrowest window on, and the dialog about one chat.
        for (rooms, least) in [(280..740, 100.), (330..520, 64.)] {
            for (room, n) in rooms.flat_map(|room| [2usize, 3, 4, 6, 7, 12].map(|n| (room, n))) {
                let c = Cells::fit(room as f32, least).holding(n);
                assert!(n <= c.count as usize || n % c.count as usize != 1, "{n} at {room}: {}", c.count);
                assert!(c.picture >= LEAST, "{n} at {room}: {}", c.picture);
            }
        }
    }
}
