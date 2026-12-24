//! Account, chats, notifications and about.

use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use gpui::AppContext;

use gpui_component::input::{Input, InputState};

use super::studio::pick_picture;
use super::{SettingsPane, entry, flush, policy_toggle, room, slider_with_value, steady, stepper, tell_backend, toggle};
use crate::gifs;
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::{ActiveSettings, DoubleClick, Once, change};
use crate::theme::ActiveLook;
use crate::ui::chat::composer::text::{BLANKS, blanks, fill};
use crate::ui::chat::text::open_url;
use crate::ui::fmt;
use crate::ui::kit::*;
use crate::ui::nav::{self, Toast};
use crate::ui::picker::{self, Picked, Picker};
use crate::wa::Command;

/// Which group of the Account page opens another account.
pub(super) const ANOTHER: usize = 2;

/// WhatsApp cuts longer ones.
const NAME_LIMIT: usize = 25;
const ABOUT_LIMIT: usize = 139;

/// Letters, digits, - and _ are what `--profile` takes.
fn profile_name(text: &str) -> Option<String> {
    let name: String = text.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join("-");
    (!name.is_empty() && name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then_some(name)
}

/// What a snippet is called by: no spaces, and without the slash people may type.
fn snippet_key(text: &str) -> String {
    text.trim().trim_start_matches('/').split_whitespace().collect::<Vec<_>>().join("-").to_lowercase()
}

impl SettingsPane {
    // ---- account --------------------------------------------------------------------------------

    pub(super) fn account(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let hub = cx.hub();
        let (connection, demo) = {
            let h = hub.read(cx);
            (h.connection.clone(), h.demo)
        };
        let t = cx.look().t.clone();
        let s = cx.settings().clone();
        let me = self.me.clone();
        let jid = me.as_ref().map(|m| m.jid.clone()).unwrap_or_default();
        let name = me.as_ref().map(|m| m.name.clone()).unwrap_or_default();
        let photo = me.as_ref().and_then(|m| m.avatar.clone());
        let online = connection == Connection::Online;
        let (state, color) = match &connection {
            Connection::Online if demo => ("Demo account, nothing leaves this computer".to_owned(), t.accent_ink),
            Connection::Online => ("Linked and connected".to_owned(), t.accent_ink),
            Connection::Offline(why) if why.is_empty() => ("Offline. Tern keeps trying.".to_owned(), t.warning),
            Connection::Offline(why) => (why.clone(), t.warning),
            Connection::LoggedOut(_) | Connection::Pairing { .. } => ("Not linked".to_owned(), t.danger),
            _ => ("Connecting".to_owned(), t.text2),
        };
        let phone = if jid.is_empty() { "Not linked".to_owned() } else { private(&phone_label(&jid), cx) };
        let (typed_name, typed_about) = (Self::text(&self.fields.name, cx), Self::text(&self.fields.about, cx));
        let about = me.as_ref().map(|m| m.about.clone()).unwrap_or_default();
        let name_ready = online && !typed_name.is_empty() && typed_name != name && typed_name.chars().count() <= NAME_LIMIT;
        let about_ready = online && typed_about != about && typed_about.chars().count() <= ABOUT_LIMIT;
        // What is too long is said inside the field, where it moves nothing.
        let field_row = |label: &'static str, field: &gpui::Entity<InputState>, typed: &str, limit: usize, save: Button| {
            let over = typed.chars().count().saturating_sub(limit);
            row()
                .min_h(px(50.))
                .px(px(14.))
                .py(px(9.))
                .gap(px(8.))
                // As wide as the photo above, so that the fields start where the name does.
                .child(div().flex_none().w(px(72. + 8.)).child(label))
                .child(grow().child(entry(field, None, cx).when(over > 0, |el| {
                    el.child(div().flex_none().text_size(px(12.)).font_features(steady()).text_color(t.danger).child(format!("{over} too many")))
                })))
                .child(save)
        };
        let save_name = button("save-name", "Save").disabled(!name_ready).on_click(cx.listener(|this, _, window, cx| this.save_name(window, cx)));
        let save_about = button("save-about", "Save").disabled(!about_ready).on_click(cx.listener(|this, _, window, cx| this.save_about(window, cx)));
        let has_photo = photo.is_some();
        let profile = section("Profile", cx)
            .note(if online { "Your contacts see your name, photo and about." } else { "Name, photo and about can be changed while Tern is connected." })
            .row(
                row()
                    .flex_wrap()
                    .p(px(14.))
                    .gap(px(16.))
                    .child(avatar(&jid, &name, photo.as_deref().map(crate::wa::largest).as_deref(), 72.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(if name.is_empty() { words("No name yet") } else { shown(&name, cx) }),
                            )
                            .child(div().text_color(t.text2).child(phone.clone()))
                            // The dot is beside the first line, however many there are.
                            .child(row().items_start().mt(px(2.)).gap(px(6.)).child(div().flex_none().mt(px(5.)).size(px(7.)).rounded(px(3.5)).bg(color)).child(grow().child(hint(state, cx)))),
                    )
                    .child(button("photo", if has_photo { "Change photo…" } else { "Add photo…" }).icon("camera").disabled(!online).on_click(|_, window, cx| {
                        let send = |path: String, window: &mut Window, cx: &mut App| {
                            cx.hub().read(cx).send(Command::SetPhoto(Some(path.into())));
                            nav::toast(Toast::new("Updating your photo").icon("camera"), window, cx)
                        };
                        pick_picture(send, window, cx)
                    }))
                    .when(has_photo, |el| {
                        el.child(flush(icon_button("no-photo", "trash", "Remove photo").disabled(!online).on_click(|_, window, cx| {
                            let remove = |_: &mut Window, cx: &mut App| cx.hub().read(cx).send(Command::SetPhoto(None));
                            nav::confirm("Remove your photo?", "People will see your initials or an empty picture instead.", "Remove photo", remove, window, cx)
                        })))
                    }),
            )
            .row(field_row("Name", &self.fields.name, &typed_name, NAME_LIMIT, save_name))
            .row(field_row("About", &self.fields.about, &typed_about, ABOUT_LIMIT, save_about))
            .row(
                setting("Phone number", "The account this computer is linked to", row().gap(px(6.)).child(div().text_color(t.text2).child(phone)).when(!jid.is_empty(), |el| {
                    let number = format!("+{}", user_of(&jid));
                    el.child(flush(icon_button("copy-number", "copy", "Copy number").on_click(move |_, window, cx| nav::copy(number.clone(), "Number", window, cx))))
                }), cx),
            );

        let general = section("General", cx)
            // It is written to the registry, which a portable Tern leaves alone.
            .rows(crate::platform::PORTABLE.is_none().then(|| setting(
                "Start with Windows",
                "Tern starts in the tray when you sign in",
                switch(
                    "autostart",
                    "Start with Windows",
                    self.starts_with_windows,
                    {
                        let view = cx.entity();
                        move |on, window, cx| match crate::platform::start_with_windows(on) {
                            Ok(()) => view.update(cx, |this, cx| {
                                this.starts_with_windows = on;
                                cx.notify()
                            }),
                            Err(error) => nav::toast(Toast::error(format!("Windows did not allow that: {error}")), window, cx),
                        }
                    },
                ),
                cx,
            ).into_any_element()))
            .row(toggle("tray", "Keep running when closed", "The window goes away, messages keep arriving", s.close_to_tray, |s, on| s.close_to_tray = on, cx))
            .row(toggle("hidden", "Start hidden", "Open Tern from its icon in the tray", s.start_hidden, |s, on| s.start_hidden = on, cx))
            .row(setting(
                "Keep on top",
                "Tern stays above other windows",
                switch("on-top", "Keep on top", s.on_top, |on, window, cx| {
                    change(cx, |s| s.on_top = on);
                    crate::platform::keep_on_top(window, on)
                }),
                cx,
            ));

        let typed = Self::text(&self.fields.profile, cx);
        let bad = !typed.is_empty() && profile_name(&typed).is_none();
        let another = section("Add another account", cx)
            .note("Each account runs as its own Tern with its own messages and settings. Start it again from here by the same name.")
            .row(
                row()
                    .flex_wrap()
                    // The button stays beside the field, whatever is said below it.
                    .items_start()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(8.))
                    .child(div().flex_1().min_w(px(180.)).child(entry(&self.fields.profile, Some("user-plus"), cx)).when(bad, |el| {
                        el.child(hint("Use letters, digits, - and _ only.", cx).text_color(t.danger).pt(px(4.)))
                    }))
                    .child(button("another", "Open account").disabled(typed.is_empty() || bad).on_click(cx.listener(|this, _, window, cx| this.open_profile(window, cx)))),
            );

        let leave = section("", cx).row(setting(
            "Log out",
            "Unlinks this computer and removes its messages. Your phone keeps everything.",
            button("logout", "Log out…").danger().icon("sign-out").on_click(|_, window, cx| {
                nav::confirm(
                    "Log out of Tern?",
                    "This computer is unlinked and all messages, notes and folders kept here are removed from it. Your phone and the other linked devices are not affected.",
                    "Log out",
                    |_, cx| cx.hub().read(cx).send(Command::Logout),
                    window,
                    cx,
                )
            }),
            cx,
        ));
        vec![profile.into_any_element(), general.into_any_element(), another.into_any_element(), leave.into_any_element()]
    }

    pub(super) fn save_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = Self::text(&self.fields.name, cx);
        let same = self.me.as_ref().is_some_and(|m| m.name == name);
        if name.is_empty() || same || name.chars().count() > NAME_LIMIT || !cx.hub().read(cx).is_online() {
            return;
        }
        cx.hub().read(cx).send(Command::SetName(name));
        nav::toast(Toast::new("Name saved"), window, cx);
    }
    pub(super) fn save_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let about = Self::text(&self.fields.about, cx);
        let same = self.me.as_ref().is_some_and(|m| m.about == about);
        if same || about.chars().count() > ABOUT_LIMIT || !cx.hub().read(cx).is_online() {
            return;
        }
        cx.hub().read(cx).send(Command::SetAbout(about));
        nav::toast(Toast::new("About saved"), window, cx);
    }

    pub(super) fn open_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = profile_name(&Self::text(&self.fields.profile, cx)) else { return };
        self.fields.profile.update(cx, |s, cx| s.set_value("", window, cx));
        crate::ui::profile::open_account(&name, window, cx);
    }

    // ---- chats ------------------------------------------------------------------------------------

    pub(super) fn chats(&mut self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = cx.settings().clone();
        let t = cx.look().t.clone();
        const UNDO: [u32; 4] = [0, 3, 5, 10];
        let double = DoubleClick::ALL.iter().position(|d| *d == s.double_click).unwrap_or(0);
        let undo = UNDO.iter().position(|u| *u == s.undo_send).unwrap_or(0);
        let writing = section("Writing and reading", cx)
            .row(toggle(
                "enter",
                "Enter sends",
                if s.enter_sends { "Shift+Enter starts a new line" } else { "Enter starts a new line, Ctrl+Enter sends" },
                s.enter_sends,
                |s, on| s.enter_sends = on,
                cx,
            ))
            .row(setting(
                "Double-click a message",
                "",
                segmented("double", DoubleClick::ALL.iter().map(|d| d.label()), double, |i, _, cx| change(cx, |s| s.double_click = DoubleClick::ALL[i])).label("Double-click a message"),
                cx,
            ))
            .row(setting(
                "Undo send",
                "Messages wait this long before they leave",
                segmented("undo", ["Off", "3 s", "5 s", "10 s"], undo, |i, _, cx| change(cx, |s| s.undo_send = UNDO[i])).label("Undo send"),
                cx,
            ))
            .row(toggle("clock", "24-hour clock", "", s.clock_24h, |s, on| s.clock_24h = on, cx))
            .row(policy_toggle(
                "links",
                "Link previews",
                "Tern visits a link you send to show its title. The site sees this computer's address.",
                s.link_previews,
                |s, on| s.link_previews = on,
                cx,
            ))
            .row(toggle(
                "hd",
                "Photos in HD",
                "Large photos keep up to 4096 pixels instead of 1600, and take longer to send",
                s.hd_photos,
                |s, on| s.hd_photos = on,
                cx,
            ));

        // All six in one row, beside the button that brings the usual ones back.
        let space = room(window, cx) - 30.;
        let gap = if space < 300. { 5. } else { 8. };
        let side = ((space - 5. * gap) / 6.).floor().min(42.);
        let slots = (0..6usize).map(|i| {
            let emoji = s.quick_reactions.get(i).cloned().unwrap_or_default();
            let blank = emoji.is_empty();
            let at = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
            let set = at.clone();
            div()
                .id(("quick", i))
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(side))
                .rounded(px(10.))
                .border_1()
                .border_color(if blank { t.line } else { gpui::transparent_black() })
                .bg(t.field)
                .text_size(px(22.))
                .line_height(px(28.))
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(ring(t.accent_ink))
                .hover(move |s| s.bg(t.press))
                .role(gpui::Role::Button)
                .aria_label(format!("Quick reaction {}: {}", i + 1, if blank { "empty" } else { &emoji }))
                .child(gpui::canvas(move |b, _, _| set.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full())
                .map(|el| if blank { el.child(icon("plus", 16., t.text3)) } else { el.child(crate::ui::kit::emoji(emoji, 24.)) })
                .on_click(move |_, window, cx| choose_reaction(i, at.get(), window, cx))
        });
        let quick = section("Quick reactions", cx)
            .note("The six offered first when you react. Click one to change it.")
            .row(row().px(px(14.)).py(px(12.)).gap(px(8.)).child(grow().flex().gap(px(gap)).children(slots)).child(flush(
                icon_button("reset-quick", "arrow-counter-clockwise", "Back to the usual six")
                    .on_click(|_, _, cx| change(cx, |s| s.quick_reactions = crate::settings::Settings::default().quick_reactions)),
            )));

        let limit = s.auto_limit_mb;
        let download = section("Automatic download", cx)
            .note("Anything else is downloaded when you click it.")
            .row(policy_toggle("auto-photo", "Photos and stickers", "", s.auto_images, |s, on| s.auto_images = on, cx))
            .row(policy_toggle("auto-voice", "Voice messages and audio", "", s.auto_voice, |s, on| s.auto_voice = on, cx))
            .row(policy_toggle("auto-video", "Videos and GIFs", "", s.auto_video, |s, on| s.auto_video = on, cx))
            .row(policy_toggle("auto-doc", "Documents", "", s.auto_documents, |s, on| s.auto_documents = on, cx))
            .row(setting(
                "Size limit",
                "Larger files always wait for you",
                slider_with_value(
                    slider("limit", "Size limit", limit as f32, 1.0..100., 1., |v, _, cx| {
                        change(cx, |s| s.auto_limit_mb = v as u32);
                        tell_backend(cx)
                    }),
                    format!("{limit} MB"),
                    cx,
                ),
                cx,
            ));

        let key = snippet_key(&Self::text(&self.fields.shortcut, cx));
        let ready = !key.is_empty() && !Self::text(&self.fields.snippet, cx).is_empty();
        let replaces = self.snippets.iter().any(|s| s.shortcut == key);
        let mut snippets = section("Snippets", cx).note("Type / and the shortcut in a message to put the text in. What stands in braces is filled in at that moment.");
        let lit = gpui::HighlightStyle { color: Some(t.accent_ink), font_weight: Some(FontWeight::MEDIUM), ..Default::default() };
        for sn in &self.snippets {
            let id = sn.id;
            let open = blanks(&sn.text).into_iter().map(|(range, _)| (range, lit)).collect();
            snippets = snippets.row(
                row()
                    .min_h(px(46.))
                    .px(px(14.))
                    .py(px(8.))
                    .gap(px(8.))
                    // As wide as the field it was typed into below.
                    .child(div().flex_none().w(px(140.)).overflow_hidden().whitespace_nowrap().text_ellipsis().font_weight(FontWeight::MEDIUM).text_color(t.accent_ink).child(format!("/{}", sn.shortcut)))
                    .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(t.text2).child(styled(sn.text.replace('\n', " ").into(), open)))
                    .child(flush(
                        icon_button(("drop-snippet", id as usize), "trash", format!("Delete /{}", sn.shortcut))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Err(error) = cx.hub().read(cx).store.remove_snippet(id) {
                                    nav::toast(Toast::error(format!("The snippet is still there: {error}")), window, cx)
                                }
                                this.load_snippets(cx)
                            })),
                    )),
            );
        }
        let open = BLANKS.into_iter().enumerate().map(|(i, (name, about))| {
            chip(("blank", i), format!("{{{name}}}"), false, cx).tooltip(tip(about, None)).aria_label(format!("Put in {name}. {about}")).on_click(cx.listener(move |this, _, window, cx| {
                this.fields.snippet.update(cx, |s, cx| {
                    s.insert(format!("{{{name}}}"), window, cx);
                    s.focus(window, cx)
                });
                cx.notify()
            }))
        });
        let open: Vec<_> = open.collect();
        let typed = Self::text(&self.fields.snippet, cx);
        // What it comes to, with somebody made up and without what was really copied.
        let example = (!blanks(&typed).is_empty()).then(|| {
            let mut out = fill(&typed, |blank| match blank {
                "name" => "Lena".into(),
                "time" => fmt::time(now(), s.clock_24h),
                "date" => fmt::date(now()),
                _ => "what you copied".into(),
            });
            if let Some(at) = out.cursor {
                out.text.insert(at, '|');
                out.put.iter_mut().filter(|r| r.start >= at).for_each(|r| *r = r.start + 1..r.end + 1);
                out.put.push(at..at + 1);
                out.put.sort_by_key(|r| (r.start, r.end));
                out.put.dedup();
            }
            styled(out.text.into(), out.put.into_iter().filter(|r| !r.is_empty()).map(|r| (r, lit)).collect())
        });
        let snippets = snippets.row(
            col()
                .px(px(14.))
                .py(px(10.))
                .gap(px(10.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(div().flex_none().w(px(140.)).child(slash_field(&self.fields.shortcut, cx)))
                        .child(div().flex_1().min_w(px(180.)).child(entry(&self.fields.snippet, None, cx)))
                        .child(button("add-snippet", if replaces { "Replace" } else { "Add" }).disabled(!ready).on_click(cx.listener(|this, _, window, cx| this.add_snippet(window, cx)))),
                )
                .child(row().flex_wrap().gap(px(6.)).children(open))
                .when_some(example, |el, text| {
                    el.child(row().items_start().gap(px(8.)).text_size(px(13.)).line_height(px(19.)).child(div().flex_none().text_color(t.text3).child("For example:")).child(grow().text_color(t.text2).child(text)))
                }),
        );
        let gifs = section("GIFs", cx)
            .note("What you search for in the GIFs tab goes to GIPHY, which also sees this computer's address. Without a key nothing does.")
            .row(setting("GIPHY key", "Free for everybody at developers.giphy.com", self.giphy_key(cx), cx));
        vec![writing.into_any_element(), quick.into_any_element(), download.into_any_element(), snippets.into_any_element(), gifs.into_any_element()]
    }

    /// The field for the key, and the one thing to do with what is in it.
    fn giphy_key(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let typed = Self::text(&self.fields.giphy, cx);
        let kept = cx.settings().giphy_key.clone().unwrap_or_default();
        let act = match () {
            _ if typed.is_empty() && kept.is_empty() => button("get-giphy", "Get a key").on_click(|_, _, _| open_url(gifs::KEYS)),
            _ if typed == kept => button("drop-giphy", "Remove").on_click(cx.listener(|this, _, window, cx| {
                this.fields.giphy.update(cx, |s, cx| s.set_value("", window, cx));
                this.save_giphy(window, cx)
            })),
            _ => {
                let ready = typed.is_empty() || gifs::key(&typed).is_some();
                button("save-giphy", "Save").primary().disabled(!ready).on_click(cx.listener(|this, _, window, cx| this.save_giphy(window, cx)))
            }
        };
        row().flex_wrap().gap(px(8.)).child(div().w(px(220.)).child(entry(&self.fields.giphy, None, cx))).child(act)
    }
    pub(super) fn save_giphy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = Self::text(&self.fields.giphy, cx);
        let key = gifs::key(&typed);
        if key.is_none() && !typed.is_empty() {
            return nav::toast(Toast::error("That is no key. GIPHY makes them of 32 letters and digits."), window, cx);
        }
        let said = if key.is_some() { "Saved. The GIFs tab is beside the stickers." } else { "The key is gone. Nothing is sent to GIPHY any more." };
        crate::ui::picker::set_key(key, cx);
        nav::toast(Toast::new(said).icon("gif").slot("giphy"), window, cx);
    }

    pub(super) fn load_snippets(&mut self, cx: &mut Context<Self>) {
        self.snippets = cx.hub().read(cx).store.snippets().unwrap_or_default();
        cx.notify();
    }
    pub(super) fn add_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (key, text) = (snippet_key(&Self::text(&self.fields.shortcut, cx)), Self::text(&self.fields.snippet, cx));
        if key.is_empty() || text.is_empty() {
            return;
        }
        if let Err(error) = cx.hub().read(cx).store.save_snippet(&key, &text) {
            nav::toast(Toast::error(format!("The snippet was not saved: {error}")), window, cx);
            return;
        }
        for f in [&self.fields.shortcut, &self.fields.snippet] {
            f.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.load_snippets(cx);
    }

    // ---- notifications ----------------------------------------------------------------------------------

    pub(super) fn notifications(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let s = cx.settings().clone();
        let t = cx.look().t.clone();
        // The page is called that already, so the first group has no name.
        let what = section("", cx)
            .note("A chat can have its own rule: open its info panel. Muted chats stay quiet unless you are mentioned.")
            .row(toggle("notify", "Show notifications", "For new messages", s.notify, |s, on| s.notify = on, cx))
            .when(s.notify, |c| {
                c.row(toggle("notify-groups", "Groups", "Mentions of you come through even when this is off", s.notify_groups, |s, on| s.notify_groups = on, cx))
                    .row(setting(
                        "Only once for a busy chat",
                        "After a notification the chat stays quiet for ten minutes or until you read it. Mentions, answers to you and keywords still come through",
                        segmented("once", Once::ALL.iter().map(|o| o.label()), Once::ALL.iter().position(|o| *o == s.notify_once).unwrap_or(0), |i, _, cx| change(cx, |s| s.notify_once = Once::ALL[i])).label("Only once for a busy chat"),
                        cx,
                    ))
                    .row(toggle("notify-reactions", "Reactions", "When someone reacts to a message of yours", s.notify_reactions, |s, on| s.notify_reactions = on, cx))
                    .row(toggle("notify-sound", "Sound", "A short tone with each notification", s.notify_sound, |s, on| s.notify_sound = on, cx))
                    .row(toggle("notify-preview", "Show message text", "Off shows only that there is a message", s.notify_preview, |s, on| s.notify_preview = on, cx))
                    .row(setting("See what one looks like", "", button("test", "Send a test").icon("bell").on_click(|_, window, cx| send_test(window, cx)), cx))
            });

        let (from, to) = (s.focus_from, s.focus_to);
        let hour = |h: u32| if s.clock_24h { format!("{h:02}:00") } else { format!("{} {}", (h + 11) % 12 + 1, if h < 12 { "AM" } else { "PM" }) };
        let turn = |h: u32, by: i32| (h as i32 + by).rem_euclid(24) as u32;
        let hours = section("Focus hours", cx)
            .note("Keywords and chats set to always notify still come through. Mentions of you do not.")
            .row(toggle("focus", "Focus hours", "No notifications during these hours, every day", s.focus_hours, |s, on| s.focus_hours = on, cx))
            .when(s.focus_hours, |c| {
                c.row(setting("From", "", stepper("focus-from", "From", ["earlier", "later"], hour(from), move |by, _, cx| change(cx, |s| s.focus_from = turn(from, by)), cx), cx)).row(setting(
                    "To",
                    if from == to { "The same hour twice means never" } else if from > to { "The next morning" } else { "" },
                    stepper("focus-to", "To", ["earlier", "later"], hour(to), move |by, _, cx| change(cx, |s| s.focus_to = turn(to, by)), cx),
                    cx,
                ))
            });

        let chips = s.keywords.iter().enumerate().map(|(i, word)| {
            let gone = word.clone();
            chip(("keyword", i), "", true, cx)
                // Its own label cannot get shorter.
                .flex_shrink(1.)
                .min_w_0()
                .max_w(px(260.))
                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(word.clone())))
                .child(icon("x-bold", 10., t.accent_ink))
                .aria_label(format!("Remove {word}"))
                .on_click(move |_, _, cx| change(cx, |s| s.keywords.retain(|k| *k != gone)))
        });
        let chips: Vec<_> = chips.collect();
        let new = Self::text(&self.fields.keyword, cx);
        let keywords = section("Keywords", cx)
            .note("A message with one of these words always notifies, even from a muted chat.")
            .when(!chips.is_empty(), |c| c.row(row().flex_wrap().px(px(14.)).py(px(12.)).gap(px(8.)).children(chips)))
            .row(
                row()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(8.))
                    .child(grow().child(entry(&self.fields.keyword, None, cx)))
                    .child(button("add-keyword", "Add").disabled(new.is_empty()).on_click(cx.listener(|this, _, window, cx| this.add_keyword(window, cx)))),
            );
        vec![what.into_any_element(), hours.into_any_element(), keywords.into_any_element()]
    }

    pub(super) fn add_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let word: String = Self::text(&self.fields.keyword, cx).chars().take(60).collect();
        if word.is_empty() {
            return;
        }
        self.fields.keyword.update(cx, |s, cx| s.set_value("", window, cx));
        cx.defer(move |cx| {
            change(cx, |s| {
                if !s.keywords.iter().any(|k| k.to_lowercase() == word.to_lowercase()) {
                    s.keywords.push(word)
                }
            })
        });
    }

    // ---- about -----------------------------------------------------------------------------------------------

    pub(super) fn about(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.look().t.clone();
        let head = col()
            .items_center()
            .pt(px(20.))
            .pb(px(8.))
            .gap(px(4.))
            .child(crate::icon::mark(88.))
            .child(div().mt(px(8.)).child(title("Tern", cx)))
            .child(div().text_color(t.text2).child(format!("Version {}", env!("CARGO_PKG_VERSION"))))
            .child(
                div()
                    .mt(px(12.))
                    .max_w(px(480.))
                    .text_center()
                    .line_height(px(20.))
                    .text_color(t.text2)
                    .child("Tern is an independent client. It is not made by, affiliated with or endorsed by WhatsApp or Meta. Using unofficial clients can put an account at risk."),
            );
        let head = col().gap(px(24.)).child(head).child(crate::ui::update::about(cx));
        let project = section("Project", cx)
            .row(link("maker", "user", concat!("Made by ", env!("CARGO_PKG_AUTHORS")), PROFILE.trim_start_matches("https://"), PROFILE.into(), cx))
            .row(link("source", "github-logo", "Source code", SOURCE.trim_start_matches("https://"), SOURCE.into(), cx))
            .row(link("problem", "chat-circle-dots", "Report a problem", "Or suggest something. Never include messages, codes or phone numbers", format!("{SOURCE}/issues"), cx))
            .row(way("log", "file-text", "Log file", "What went wrong since Tern started, without messages and phone numbers", "folder", {
                let file = cx.hub().read(cx).root.join(crate::journal::NAME);
                move |cx| cx.reveal_path(&file)
            }, cx))
            .row(link("new", "sparkle", "What is new", "Every version, and what changed in it", format!("{SOURCE}/releases"), cx));
        let mut card = section("Open source", cx).note("Thank you to everyone who works on these.");
        for (i, (name, what, licence, text)) in CREDITS.iter().enumerate() {
            let open = self.licence == Some(i);
            card = card.row(
                col()
                    .child(
                        row()
                            .id(("credit", i))
                            .min_h(px(46.))
                            .px(px(13.))
                            .py(px(8.))
                            .gap(px(12.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .child(grow().child(*name).child(hint(*what, cx)))
                            .child(div().flex_none().text_size(px(12.)).text_color(t.text3).child(*licence))
                            .when(text.is_some(), |el| {
                                el.cursor_pointer()
                                    .tab_index(0)
                                    .rounded(px(11.))
                                    .focus_visible(ring(t.accent_ink))
                                    .hover(move |s| s.bg(t.hover))
                                    .role(gpui::Role::Button)
                                    .aria_label(format!("Licence of {name}"))
                                    .child(icon(if open { "caret-down" } else { "caret-right" }, 14., t.text3))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.licence = (this.licence != Some(i)).then_some(i);
                                        cx.notify()
                                    }))
                            })
                            .when(text.is_none(), |el| el.pr(px(13. + 14. + 12.))),
                    )
                    .when_some(text.filter(|_| open), |el, text| {
                        el.child(
                            div()
                                .id(("licence", i))
                                .max_h(px(260.))
                                .overflow_y_scroll()
                                .mx(px(14.))
                                .mb(px(14.))
                                .p(px(12.))
                                .rounded(px(8.))
                                .bg(t.field)
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(t.text2)
                                .child(text),
                        )
                    }),
            );
        }
        vec![head.into_any_element(), project.into_any_element(), card.into_any_element()]
    }
}

