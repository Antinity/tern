//! The first page of the panel: who or what this chat is, and everything that can be set for it.

use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, PathPromptOptions, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::input::Enter;

use super::{Editing, Info, Page, STRIP_TILE, TILE_GAP, at, gap, line, tiles};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::theme::ActiveLook;
use crate::ui::dialogs::{area, caret_to_end};
use crate::ui::kit::*;
use crate::ui::lists::{followers, mute_channel, seal};
use crate::ui::nav::{self, Menu};
use crate::ui::sidebar::row::{ask_clear, ask_delete, ask_leave, has_left};
use crate::ui::{SearchChat, dialogs, extras, fmt, viewer};
use crate::wa::{Command, GroupChange, MemberChange};

/// How many members the first page lists before the rest moves to a page of its own.
const FEW: usize = 12;
const TIMERS: [(&str, u32); 4] = [("Off", 0), ("24 hours", 86_400), ("7 days", 604_800), ("90 days", 7_776_000)];

/// Whether I may change what the group is called and says, and who is in it.
fn may_edit(g: &GroupInfo) -> bool {
    (!g.locked || g.i_am_admin) && !has_left(g)
}

/// Me, then those in charge, then everybody by name.
fn ordered(members: &[Member]) -> Vec<Member> {
    let mut list = members.to_vec();
    list.sort_by_cached_key(|m| (!m.me, !(m.owner || m.admin), !m.owner, m.name.to_lowercase()));
    list
}

fn alert_label(rule: AlertRule) -> &'static str {
    match rule {
        AlertRule::Default => "Default",
        AlertRule::Always => "Always",
        AlertRule::MentionsOnly => "Mentions only",
        AlertRule::Never => "Never",
    }
}

fn change(group: &str, change: GroupChange, cx: &App) {
    cx.hub().read(cx).send(Command::ChangeGroup { group: group.to_owned(), change });
}

