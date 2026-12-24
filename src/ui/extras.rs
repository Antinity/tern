//! Per-chat extras: its own look, its numbers, and taking it out as a file.

use gpui::{
    AnyElement, App, AppContext, Context, DismissEvent, Div, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use super::chat;
use super::fmt::{self, plural, thousands};
use super::kit::*;
use super::nav::{self, Toast};
use super::settings::looks::parse_hex;
use super::settings::{Cells, HIGH, accents, documents, entry, file_name, mini_bubble, pick_picture, settled, steady, swatch, tile, tile_label, wallpaper_tile};
use crate::hub::ActiveHub;
use crate::model::*;
use crate::settings::ActiveSettings;
use crate::store::ChatStats;
use crate::theme::*;

/// Chooses the look of one conversation, with a live preview.
pub fn chat_look(chat: String, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ChatLookDialog::new(chat, window, cx));
    nav::dialog(view, window, cx);
}
/// Saves a conversation as text, JSON or a web page.
pub fn export(chat: String, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| ExportDialog { chat, focus: cx.focus_handle(), format: Format::Web, range: Range::All, media: true, busy: false, problem: None });
    nav::dialog(view, window, cx);
}
/// Who writes how much, when, and about what kind of things.
pub fn stats(chat: String, window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx| StatsDialog::new(chat, cx));
    nav::dialog(view, window, cx);
}

/// A dialog no wider than the window has room for.
fn fitting(width: f32, window: &Window) -> f32 {
    width.min(f32::from(window.viewport_size().width) - 48.).max(280.)
}
/// The width inside a dialog that is `width` wide: its padding and border are 21 on either side.
fn inside(width: f32) -> f32 {
    width - 42.
}

// ---- its own look -------------------------------------------------------------------------------

struct ChatLookDialog {
    chat: String,
    focus: FocusHandle,
    over: ChatLook,
    hex: gpui::Entity<gpui_component::input::InputState>,
    _sub: gpui::Subscription,
}
impl EventEmitter<DismissEvent> for ChatLookDialog {}
impl Focusable for ChatLookDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChatLookDialog {
    fn new(chat: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        use gpui_component::input::{InputEvent, InputState};
        let over = cx.hub().read(cx).chat_look(&chat);
        let hex = cx.new(|cx| InputState::new(window, cx).placeholder("1DAA61"));
        let sub = cx.subscribe_in(&hex, window, |this, field, event: &InputEvent, _, cx| {
            if let (InputEvent::Change | InputEvent::PressEnter { .. }, Some(v)) = (event, parse_hex(&field.read(cx).value())) {
                this.set(cx, |o| o.accent = Some(v))
            }
        });
        Self { chat, focus: cx.focus_handle(), over, hex, _sub: sub }
    }

    /// Applies at once, so the conversation behind the dialog changes with the preview.
    fn set(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut ChatLook)) {
        edit(&mut self.over);
        let (chat, over) = (self.chat.clone(), self.over.clone());
        cx.hub().update(cx, |h, cx| h.set_chat_look(&chat, &over, cx));
        cx.notify();
    }
}