const SOURCE: &str = env!("CARGO_PKG_REPOSITORY");
const PROFILE: &str = "https://github.com/Antinity";

/// A row that opens a page in the browser.
fn link(id: &'static str, glyph: &'static str, label: &'static str, about: &'static str, url: String, cx: &App) -> impl IntoElement {
    way(id, glyph, label, about, "arrow-square-out", move |_| open_url(&url), cx)
}

/// A row that leads out of Tern; `end` is the sign for where to.
fn way(id: &'static str, glyph: &'static str, label: &'static str, about: &'static str, end: &'static str, go: impl Fn(&mut App) + 'static, cx: &App) -> impl IntoElement {
    let t = cx.look().t.clone();
    row()
        .id(id)
        .min_h(px(48.))
        .px(px(13.))
        .py(px(8.))
        .gap(px(12.))
        .rounded(px(11.))
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(ring(t.accent_ink))
        .hover(move |s| s.bg(t.hover))
        .role(gpui::Role::Link)
        .aria_label(label)
        .child(icon(glyph, 18., t.text2))
        .child(grow().child(label).child(hint(about, cx)))
        .child(icon(end, 16., t.text3))
        .on_click(move |_, _, cx| go(cx))
}

/// Name, what it does here, licence, and its text when Tern carries the work itself.
const CREDITS: &[(&str, &str, &str, Option<&str>)] = &[
    ("Inter", "The typeface", "OFL 1.1", Some(include_str!("../../../assets/licenses/Inter-OFL.txt"))),
    ("Phosphor Icons", "The icons", "MIT", Some(include_str!("../../../assets/licenses/Phosphor-MIT.txt"))),
    ("GPUI", "Draws the interface", "Apache 2.0", None),
    ("gpui-component", "Text fields", "Apache 2.0", None),
    ("whatsapp-rust", "Speaks to WhatsApp", "MIT", None),
    ("SQLite and rusqlite", "Keep the archive", "Public domain, MIT", None),
    ("Tokio", "Networking", "MIT", None),
    ("Symphonia, cpal and ropus", "Play and record voice messages", "MPL 2.0, Apache 2.0, BSD", None),
    ("image", "Reads pictures", "MIT or Apache 2.0", None),
    ("qrcode", "Draws the code you scan", "MIT or Apache 2.0", None),
    ("ring", "Protects the passcode", "Apache 2.0 and ISC", None),
];