impl Info {
    pub(super) fn about(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let jid = self.page.chat().to_owned();
        let hub = cx.hub();
        let kind = ChatKind::of(&jid);
        let group = hub.read(cx).groups.get(&jid).cloned();
        let name = hub.read(cx).name(&jid);
        if let Some(channel) = hub.read(cx).channel(&jid).cloned() {
            return self.channel(&channel, cx);
        }
        col()
            .id("about")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                col()
                    .flex_none()
                    .pb(px(20.))
                    .child(self.portrait(&jid, &name, group.as_deref(), cx))
                    .child(self.quick(&jid, cx))
                    .when_some(group.clone(), |el, g| el.child(self.description(&g, cx)))
                    .child(self.media_strip(&jid, cx))
                    .child(self.settings_rows(&jid, group.as_deref(), cx))
                    .child(gap(cx))
                    .child(self.private_note(cx))
                    .when(kind == ChatKind::Group, |el| match group {
                        // Who is in a group I have left is not known any more.
                        Some(g) if g.members.is_empty() && has_left(&g) => el,
                        Some(g) => el.child(gap(cx)).child(self.group_rows(&g, cx)),
                        None => el.child(gap(cx)).child(
                            row().justify_center().gap(px(8.)).py(px(14.)).child(spinner(16., cx.look().t.text3, cx)).child(hint("Loading members", cx)),
                        ),
                    })
                    .child(gap(cx))
                    .child(self.last_rows(&jid, &name, kind, cx)),
            )
            .into_any_element()
    }

    pub(super) fn portrait(&self, jid: &str, name: &str, group: Option<&GroupInfo>, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let picture = self.chat.as_ref().and_then(|c| c.avatar.clone()).or_else(|| self.contact.as_ref().and_then(|c| c.avatar.clone()));
        let picture = picture.map(|p| crate::wa::largest(&p));
        let may_edit = group.is_some_and(may_edit);
        let discreet = cx.settings().discreet;
        let face = {
            let (path, label, ring) = (picture.clone().filter(|_| !discreet), name.to_owned(), t.accent);
            let live = path.is_some();
            div()
                .id("portrait")
                .rounded(cx.look().avatar_radius(px(112.)))
                .border_2()
                .border_color(gpui::transparent_black())
                .child(avatar(jid, name, picture.as_deref(), 112.))
                .when(live, |el| {
                    el.cursor_pointer()
                        .tab_index(0)
                        .focus_visible(move |s| s.border_color(ring))
                        .role(Role::Button)
                        .aria_label("Show the picture large")
                        .on_click(move |_, window, cx| {
                            if let Some(p) = &path {
                                viewer::picture(p.into(), label.clone(), window, cx)
                            }
                        })
                })
        };
        let group_jid = jid.to_owned();
        let face = div().relative().child(face).when(may_edit, |el| {
            el.child(
                div().absolute().right(px(0.)).bottom(px(0.)).rounded(px(17.)).border_2().border_color(t.panel).child(
                    icon_button("photo", "camera-fill", "Change group photo").size(30., 16.).round().fill(t.accent).color(t.accent_text).on_click(
                        move |_, window, cx| choose_photo(group_jid.clone(), window, cx),
                    ),
                ),
            )
        });
        let sub: AnyElement = match ChatKind::of(jid) {
            ChatKind::Direct => {
                let number = phone_label(jid);
                let seen = match hub.read(cx).presence.get(jid) {
                    Some(Presence::Online) => Some("online".to_owned()),
                    Some(Presence::LastSeen(ts)) => Some(fmt::last_seen(*ts, now(), cx.settings().clock_24h)),
                    _ => None,
                };
                let online = seen.as_deref() == Some("online");
                let copied = number.clone();
                col()
                    .items_center()
                    .gap(px(2.))
                    .when(number != name, |el| {
                        let ring = t.accent;
                        el.child(
                            div()
                                .id("phone")
                                .px(px(6.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .text_size(px(13.))
                                .line_height(px(19.))
                                .text_color(t.text2)
                                .cursor_pointer()
                                .tab_index(0)
                                .focus_visible(move |s| s.border_color(ring))
                                .hover(|s| s.underline())
                                .role(Role::Button)
                                .aria_label(format!("Copy {number}"))
                                .tooltip(tip("Copy number", None))
                                .child(shown(&number, cx))
                                .on_click(move |_, window, cx| nav::copy(copied.clone(), "Number", window, cx)),
                        )
                    })
                    .when_some(seen, |el, s| el.child(hint(s, cx).when(online, |el| el.text_color(t.accent_ink))))
                    .into_any_element()
            }
            ChatKind::Group => {
                let n = group.map_or(0, |g| g.members.len());
                let text = match n {
                    _ if group.is_some_and(has_left) => "You are no longer in this group".to_owned(),
                    0 => "Group".to_owned(),
                    n => format!("Group, {}", fmt::plural(n, "member")),
                };
                hint(text, cx).into_any_element()
            }
            ChatKind::Channel => {
                let known = hub.read(cx).channel(jid).map(|c| format!("Channel, {}", followers(&c.facts)));
                hint(known.unwrap_or_else(|| "Channel".into()), cx).into_any_element()
            }
            ChatKind::Broadcast => hint("Broadcast list", cx).into_any_element(),
        };
        let about = self.contact.as_ref().map(|c| c.about.clone()).filter(|a| !a.trim().is_empty() && ChatKind::of(jid) == ChatKind::Direct);
        let heading_row = if self.editing == Some(Editing::Subject) {
            self.edit_box(44., "Group name", cx)
        } else {
            row()
                .max_w_full()
                .justify_center()
                .gap(px(4.))
                .child(
                    div()
                        .min_w_0()
                        .line_clamp(3)
                        .text_ellipsis()
                        .text_center()
                        .text_size(px(18.))
                        .line_height(px(24.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(shown(name, cx)),
                )
                .when(hub.read(cx).channel(jid).is_some_and(|c| c.facts.verified), |el| el.child(seal(18., cx)))
                .when(may_edit, |el| {
                    let subject = name.to_owned();
                    el.child(icon_button("rename", "pencil-simple", "Rename group").size(26., 14.).on_click(cx.listener(move |this, _, window, cx| {
                        this.edit(Editing::Subject, &subject, window, cx)
                    })))
                })
                .into_any_element()
        };
        col()
            .items_center()
            .pt(px(24.))
            .px(px(GUTTER))
            .child(face)
            .child(div().h(px(12.)))
            .child(heading_row)
            .child(div().mt(px(2.)).child(sub))
            .when_some(about, |el, a| {
                el.child(div().mt(px(8.)).max_w(px(280.)).text_center().text_size(px(13.)).line_height(px(19.)).child(shown(&a, cx)))
            })
            .into_any_element()
    }

    fn edit(&mut self, what: Editing, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some(what);
        let text = text.to_owned();
        self.editor.update(cx, |e, cx| e.set_value(text, window, cx));
        caret_to_end(&self.editor, window, cx);
        cx.notify();
    }

    pub(super) fn save_edit(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value().trim().to_owned();
        let group = self.page.chat().to_owned();
        match self.editing {
            Some(Editing::Subject) if text.is_empty() || text.chars().count() > 100 => return,
            // A name is one line, however it was pasted.
            Some(Editing::Subject) => change(&group, GroupChange::Subject(text.split_whitespace().collect::<Vec<_>>().join(" ")), cx),
            Some(Editing::Description) => change(&group, GroupChange::Description(text), cx),
            None => return,
        }
        self.editing = None;
        cx.notify();
    }

    fn edit_box(&self, height: f32, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let text = self.editor.read(cx).value();
        let subject = self.editing == Some(Editing::Subject);
        let bad = subject && (text.trim().is_empty() || text.chars().count() > 100);
        col()
            .w_full()
            .gap(px(8.))
            // A name has one line, so Enter means that it is finished.
            .when(subject, |el| {
                el.capture_action(cx.listener(|this, _: &Enter, _, cx| {
                    cx.stop_propagation();
                    this.save_edit(cx)
                }))
            })
            .child(area(&self.editor, height, label, cx))
            .when(text.chars().count() > 100 && subject, |el| el.child(hint("A group name can have up to 100 characters.", cx).text_color(cx.look().t.danger)))
            .child(
                row()
                    .justify_end()
                    .gap(px(6.))
                    .child(button("edit-cancel", "Cancel").small().on_click(cx.listener(|this, _, _, cx| {
                        this.editing = None;
                        cx.notify()
                    })))
                    .child(button("edit-save", "Save").small().primary().disabled(bad).on_click(cx.listener(|this, _, _, cx| this.save_edit(cx)))),
            )
            .into_any_element()
    }

    pub(super) fn quick(&self, jid: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let muted = self.chat.as_ref().is_some_and(|c| c.is_muted(now()));
        let pinned = self.chat.as_ref().is_some_and(|c| c.pinned != 0);
        let one = |id: &'static str, glyph: &'static str, label: &'static str, on: bool| {
            let (hover, press, ring) = (t.press, t.selected, t.accent);
            col()
                .id(id)
                .flex_1()
                .h(px(56.))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded(px(10.))
                .bg(t.field)
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(move |s| s.border_color(ring))
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(press))
                .role(Role::Button)
                .aria_label(label)
                .child(icon(glyph, 19., t.accent_ink))
                .child(div().text_size(px(12.)).line_height(px(15.)).text_color(if on { t.accent_ink } else { t.text2 }).child(label))
        };
        let (mute, pin, look) = (jid.to_owned(), jid.to_owned(), jid.to_owned());
        // Nobody is told about what they write to themselves.
        let myself = cx.hub().read(cx).is_me(jid);
        let channel = ChatKind::of(jid) == ChatKind::Channel;
        row()
            .px(px(GUTTER))
            .pt(px(18.))
            .pb(px(6.))
            .gap(px(8.))
            .child(one("q-search", "magnifying-glass", "Search", false).on_click(|_, window, cx| window.dispatch_action(Box::new(SearchChat), cx)))
            .when(!myself, |el| {
                el.child(one("q-mute", if muted { "bell-slash-fill" } else { "bell" }, if muted { "Unmute" } else { "Mute" }, muted).on_click(
                    move |_, window, cx| {
                        if channel {
                            mute_channel(&mute, !muted, cx)
                        } else if muted {
                            cx.hub().read(cx).send(Command::Mute { chat: mute.clone(), until: 0 })
                        } else {
                            dialogs::mute(mute.clone(), window, cx)
                        }
                    },
                ))
            })
            .children((!channel).then(|| {
                one("q-pin", if pinned { "push-pin-fill" } else { "push-pin" }, if pinned { "Unpin" } else { "Pin" }, pinned)
                    .on_click(move |_, _, cx| cx.hub().read(cx).send(Command::PinChat { chat: pin.clone(), on: !pinned }))
            }))
            .child(one("q-look", "palette", "Look", false).on_click(move |_, window, cx| extras::chat_look(look.clone(), window, cx)))
            .into_any_element()
    }

    fn description(&self, g: &GroupInfo, cx: &mut Context<Self>) -> AnyElement {
        let may_edit = may_edit(g);
        if self.editing == Some(Editing::Description) {
            return div().px(px(GUTTER)).pt(px(12.)).child(self.edit_box(110., "Description", cx)).into_any_element();
        }
        let text = g.description.clone();
        let created = (g.created > 0).then(|| format!("Created {}", fmt::day(g.created, now()).replacen("Today", "today", 1).replacen("Yesterday", "yesterday", 1)));
        col()
            .px(px(GUTTER))
            .pt(px(12.))
            .gap(px(4.))
            .child(row().h(px(26.)).child(grow().child(heading("Description", cx))).when(may_edit, |el| {
                let old = text.clone();
                el.child(on_gutter(26., 14.).child(icon_button("describe", "pencil-simple", "Edit description").size(26., 14.).on_click(cx.listener(move |this, _, window, cx| {
                    this.edit(Editing::Description, &old, window, cx)
                }))))
            }))
            .child(if text.trim().is_empty() {
                hint(if may_edit { "Say what this group is for." } else { "This group has no description." }, cx).into_any_element()
            } else {
                div().text_size(px(13.)).line_height(px(19.)).child(shown(&text, cx)).into_any_element()
            })
            .when_some(created, |el, c| el.child(hint(c, cx).pt(px(2.))))
            .into_any_element()
    }

    pub(super) fn media_strip(&self, jid: &str, cx: &mut Context<Self>) -> AnyElement {
        let page = Page::Media(jid.to_owned());
        let count = if self.media_count == 0 { String::new() } else { fmt::thousands(self.media_count) };
        col()
            .pt(px(12.))
            .child(
                line("media", "image", "Media and docs", count, false, cx)
                    .child(chevron(cx))
                    .on_click(cx.listener(move |this, _, window, cx| this.go(page.clone(), window, cx))),
            )
            .when(!self.strip.is_empty(), |el| {
                // Fewer than fit keep their size instead of growing.
                let (n, side) = tiles(self.width, STRIP_TILE);
                el.child(
                    row()
                        .px(px(GUTTER))
                        .pt(px(4.))
                        .pb(px(6.))
                        .gap(px(TILE_GAP))
                        .children(self.strip.iter().take(n).map(|m| div().flex_none().size(px(side)).child(self.tile(m, cx)))),
                )
            })
            .into_any_element()
    }

    fn settings_rows(&self, jid: &str, group: Option<&GroupInfo>, cx: &mut Context<Self>) -> AnyElement {
        let Some(chat) = self.chat.clone() else {
            return div().px(px(GUTTER)).py(px(8.)).child(hint("Write a first message to set up this chat.", cx)).into_any_element();
        };
        let hub = cx.hub();
        let now = now();
        let me = |s: &str| s.to_owned();
        let more = || chevron(cx);
        let muted = match chat.muted_until {
            i64::MAX => "Always".to_owned(),
            u if u > now => format!("Until {}", fmt::ahead(u, now, cx.settings().clock_24h).replacen("today at ", "", 1)),
            _ => "Off".to_owned(),
        };
        let seconds = group.map_or(chat.ephemeral, |g| g.ephemeral.max(chat.ephemeral));
        let timer = TIMERS.iter().find(|x| x.1 == seconds).map_or_else(|| fmt::span(seconds as i64), |x| x.0.to_owned());
        let may_time = group.is_none_or(may_edit);
        let myself = hub.read(cx).is_me(jid);
        let folders: Vec<String> = hub.read(cx).folders.iter().filter(|f| chat.folders.contains(&f.id)).map(|f| f.name.clone()).collect();
        let starred = if self.starred == 0 { String::new() } else { self.starred.to_string() };
        let page = Page::Starred(me(jid));
        let (j1, j2, j3, j4, j5, j6, j7, j8) = (me(jid), me(jid), me(jid), me(jid), me(jid), me(jid), me(jid), me(jid));
        let (fav, locked, alert) = (chat.favorite, chat.locked, chat.alert);
        col()
            .child(line("starred", "star", "Starred messages", starred, false, cx).child(more()).on_click(cx.listener(move |this, _, window, cx| this.go(page.clone(), window, cx))))
            .child(gap(cx))
            .when(!myself, |el| {
                el.child(line("alerts", "bell", "Notifications", alert_label(alert), false, cx).child(more()).on_click(move |e, window, cx| {
                    let mut menu = Menu::new();
                    for (rule, glyph) in [
                        (AlertRule::Default, "bell"),
                        (AlertRule::Always, "bell-fill"),
                        (AlertRule::MentionsOnly, "at"),
                        (AlertRule::Never, "bell-slash"),
                    ] {
                        let jid = j1.clone();
                        menu = menu.item(glyph, alert_label(rule), move |_, cx| cx.hub().update(cx, |h, cx| h.set_alert(&jid, rule, cx))).checked(rule == alert);
                    }
                    nav::menu(menu, at(e), window, cx)
                }))
                .child(line("mute", "bell-slash", "Mute", muted, false, cx).child(more()).on_click(move |_, window, cx| dialogs::mute(j2.clone(), window, cx)))
            })
            .when(may_time && chat.kind != ChatKind::Channel, |el| {
                el.child(line("timer", "timer", "Disappearing messages", timer, false, cx).child(more()).on_click(move |e, window, cx| {
                    let mut menu = Menu::new().label("New messages disappear after");
                    for (label, s) in TIMERS {
                        let chat = j3.clone();
                        menu = menu
                            .item(if s == 0 { "x" } else { "timer" }, label, move |_, cx| {
                                cx.hub().read(cx).send(Command::Ephemeral { chat: chat.clone(), seconds: s })
                            })
                            .checked(s == seconds);
                    }
                    nav::menu(menu, at(e), window, cx)
                }))
            })
            .child(gap(cx))
            .child(line("folders", "folder", "Folders", folders.join(", "), false, cx).child(more()).on_click(move |_, window, cx| dialogs::folders(Some(j4.clone()), window, cx)))
            .child(toggle("favorite", if fav { "heart-fill" } else { "heart" }, "Favourite", fav, cx, move |on, cx| {
                cx.hub().update(cx, |h, cx| h.set_favorite(&j5, on, cx))
            }))
            .child(toggle("lock", if locked { "lock-fill" } else { "lock" }, "Lock chat", locked, cx, move |on, cx| {
                cx.hub().update(cx, |h, cx| h.set_locked(&j6, on, cx))
            }))
            .child(line("look", "palette", "Chat look", if chat.appearance.is_some() { "Custom" } else { "Default" }, false, cx).child(more()).on_click(move |_, window, cx| extras::chat_look(j7.clone(), window, cx)))
            .child({
                let jid = j8.clone();
                line("stats", "chart-bar", "Statistics", "", false, cx).child(more()).on_click(move |_, window, cx| extras::stats(jid.clone(), window, cx))
            })
            .child(line("export", "export", "Export chat", "", false, cx).child(more()).on_click(move |_, window, cx| extras::export(j8.clone(), window, cx)))
            .into_any_element()
    }

    fn private_note(&self, cx: &mut Context<Self>) -> AnyElement {
        let typed = self.note.read(cx).value();
        let state = match () {
            _ if *typed != *self.noted => "Saving",
            _ if typed.trim().is_empty() => "",
            _ => "Saved",
        };
        col()
            .px(px(GUTTER))
            .py(px(4.))
            .gap(px(6.))
            .child(row().child(grow().child(heading("Private note", cx))).child(div().text_size(px(11.)).text_color(cx.look().t.text3).child(state)))
            .child(if cx.settings().discreet {
                hint("Hidden in discreet mode.", cx).into_any_element()
            } else {
                area(&self.note, 78., "Private note", cx).into_any_element()
            })
            .child(hint("Only you can see this. It stays on this computer.", cx))
            .into_any_element()
    }

    // ---- groups -----------------------------------------------------------------------------

    fn group_rows(&self, g: &GroupInfo, cx: &mut Context<Self>) -> AnyElement {
        let list = ordered(&g.members);
        let n = list.len();
        let admin = g.i_am_admin && !has_left(g);
        let jid = g.jid.clone();
        let (j1, j2, j3, j4, j5) = (jid.clone(), jid.clone(), jid.clone(), jid.clone(), jid);
        col()
            .child(
                row()
                    .px(px(GUTTER))
                    .h(px(30.))
                    .child(grow().child(heading(fmt::plural(n, "member"), cx)))
                    .when(n > FEW, |el| {
                        el.child(on_gutter(28., 16.).child(icon_button("find-member", "magnifying-glass", "Search members").size(28., 16.).on_click(cx.listener(|this, _, window, cx| this.show_members(window, cx)))))
                    }),
            )
            .when(may_edit(g), |el| {
                el.child(line("add", "user", "Add members", "", false, cx).child(icon("plus", 14., cx.look().t.text3)).on_click(move |_, window, cx| dialogs::add_members(j1.clone(), window, cx)))
            })
            .when(admin, |el| {
                el.child(line("invite", "link", "Copy invite link", "", false, cx).child(icon("copy", 14., cx.look().t.text3)).on_click(move |_, _, cx| {
                    cx.hub().read(cx).send(Command::InviteLink { group: j2.clone(), reset: false })
                }))
                .child(line("reset", "arrow-clockwise", "Reset invite link", "", false, cx).on_click(move |_, window, cx| {
                    let group = j3.clone();
                    nav::confirm(
                        "Reset the invite link?",
                        "The old link stops working for everybody who has it. The new one is copied.",
                        "Reset link",
                        move |_, cx| cx.hub().read(cx).send(Command::InviteLink { group: group.clone(), reset: true }),
                        window,
                        cx,
                    )
                }))
            })
            .child(div().h(px(4.)))
            .children(list.iter().take(FEW).map(|m| self.member(m, g, cx)))
            .when(n > FEW, |el| {
                el.child(line("all-members", "users", format!("Show all {n} members"), "", false, cx).child(chevron(cx)).on_click(cx.listener(|this, _, window, cx| this.show_members(window, cx))))
            })
            .when(admin, |el| {
                el.child(gap(cx))
                    .child(div().px(px(GUTTER)).pb(px(2.)).child(heading("Admin settings", cx)))
                    .child(toggle("announce", "megaphone", "Only admins can send", g.announce, cx, move |on, cx| change(&j4, GroupChange::Announce(on), cx)))
                    .child(toggle("locked", "pencil-simple", "Only admins can edit info", g.locked, cx, move |on, cx| change(&j5, GroupChange::Locked(on), cx)))
            })
            .into_any_element()
    }

    fn show_members(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.members = true;
        self.find.update(cx, |f, cx| {
            f.set_value("", window, cx);
            f.focus(window, cx)
        });
        cx.notify();
    }

    fn member(&self, m: &Member, g: &GroupInfo, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let picture = hub.read(cx).chat(&m.jid).and_then(|c| c.avatar.clone()).or_else(|| self.store(cx).contact(&m.jid).ok().flatten().and_then(|c| c.avatar));
        let name = if m.me { "You".to_owned() } else if m.name.is_empty() { phone_label(&m.jid) } else { m.name.clone() };
        let tag = if m.owner { "Owner" } else if m.admin { "Admin" } else { "" };
        let (group, who, admin, hover, ring) = (g.jid.clone(), m.clone(), g.i_am_admin && !has_left(g), t.hover, t.accent);
        let label: SharedString = name.clone().into();
        row()
            // By who it is: a new admin moves up, and the keyboard goes along.
            .id(SharedString::from(format!("member-{}", m.jid)))
            .h(px(46.))
            .mx(px(8.))
            .px(px(7.))
            .gap(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(gpui::transparent_black())
            .role(Role::Button)
            .aria_label(label)
            .child(avatar(&m.jid, &name, picture.as_deref(), 32.))
            .child(grow().text_size(px(13.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(&name, cx)))
            .when(!tag.is_empty(), |el| {
                el.child(
                    div()
                        .flex_none()
                        .px(px(7.))
                        .rounded(px(6.))
                        .bg(t.accent.opacity(0.14))
                        .text_color(t.accent_ink)
                        .text_size(px(11.))
                        .line_height(px(18.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(tag),
                )
            })
            .when(!m.me, |el| {
                let (g2, w2) = (group.clone(), who.clone());
                el.cursor_pointer()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(ring))
                    .hover(move |s| s.bg(hover))
                    .on_click(move |e: &ClickEvent, window, cx| nav::menu(member_menu(&group, &who, admin), at(e), window, cx))
                    .on_mouse_down(gpui::MouseButton::Right, move |e, window, cx| nav::menu(member_menu(&g2, &w2, admin), e.position, window, cx))
            })
            .into_any_element()
    }

    pub(super) fn member_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let jid = self.page.chat().to_owned();
        let Some(g) = cx.hub().read(cx).groups.get(&jid).cloned() else { return div().into_any_element() };
        let q = folded(&self.find.read(cx).value());
        let digits: String = q.chars().filter(char::is_ascii_digit).collect();
        let list: Vec<Member> = ordered(&g.members)
            .into_iter()
            .filter(|m| q.is_empty() || folded(&m.name).contains(&q) || (m.me && "you".starts_with(&q)) || (digits.len() > 2 && user_of(&m.jid).contains(&digits)))
            .collect();
        col()
            .flex_1()
            .min_h_0()
            .child(div().px(px(GUTTER)).pb(px(GAP)).child(field(&self.find, Some("magnifying-glass"), cx)))
            .child(if list.is_empty() {
                div().flex_1().child(empty("users", "Nobody found", "No member has this name or number.", cx)).into_any_element()
            } else {
                uniform_list(
                    "members",
                    list.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| range.map(|i| this.member(&list[i], &g, cx)).collect::<Vec<_>>()),
                )
                .flex_1()
                .pb(px(12.))
                .into_any_element()
            })
            .into_any_element()
    }

    // ---- the end ------------------------------------------------------------------------------

    fn last_rows(&self, jid: &str, name: &str, kind: ChatKind, cx: &mut Context<Self>) -> AnyElement {
        let hub = cx.hub();
        let h = hub.read(cx);
        let (blocked, myself) = (h.blocked.contains(jid), h.is_me(jid));
        let left = h.groups.get(jid).is_some_and(|g| has_left(g));
        let name = private(name, cx);
        let (j1, j2, j3, j4) = (jid.to_owned(), jid.to_owned(), jid.to_owned(), jid.to_owned());
        col()
            .when(kind == ChatKind::Direct && !myself, |el| {
                el.child(line("block", "prohibit", if blocked { "Unblock" } else { "Block" }, "", !blocked, cx).on_click(move |_, window, cx| {
                    let jid = j1.clone();
                    if blocked {
                        return cx.hub().read(cx).send(Command::Block { jid, on: false });
                    }
                    nav::confirm(
                        format!("Block {name}?"),
                        "They can no longer call you or send you messages. They are not told.",
                        "Block",
                        move |_, cx| cx.hub().read(cx).send(Command::Block { jid: jid.clone(), on: true }),
                        window,
                        cx,
                    )
                }))
            })
            .child(line("clear", "selection", "Clear messages", "", true, cx).on_click(move |_, window, cx| ask_clear(j2.clone(), window, cx)))
            .when(kind == ChatKind::Group && !left, |el| {
                el.child(line("leave", "sign-out", "Leave group", "", true, cx).on_click(move |_, window, cx| ask_leave(j4.clone(), window, cx)))
            })
            .when(kind != ChatKind::Group || left, |el| {
                let label = if left { "Delete group" } else { "Delete chat" };
                el.child(line("delete", "trash", label, "", true, cx).on_click(move |_, window, cx| ask_delete(j3.clone(), window, cx)))
            })
            .into_any_element()
    }
}

/// Leads further. The drawing ends 3 px before its box does; it is the drawing that is on the gutter.
pub(super) fn chevron(cx: &App) -> gpui::Svg {
    icon("caret-right", 13., cx.look().t.text3).mr(px(-3.))
}

/// Holds a small icon button at the end of a line, so that its glyph and not the button is on the gutter.
fn on_gutter(button: f32, glyph: f32) -> gpui::Div {
    div().flex_none().mr(px((glyph - button) / 2.))
}

/// A row with a switch; the whole row flips it.
fn toggle(id: &'static str, glyph: &str, label: &'static str, on: bool, cx: &App, set: impl Fn(bool, &mut App) + 'static) -> impl IntoElement {
    let set = std::rc::Rc::new(set);
    let by_switch = set.clone();
    line(id, glyph, label, "", false, cx)
        .tab_stop(false)
        .child(switch((id, 1usize), label, on, move |on, _, cx| by_switch(on, cx)))
        .on_click(move |_, _, cx| set(!on, cx))
}

fn member_menu(group: &str, m: &Member, admin: bool) -> Menu {
    let (chat, name) = (m.jid.clone(), m.name.clone());
    let number = phone_label(&m.jid);
    let with = |c: MemberChange| {
        let (group, jid) = (group.to_owned(), m.jid.clone());
        move |cx: &App| change(&group, GroupChange::Members(c, vec![jid.clone()]), cx)
    };
    let (promote, demote, remove) = (with(MemberChange::Promote), with(MemberChange::Demote), with(MemberChange::Remove));
    let (promote, demote, remove) = (std::rc::Rc::new(promote), std::rc::Rc::new(demote), std::rc::Rc::new(remove));
    let (n1, n2) = (name.clone(), name.clone());
    Menu::new()
        .item("chat-circle", format!("Message {}", name.split_whitespace().next().unwrap_or("them")), move |window, cx| nav::open_chat(chat.clone(), window, cx))
        .item("copy", "Copy number", move |window, cx| nav::copy(number.clone(), "Number", window, cx))
        // WhatsApp never lets anybody demote or remove the one who made the group.
        .when(admin && !m.owner, |menu| {
            menu.line()
                .when(!m.admin, |menu| {
                    menu.item("crown", "Make admin", move |window, cx| {
                        let promote = promote.clone();
                        nav::propose(format!("Make {n1} an admin?"), "Admins can change the group and add or remove people.", "Make admin", move |_, cx| promote(cx), window, cx)
                    })
                })
                .when(m.admin, |menu| menu.item("crown", "Dismiss as admin", move |_, cx| demote(cx)))
                .item("x", "Remove from group", move |window, cx| {
                    let remove = remove.clone();
                    nav::confirm(format!("Remove {n2}?"), "They can no longer read or write in this group.", "Remove", move |_, cx| remove(cx), window, cx)
                })
                .danger()
        })
}

fn choose_photo(group: String, window: &mut Window, cx: &mut App) {
    let asked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose photo".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            cx.update(|window, cx| {
                let picture = path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["jpg", "jpeg", "png", "webp"].contains(&e.to_lowercase().as_str()));
                if picture {
                    change(&group, GroupChange::Photo(path), cx)
                } else {
                    nav::toast(nav::Toast::error("Choose a JPEG, PNG or WebP picture."), window, cx)
                }
            })
            .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_me_then_admins_then_by_name() {
        let m = |name: &str, admin, owner, me| Member { jid: name.into(), name: name.into(), admin, owner, me };
        let list = [m("zoe", false, false, false), m("Bram", true, false, false), m("Me", false, false, true), m("Olga", true, true, false), m("Ada", false, false, false)];
        assert_eq!(ordered(&list).iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Me", "Olga", "Bram", "Ada", "zoe"]);
    }
}