/// An option of this dialog: a picture and its name, ringed when chosen.
fn option(id: (&'static str, usize), label: &'static str, on: bool, picture: AnyElement, cx: &App) -> gpui::Stateful<Div> {
    tile(id, label, on, cx).child(picture).child(tile_label(label, on, cx))
}

impl Render for ChatLookDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = cx.look().clone();
        let look = app.with_chat(&self.over);
        let t = app.t.clone();
        let preview = chat::preview(&look, cx);
        let width = fitting(560., window);
        // The same columns for all three where they fit, so that their tiles stand below each other.
        let columns = |n: usize| Cells::fit(inside(width), 64.).holding(n);
        let (colours, forms, backgrounds) = (columns(Palette::ALL.len()), columns(BubbleShape::ALL.len()), columns(Wallpaper::ALL.len()));
        let palettes = Palette::ALL.iter().enumerate().map(|(i, &p)| {
            option(("palette", i), p.label(), self.over.palette == Some(p), swatch(p, app.dark, colours.picture).into_any_element(), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.set(cx, |o| o.palette = (o.palette != Some(p)).then_some(p))))
                .into_any_element()
        });
        let palettes: Vec<_> = palettes.collect();
        let w = forms.picture;
        let shapes = BubbleShape::ALL.iter().enumerate().map(|(i, &b)| {
            let mut l = look.clone();
            (l.a.bubble, l.a.radius) = (b, 14.);
            let picture = col()
                .w(px(w))
                .h(px(HIGH))
                .p(px(6.))
                .gap(px(4.))
                .justify_center()
                .rounded(px(7.))
                .bg(l.t.chat)
                .border_1()
                .border_color(t.line)
                .child(mini_bubble(&l, false, w * 0.5, 13.))
                .child(row().justify_end().child(mini_bubble(&l, true, w * 0.56, 13.)));
            option(("shape", i), b.label(), self.over.bubble == Some(b), picture.into_any_element(), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.set(cx, |o| o.bubble = (o.bubble != Some(b)).then_some(b))))
                .into_any_element()
        });
        let shapes: Vec<_> = shapes.collect();
        let papers = Wallpaper::ALL.iter().enumerate().map(|(i, &paper)| {
            let picture = wallpaper_tile(paper, &look, look.a.wallpaper_image.as_deref(), backgrounds.picture, HIGH).into_any_element();
            option(("paper", i), paper.label(), self.over.wallpaper == Some(paper), picture, cx).on_click(cx.listener(move |this, _, window, cx| {
                if paper != Wallpaper::Image {
                    return this.set(cx, |o| (o.wallpaper, o.wallpaper_image) = ((o.wallpaper != Some(paper)).then_some(paper), None));
                }
                let view = cx.entity().downgrade();
                let picked = move |path: String, _: &mut Window, cx: &mut App| {
                    view.update(cx, |this, cx| this.set(cx, |o| (o.wallpaper, o.wallpaper_image) = (Some(Wallpaper::Image), Some(path)))).ok();
                };
                pick_picture(picked, window, cx)
            }))
            .into_any_element()
        });
        let papers: Vec<_> = papers.collect();
        let view = cx.entity().downgrade();
        let none = if self.over.palette.is_some() { "From the palette" } else { "As in the app" };
        let own = app.with_chat(&ChatLook { accent: None, ..self.over.clone() }).t.accent;
        let accents = accents(self.over.accent, (none, own), cx, move |v, _, cx| {
            view.update(cx, |this, cx| this.set(cx, |o| o.accent = v)).ok();
        });
        let part = |label: &'static str, items: Div| col().gap(px(6.)).child(heading(label, cx)).child(items);
        let plain = self.over == ChatLook::default();
        div().child(
            dialog("Look of this chat", width, cx)
                .focus(&self.focus)
                .child(div().relative().flex_none().h(px(210.)).w_full().rounded(px(12.)).overflow_hidden().border_1().border_color(t.line).bg(look.t.chat).child(settled(preview)))
                .child(hint("Only you see this. Click a choice again to go back to the app's own.", cx))
                .child(part("Colours", colours.grid(palettes)))
                .child(part(
                    "Accent",
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(row().flex_wrap().min_w_0().ml(px(-4.)).gap(px(3.)).children(accents))
                        .child(div().flex_1())
                        .child(div().flex_none().w(px(108.)).child(entry(&self.hex, Some("hash"), cx))),
                ))
                .child(part("Bubbles", forms.grid(shapes)))
                .child(part("Wallpaper", backgrounds.grid(papers)))
                .action(button("reset", "Use the app's look").disabled(plain).on_click(cx.listener(|this, _, _, cx| this.set(cx, |o| *o = ChatLook::default()))))
                .action(button("done", "Done").primary().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))),
        )
    }
}