/// The field for a shortcut, with the slash that calls it always in front.
fn slash_field(input: &gpui::Entity<InputState>, cx: &App) -> gpui::Div {
    let t = &cx.look().t;
    row()
        .h(px(STRIP))
        .w_full()
        .pl(px(10.))
        .rounded(px(8.))
        .bg(t.field)
        .text_size(px(13.))
        .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(t.accent_ink).child("/"))
        .child(grow().child(Input::new(input).appearance(false).bordered(false).px_0().pl(px(1.)).text_size(px(13.)).line_height(px(18.))))
}

fn choose_reaction(slot: usize, at: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut App) {
    let picker = cx.new(|cx| Picker::new(false, window, cx));
    window
        .subscribe(&picker, cx, move |_, picked: &Picked, _, cx| {
            if let Picked::Emoji(emoji) = picked {
                let emoji = emoji.clone();
                cx.defer(move |cx| {
                    change(cx, |s| {
                        s.quick_reactions.resize(s.quick_reactions.len().max(6), String::new());
                        s.quick_reactions[slot] = emoji
                    })
                });
            }
        })
        .detach();
    picker::open(picker, at, window, cx);
}

fn send_test(window: &mut Window, cx: &mut App) {
    let quiet = cx.settings().is_quiet(chrono::Timelike::hour(&crate::ui::fmt::local(now())));
    crate::notify::sample(cx);
    let said = if quiet { "Test sent. These are focus hours, so a real message would stay quiet." } else { "Test sent. Nothing to see? Look at Windows Settings, Notifications." };
    nav::toast(Toast::new(said).icon("bell"), window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_and_snippets_have_plain_names() {
        assert_eq!(profile_name(" My Work ").as_deref(), Some("my-work"));
        assert_eq!(profile_name("../evil"), None);
        assert_eq!(profile_name(""), None);
        assert_eq!(snippet_key(" /On my way "), "on-my-way");
    }
}