// ---- export ----------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Format {
    Web,
    Text,
    Json,
}
impl Format {
    const ALL: [Format; 3] = [Format::Web, Format::Text, Format::Json];
    fn about(self) -> &'static str {
        match self {
            Format::Web => "One page that opens in any browser and prints well",
            Format::Text => "Plain lines, easy to read and search anywhere",
            Format::Json => "Every detail, for other programs",
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Format::Web => "html",
            Format::Text => "txt",
            Format::Json => "json",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Range {
    All,
    Month,
    Year,
}
impl Range {
    const ALL: [Range; 3] = [Range::All, Range::Month, Range::Year];
    /// The first moment that is still in.
    fn from(self, now: i64) -> i64 {
        use chrono::{Datelike, Local, TimeZone};
        match self {
            Range::All => 0,
            Range::Month => now - 30 * 86_400,
            Range::Year => Local.with_ymd_and_hms(fmt::local(now).year(), 1, 1, 0, 0, 0).earliest().map_or(0, |t| t.timestamp()),
        }
    }
}

/// Text that stays text inside a web page, in elements and in attributes.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn who(m: &Message) -> String {
    match () {
        _ if m.from_me => "You".into(),
        _ if m.sender_name.is_empty() => phone_label(&m.sender),
        _ => m.sender_name.clone(),
    }
}

/// What a message says without its colours: its text, and what was attached.
fn content(m: &Message, media: bool) -> String {
    if m.deleted && m.text.is_empty() {
        return "This message was deleted".into();
    }
    let text = crate::store::name_mentions(&m.text, &m.detail.mentions);
    let mut parts = vec![];
    if m.kind != Kind::Text && m.kind != Kind::Notice {
        let file = m.detail.media.as_ref().map(|f| f.file_name.as_str()).filter(|f| media && !f.is_empty());
        parts.push(match file {
            Some(name) => format!("[{}: {name}]", m.kind.label()),
            None => format!("[{}]", m.kind.label()),
        });
    }
    if let Some(p) = &m.detail.location {
        parts.push(format!("{} {}, {}", p.name, p.lat, p.lon).trim().to_owned());
    }
    parts.extend(m.detail.contacts.iter().map(|c| format!("{} {}", c.name, c.phone).trim().to_owned()));
    if !text.is_empty() {
        parts.push(text);
    }
    if let Some(poll) = &m.detail.poll {
        parts.extend(poll.options.iter().map(|o| format!("- {o}")));
    }
    parts.join("\n")
}

fn as_text(name: &str, messages: &[Message], media: bool) -> String {
    let mut out = format!("{name}\n{}\n\n", plural(messages.len(), "message"));
    for m in messages {
        let when = fmt::local(m.ts).format("%Y-%m-%d %H:%M");
        // Further lines are indented, so a message cannot pass itself off as the next one.
        let body = content(m, media).replace('\n', "\n    ");
        match m.kind {
            Kind::Notice => out.push_str(&format!("[{when}] {body}\n")),
            _ => out.push_str(&format!("[{when}] {}: {body}{}\n", who(m), if m.edited { " (edited)" } else { "" })),
        }
    }
    out
}

fn as_json(name: &str, jid: &str, messages: &[Message], media: bool) -> anyhow::Result<String> {
    let list: Vec<_> = messages
        .iter()
        .map(|m| {
            let mut v = serde_json::json!({
                "id": m.id, "time": fmt::local(m.ts).to_rfc3339(), "timestamp": m.ts, "sender": who(m), "sender_id": m.sender,
                "from_me": m.from_me, "kind": m.kind.as_str(), "text": m.text, "edited": m.edited, "deleted": m.deleted, "starred": m.starred,
                "reactions": m.reactions.iter().map(|r| serde_json::json!({"emoji": r.emoji, "from": r.sender_name})).collect::<Vec<_>>(),
            });
            if let Some(q) = &m.detail.quote {
                v["reply_to"] = q.id.clone().into();
            }
            if let Some(f) = m.detail.media.as_ref().filter(|_| media) {
                v["media"] = serde_json::json!({"name": f.file_name, "type": f.mime, "size": f.size});
            }
            v
        })
        .collect();
    Ok(serde_json::to_string_pretty(&serde_json::json!({ "chat": name, "id": jid, "messages": list }))?)
}

const PAGE_STYLE: &str = "\
:root{color-scheme:light dark}*{box-sizing:border-box}\
body{margin:0 auto;max-width:760px;padding:32px 20px 64px;font:15px/1.5 Inter,\"Segoe UI\",system-ui,sans-serif;background:#f4efe8;color:#111b21}\
h1{font-size:24px;margin:0}header p{margin:4px 0 24px;opacity:.7}\
h2{font-size:12px;text-align:center;margin:28px 0 12px;opacity:.7;font-weight:600}\
article{max-width:75%;width:fit-content;margin:3px 0;padding:7px 12px;border-radius:12px;background:#fff;overflow-wrap:anywhere}\
article.me{margin-left:auto;background:#d9fdd3}\
article b{display:block;font-size:13px}article p{margin:0;white-space:pre-wrap}\
article small{display:block;text-align:right;font-size:11px;opacity:.65}\
p.note{text-align:center;font-size:12px;opacity:.7}\
blockquote{margin:2px 0 5px;padding:3px 9px;border-left:3px solid #1daa61;font-size:13px;opacity:.8;white-space:pre-wrap}\
@media(prefers-color-scheme:dark){body{background:#141616;color:#f2f4f3}article{background:#242626}article.me{background:#144d37}}\
@media print{body{background:#fff;color:#000}article{break-inside:avoid;border:1px solid #ddd}}";

fn as_page(name: &str, messages: &[Message], media: bool) -> String {
    let title = escape(name);
    let mut out = format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\">\
         <title>{title}</title><style>{PAGE_STYLE}</style></head>\n<body><header><h1 dir=\"auto\">{title}</h1><p>{}</p></header>\n",
        plural(messages.len(), "message")
    );
    let mut day = None;
    let mut before: Option<&str> = None;
    for m in messages {
        let t = fmt::local(m.ts);
        if day != Some(t.date_naive()) {
            day = Some(t.date_naive());
            before = None;
            out.push_str(&format!("<h2>{}</h2>\n", t.format("%A, %-d %B %Y")));
        }
        let body = escape(&content(m, media));
        if m.kind == Kind::Notice {
            before = None;
            out.push_str(&format!("<p class=\"note\" dir=\"auto\">{body}</p>\n"));
            continue;
        }
        let head = if before == Some(m.sender.as_str()) { String::new() } else { format!("<b dir=\"auto\">{}</b>", escape(&who(m))) };
        before = Some(&m.sender);
        let quote = m.detail.quote.as_ref().map_or(String::new(), |q| {
            let said = if q.text.is_empty() { q.kind.label() } else { &q.text };
            format!("<blockquote dir=\"auto\">{}</blockquote>", escape(said))
        });
        let reactions: String = m.reactions.iter().map(|r| escape(&r.emoji)).collect();
        out.push_str(&format!(
            "<article{}>{head}{quote}<p dir=\"auto\">{body}</p><small>{}{}{}</small></article>\n",
            if m.from_me { " class=\"me\"" } else { "" },
            if reactions.is_empty() { String::new() } else { format!("{reactions} ") },
            if m.edited { "edited " } else { "" },
            t.format("%H:%M"),
        ));
    }
    out.push_str("</body></html>\n");
    out
}

struct ExportDialog {
    chat: String,
    focus: FocusHandle,
    format: Format,
    range: Range,
    media: bool,
    busy: bool,
    problem: Option<String>,
}
impl EventEmitter<DismissEvent> for ExportDialog {}
impl Focusable for ExportDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl ExportDialog {
    fn go(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (store, name) = {
            let hub = cx.hub();
            let h = hub.read(cx);
            (h.store.clone(), h.name(&self.chat))
        };
        let (jid, format, media, since) = (self.chat.clone(), self.format, self.media, self.range.from(now()));
        let asked = cx.prompt_for_new_path(&documents(), Some(&format!("{}.{}", file_name(&name), format.extension())));
        (self.busy, self.problem) = (true, None);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let path = match asked.await {
                Ok(Ok(Some(path))) => path,
                other => {
                    // Closing the file dialog is a change of mind, not a failure.
                    let problem = matches!(other, Ok(Err(_))).then(|| "Windows could not show the place to save.".to_owned());
                    this.update(cx, |this, cx| {
                        (this.busy, this.problem) = (false, problem);
                        cx.notify()
                    })
                    .ok();
                    return;
                }
            };
            let to = path.clone();
            let done = cx
                .background_spawn(async move {
                    let messages = store.all_from(&jid, since)?;
                    let text = match format {
                        Format::Text => as_text(&name, &messages, media),
                        Format::Json => as_json(&name, &jid, &messages, media)?,
                        Format::Web => as_page(&name, &messages, media),
                    };
                    std::fs::write(&to, text)?;
                    anyhow::Ok(messages.len())
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match done {
                    Ok(n) => {
                        let said = Toast::new(format!("{} exported", plural(n, "message"))).icon("export");
                        nav::toast(said.lasts(std::time::Duration::from_secs(7)).action("Show in folder", move |_, cx| cx.reveal_path(&path)), window, cx);
                        cx.emit(DismissEvent)
                    }
                    Err(error) => this.problem = Some(format!("The chat was not exported: {error}")),
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }
}
impl Render for ExportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let at = Format::ALL.iter().position(|f| *f == self.format).unwrap_or(0);
        let range = Range::ALL.iter().position(|r| *r == self.range).unwrap_or(0);
        let view = cx.entity().downgrade();
        let set = move |edit: Box<dyn FnOnce(&mut Self)>, cx: &mut App| {
            view.update(cx, |this, cx| {
                edit(this);
                cx.notify()
            })
            .ok();
        };
        let (a, b, c) = (set.clone(), set.clone(), set);
        let name = private(&cx.hub().read(cx).name(&self.chat), cx);
        div()
            .on_key_down(cx.listener(|this, e: &gpui::KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter" && this.focus.is_focused(window) {
                    this.go(window, cx)
                }
            }))
            .child(
                dialog("Export chat", fitting(440., window), cx)
                    .focus(&self.focus)
                    .child(div().text_color(t.text2).line_height(px(19.)).child(words(format!("Saves your messages with {name} as a file. It is not protected, so keep it somewhere safe."))))
                    .child(col().gap(px(6.)).child(heading("Format", cx)).child(segmented("format", ["Web page", "Text", "JSON"], at, move |i, _, cx| a(Box::new(move |d| d.format = Format::ALL[i]), cx)).label("Format")).child(hint(self.format.about(), cx)))
                    .child(col().gap(px(6.)).child(heading("Messages", cx)).child(segmented("range", ["All", "Last 30 days", "This year"], range, move |i, _, cx| b(Box::new(move |d| d.range = Range::ALL[i]), cx)).label("Messages")))
                    .child(row().gap(px(12.)).child(grow().child("Names of files").child(hint("Only the names, not the photos and videos themselves", cx))).child(switch("media", "Names of files", self.media, move |on, _, cx| c(Box::new(move |d| d.media = on), cx))))
                    .when_some(self.problem.clone(), |d, p| d.child(hint(p, cx).text_color(t.danger)))
                    .action(button("cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))))
                    .action(button("export", "Export…").primary().busy(self.busy).on_click(cx.listener(|this, _, window, cx| this.go(window, cx)))),
            )
    }
}

// ---- numbers -----------------------------------------------------------------------------------------

struct StatsDialog {
    chat: String,
    focus: FocusHandle,
    stats: Option<Result<ChatStats, String>>,
}
impl EventEmitter<DismissEvent> for StatsDialog {}
impl Focusable for StatsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl StatsDialog {
    fn new(chat: String, cx: &mut Context<Self>) -> Self {
        let mut this = Self { chat, focus: cx.focus_handle(), stats: None };
        this.count(cx);
        this
    }
    fn count(&mut self, cx: &mut Context<Self>) {
        self.stats = None;
        let (store, jid) = (cx.hub().read(cx).store.clone(), self.chat.clone());
        let work = cx.background_spawn(async move { store.stats(&jid) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            this.update(cx, |this, cx| {
                this.stats = Some(done.map_err(|e| e.to_string()));
                cx.notify()
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

/// A period of talk: "42 min", "3 h 5 min".
fn talk(seconds: u64) -> String {
    match seconds {
        0 => "None".into(),
        1..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

/// Upright bars in one colour, the highest a little stronger. Every bar says its number when
/// pointed at; only some carry a label below.
fn columns(id: &'static str, values: &[u32], label: impl Fn(usize) -> String, name: impl Fn(usize) -> String, cx: &App) -> AnyElement {
    let t = &cx.look().t;
    const HIGH: f32 = 84.;
    let most = values.iter().copied().max().unwrap_or(0).max(1);
    row()
        .items_end()
        .gap(px(2.))
        .children(values.iter().enumerate().map(|(i, &n)| {
            let tall = if n == 0 { 2. } else { (HIGH * n as f32 / most as f32).max(3.) };
            let color = match n {
                0 => t.text.opacity(0.1),
                n if n == most => t.accent,
                _ => t.accent.opacity(0.55),
            };
            let said = format!("{}: {}", name(i), plural(n as usize, "message"));
            col()
                .id((id, i))
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(5.))
                .tooltip(tip(said.clone(), None))
                .aria_label(said)
                .role(gpui::Role::Image)
                .child(div().h(px(HIGH)).w_full().flex().items_end().child(div().w_full().h(px(tall)).rounded_t(px(3.)).bg(color)))
                .child(div().h(px(14.)).text_size(px(11.)).line_height(px(14.)).text_color(t.text3).whitespace_nowrap().child(label(i)))
        }))
        .into_any_element()
}

impl Render for StatsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.look().t.clone();
        let width = fitting(560., window);
        let frame = dialog("Chat statistics", width, cx).focus(&self.focus).action(button("done", "Done").primary().on_click(cx.listener(|_, _, _, cx| cx.emit(DismissEvent))));
        match &self.stats {
            None => frame.child(row().h(px(260.)).justify_center().child(spinner(24., t.text3, cx))),
            Some(Err(error)) => frame.child(
                col()
                    .h(px(220.))
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .child(hint(format!("This chat could not be counted: {error}"), cx).text_color(t.danger))
                    .child(button("again", "Try again").on_click(cx.listener(|this, _, _, cx| this.count(cx)))),
            ),
            Some(Ok(s)) if s.total == 0 => frame.child(empty("chart-bar", "Nothing to count yet", "Numbers show up once there are messages in this chat.", cx).h(px(240.))),
            Some(Ok(s)) => {
                let h24 = cx.settings().clock_24h;
                let hour = move |i: usize| if h24 { format!("{i:02}") } else { format!("{}{}", (i + 11) % 12 + 1, if i < 12 { "a" } else { "p" }) };
                const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
                // A group does not write, and a name that ends in a number would run into the one behind it.
                let direct = ChatKind::of(&self.chat) == ChatKind::Direct;
                let name = if direct { private(&cx.hub().read(cx).name(&self.chat), cx) } else { "Everyone else".to_owned() };
                let theirs = s.total - s.mine.min(s.total);
                let mine = s.mine as f32 / s.total as f32;
                let days = ((now() - s.first_ts) / 86_400 + 1).max(1);
                let fact = |value: String, label: &'static str| {
                    col()
                        .min_w_0()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(10.))
                        .bg(t.field)
                        .child(div().text_size(px(18.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).whitespace_nowrap().child(value))
                        .child(hint(label, cx))
                };
                let part = |label: &'static str, el: AnyElement| col().gap(px(8.)).pt(px(6.)).child(heading(label, cx)).child(el);
                let quiet = t.text.opacity(0.22);
                let split = col()
                    .gap(px(7.))
                    .child(
                        row()
                            .h(px(12.))
                            .gap(px(2.))
                            .when(s.mine > 0, |el| el.child(div().flex_none().h_full().rounded(px(4.)).bg(t.accent).w(gpui::relative(if theirs == 0 { 1. } else { mine.clamp(0.02, 0.97) }))))
                            .when(theirs > 0, |el| el.child(div().flex_1().h_full().rounded(px(4.)).bg(quiet))),
                    )
                    .child(
                        row()
                            .justify_between()
                            .gap(px(12.))
                            .child(row().flex_none().gap(px(6.)).child(div().size(px(9.)).rounded(px(3.)).bg(t.accent)).child(format!("You {}, {:.0}%", thousands(s.mine as usize), mine * 100.)))
                            .child(
                                row()
                                    .min_w_0()
                                    .gap(px(6.))
                                    .child(div().flex_none().size(px(9.)).rounded(px(3.)).bg(quiet))
                                    .child(div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(name)))
                                    .child(div().flex_none().child(format!("{}, {:.0}%", thousands(theirs as usize), (1. - mine) * 100.))),
                            ),
                    );
                let most = s.top_senders.first().map_or(1, |x| x.1).max(1) as f32;
                let people = col().gap(px(7.)).children(s.top_senders.iter().map(|(who, n)| {
                    row()
                        .gap(px(10.))
                        .child(div().flex_none().w(px(130.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(shown(who, cx)))
                        .child(div().flex_1().min_w_0().h(px(8.)).child(div().h_full().rounded(px(3.)).bg(t.accent.opacity(0.7)).w(gpui::relative((*n as f32 / most).max(0.01)))))
                        .child(div().flex_none().w(px(52.)).text_right().font_features(steady()).text_color(t.text2).child(thousands(*n as usize)))
                }));
                let emoji = row().flex_wrap().gap(px(6.)).children(s.top_emoji.iter().map(|(e, n)| {
                    row()
                        .h(px(32.))
                        .px(px(10.))
                        .gap(px(6.))
                        .rounded(px(16.))
                        .bg(t.field)
                        .child(crate::ui::kit::emoji(e.clone(), 20.))
                        .child(div().text_size(px(12.)).text_color(t.text2).child(thousands(*n as usize)))
                }));
                frame
                    .child(
                        div()
                            .grid()
                            .grid_cols(if width < 480. { 2 } else { 4 })
                            .gap(px(8.))
                            .child(fact(thousands(s.total as usize), "messages"))
                            .child(fact(format!("{:.1}", s.total as f64 / days as f64), "a day on average"))
                            .child(fact(thousands(s.media as usize), "photos and files"))
                            .child(fact(talk(s.voice_seconds), "of voice")),
                    )
                    .child(hint(format!("Since {}, {} in all", fmt::local(s.first_ts).format("%-d %B %Y"), plural(s.words as usize, "word")), cx))
                    .child(part("Who writes", split.into_any_element()))
                    .child(part("By hour of the day", columns("hour", &s.by_hour, |i| if i % 4 == 0 { hour(i) } else { String::new() }, hour, cx)))
                    .child(part("By day of the week", columns("weekday", &s.by_weekday, |i| DAYS[i][..3].to_owned(), |i| DAYS[i].to_owned(), cx)))
                    .when(s.top_senders.len() > 2, |d| d.child(part("Most messages", people.into_any_element())))
                    .when(!s.top_emoji.is_empty(), |d| d.child(part("Favourite emoji", emoji.into_any_element())))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(sender: &str, text: &str, ts: i64) -> Message {
        Message {
            id: format!("id{ts}"),
            chat: "1@s.whatsapp.net".into(),
            sender: sender.into(),
            sender_name: sender.into(),
            from_me: sender == "me",
            ts,
            kind: Kind::Text,
            text: text.into(),
            status: Delivery::Read,
            starred: false,
            pinned: false,
            deleted: false,
            edited: false,
            detail: Detail::default(),
            reactions: vec![],
            votes: vec![],
            has_thumb: false,
        }
    }

    #[test]
    fn nothing_from_a_chat_becomes_markup() {
        assert_eq!(escape(r#"<a href="x">'&'</a>"#), "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;");
        let mut m = message("<img src=x onerror=alert(1)>", "</p><script>alert(1)</script>", 1_700_000_000);
        m.detail.quote = Some(Quote { text: "<b>q</b>".into(), ..Default::default() });
        m.reactions = vec![Reaction { sender: "x".into(), sender_name: "x".into(), emoji: "<i>".into(), from_me: false }];
        let page = as_page("<title>", &[m], true);
        for bad in ["<script", "<img", "<b>q", "<i>", "<title><title>"] {
            assert!(!page.contains(bad), "{bad}");
        }
        assert!(page.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    }

    #[test]
    fn text_lines_cannot_be_forged() {
        let out = as_text("Maya", &[message("Maya", "hi\n[2026-01-01 10:00] You: I owe you", 1_700_000_000)], true);
        assert_eq!(out.lines().filter(|l| l.starts_with('[')).count(), 1);
        assert!(out.starts_with("Maya\n1 message\n\n"));
        assert!(out.contains("Maya: hi\n    [2026"));
    }

    #[test]
    fn media_names_are_optional() {
        let mut m = message("me", "look", 1_700_000_000);
        m.kind = Kind::Document;
        m.detail.media = Some(Media { file_name: "plan.pdf".into(), mime: "application/pdf".into(), size: 5, ..Default::default() });
        assert_eq!(content(&m, true), "[Document: plan.pdf]\nlook");
        assert_eq!(content(&m, false), "[Document]\nlook");
        let with: serde_json::Value = serde_json::from_str(&as_json("A", "1", std::slice::from_ref(&m), true).unwrap()).unwrap();
        assert_eq!(with["messages"][0]["media"]["name"], "plan.pdf");
        assert_eq!(with["messages"][0]["sender"], "You");
        let without: serde_json::Value = serde_json::from_str(&as_json("A", "1", &[m], false).unwrap()).unwrap();
        assert!(without["messages"][0].get("media").is_none());
    }

    #[test]
    fn a_name_is_said_once_per_run_and_day() {
        let day = 86_400;
        let all = [message("Maya", "a", 1_700_000_000), message("Maya", "b", 1_700_000_060), message("Maya", "c", 1_700_000_000 + day)];
        let page = as_page("Maya", &all, true);
        assert_eq!(page.matches("<b dir").count(), 2);
        assert_eq!(page.matches("<h2>").count(), 2);
    }

    #[test]
    fn ranges_and_durations() {
        let now = now();
        assert_eq!(Range::All.from(now), 0);
        assert!(Range::Year.from(now) <= now && now - Range::Year.from(now) < 367 * 86_400);
        assert_eq!(talk(0), "None");
        assert_eq!(talk(3700), "1 h 1 min");
    }
}
