//! What Tern keeps on this computer, and letting go of it.

use std::cell::Cell;
use std::path::Path;

use gpui::{AnyElement, App, AppContext, Context, IntoElement, ParentElement, Styled, Window, div, prelude::FluentBuilder, px};

use super::{SettingsPane, chooser, tell_backend};
use crate::hub::{ActiveHub, HubEvent};
use crate::model::*;
use crate::settings::{ActiveSettings, RemoveAfter, change};
use crate::store::Store;
use crate::theme::ActiveLook;
use crate::ui::fmt::{moment, plural};
use crate::ui::kit::*;
use crate::ui::nav::{self, Toast};
use crate::wa::tidy::{self, Tidied};

#[derive(Default)]
pub struct Usage {
    /// `None` until the first count is done.
    chats: Option<Vec<(String, u64, u32)>>,
    archive: u64,
    /// The last round of removing old files.
    tidied: Option<Tidied>,
    /// The chat being cleared; an empty name stands for all of them.
    clearing: Option<String>,
    error: Option<String>,
}

/// Rows shown before "and more"; beyond this the bars say nothing.
const ROWS: usize = 40;

/// One row of the list: the chats it stands for and what their files take.
#[derive(Debug, PartialEq)]
struct Pile {
    chats: Vec<String>,
    size: u64,
    files: u32,
    locked: bool,
}
/// Chats behind the passcode share a row, so that nothing here says who they are with.
fn piles(all: &[(String, u64, u32)], locked: impl Fn(&str) -> bool) -> Vec<Pile> {
    let mut out: Vec<Pile> = vec![];
    for (chat, size, files) in all {
        let hidden = locked(chat);
        match out.iter_mut().find(|p| hidden && p.locked) {
            Some(p) => {
                p.chats.push(chat.clone());
                p.size += size;
                p.files += files;
            }
            None => out.push(Pile { chats: vec![chat.clone()], size: *size, files: *files, locked: hidden }),
        }
    }
    out.sort_by_key(|p| std::cmp::Reverse(p.size));
    out
}

/// The archive with the two files SQLite keeps beside it.
fn archive_size(root: &Path) -> u64 {
    ["archive.db", "archive.db-wal", "archive.db-shm"].iter().filter_map(|f| std::fs::metadata(root.join(f)).ok()).map(|m| m.len()).sum()
}

/// Whether Tern put this file there: a photo you sent stays where you took it from.
fn is_ours(path: &Path, root: &Path) -> bool {
    path.starts_with(root) && !path.components().any(|c| c == std::path::Component::ParentDir)
}

/// Deletes the files of a chat, or of all. Returns how many are gone and how many were in use.
fn free(store: &Store, chat: Option<&str>, root: &Path) -> anyhow::Result<(usize, usize)> {
    let (gone, busy) = (Cell::new(0), Cell::new(0));
    store.release_media(chat, |path| {
        let path = Path::new(path);
        if !is_ours(path, root) {
            return false;
        }
        match std::fs::remove_file(path) {
            Ok(()) => gone.set(gone.get() + 1),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {
                busy.set(busy.get() + 1);
                return false;
            }
        }
        true
    })?;
    Ok((gone.get(), busy.get()))
}

/// What the last round came to, in a sentence.
fn round(last: Option<&Tidied>, now: i64, h24: bool) -> String {
    let Some(last) = last else { return "The first time is in a moment, and then once a day.".into() };
    let when = moment(last.at, now, h24).replacen("Today", "today", 1).replacen("Yesterday", "yesterday", 1);
    match last.files {
        0 => format!("Last looked through {when}. There was nothing to remove."),
        n => format!("Last time, {when}: {} removed, {} free again.", plural(n as usize, "file"), human_size(last.bytes)),
    }
}

impl SettingsPane {
    /// Counts again when old files have been removed since.
    pub(super) fn follow_rounds(&mut self, cx: &mut Context<Self>) {
        if self.section == super::Section::Storage && tidy::last(&cx.hub().read(cx).store) != self.storage.tidied {
            self.measure(cx)
        }
    }

    pub(super) fn measure(&mut self, cx: &mut Context<Self>) {
        let (store, root) = {
            let hub = cx.hub();
            let h = hub.read(cx);
            (h.store.clone(), h.root.clone())
        };
        self.storage.tidied = tidy::last(&store);
        let count = cx.background_spawn(async move { (store.storage(), archive_size(&root)) });
        cx.spawn(async move |this, cx| {
            let (chats, archive) = count.await;
            this.update(cx, |this, cx| {
                this.storage.archive = archive;
                match chats {
                    Ok(chats) => (this.storage.chats, this.storage.error) = (Some(chats), None),
                    Err(error) => this.storage.error = Some(format!("The files could not be counted: {error}")),
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    /// Lets go of the files of some chats, or of all of them.
    fn clear(&mut self, chats: Option<Vec<String>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.storage.clearing.is_some() {
            return;
        }
        self.storage.clearing = Some(chats.as_ref().and_then(|c| c.first().cloned()).unwrap_or_default());
        cx.notify();
        let (store, root) = {
            let hub = cx.hub();
            let h = hub.read(cx);
            (h.store.clone(), h.root.clone())
        };
        let touched: Vec<String> = match &chats {
            Some(chats) => chats.clone(),
            None => self.storage.chats.iter().flatten().map(|c| c.0.clone()).collect(),
        };
        let work = cx.background_spawn(async move {
            let which: Vec<Option<&str>> = chats.as_ref().map_or_else(|| vec![None], |c| c.iter().map(|c| Some(c.as_str())).collect());
            which.into_iter().try_fold((0, 0), |(gone, busy), chat| free(&store, chat, &root).map(|(g, b)| (gone + g, busy + b)))
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = work.await;
            this.update_in(cx, |this, window, cx| {
                this.storage.clearing = None;
                let toast = match done {
                    Ok((gone, 0)) => Toast::new(format!("{} removed", plural(gone, "file"))).icon("trash"),
                    Ok((gone, busy)) => {
                        let left = format!("{} removed. {} in use, try again when closed.", plural(gone, "file"), if busy == 1 { "1 is".into() } else { format!("{busy} are") });
                        Toast::new(left).icon("trash")
                    }
                    Err(error) => Toast::error(format!("The files are still there: {error}")),
                };
                nav::toast(toast, window, cx);
                this.measure(cx);
                // Conversations on screen have to stop showing files that are gone.
                cx.hub().update(cx, |_, cx| touched.into_iter().for_each(|c| cx.emit(HubEvent::Messages(c))));
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn storage_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = cx.look().t.clone();
        let hub = cx.hub();
        let chats = self.storage.chats.clone();
        let media: u64 = chats.iter().flatten().map(|c| c.1).sum();
        let files: u32 = chats.iter().flatten().map(|c| c.2).sum();
        let all = (media + self.storage.archive).max(1);
        let share = media as f32 / all as f32;
        let busy = self.storage.clearing.clone();
        let root = hub.read(cx).root.clone();
        let view = cx.entity().downgrade();
        let legend = |color, label: &'static str, size: u64| {
            row()
                .gap(px(7.))
                .child(div().flex_none().size(px(9.)).rounded(px(3.)).bg(color))
                .child(div().text_color(t.text2).child(label))
                .child(human_size(size))
        };
        let quiet = t.text.opacity(0.28);
        let total = section("Space used", cx)
            .row(
                col()
                    .p(px(14.))
                    .gap(px(12.))
                    .child(
                        row()
                            .items_end()
                            .gap(px(8.))
                            .child(div().text_size(px(26.)).line_height(px(30.)).font_weight(gpui::FontWeight::BOLD).child(if chats.is_some() { human_size(media + self.storage.archive) } else { "Counting".into() }))
                            .child(div().pb(px(3.)).text_color(t.text2).child(format!("in {}", plural(files as usize, "file")))),
                    )
                    .child(
                        row()
                            .h(px(10.))
                            .w_full()
                            .gap(px(2.))
                            .when(media > 0, |el| el.child(div().h_full().flex_none().w(gpui::relative(share.clamp(0.01, 0.98))).rounded(px(3.)).bg(t.accent)))
                            .child(div().h_full().flex_1().rounded(px(3.)).bg(quiet)),
                    )
                    .child(row().flex_wrap().gap_x(px(20.)).gap_y(px(4.)).child(legend(t.accent, "Photos, videos and files", media)).child(legend(quiet, "Messages", self.storage.archive))),
            )
            .row(setting(
                "Where it is kept",
                private(&root.to_string_lossy(), cx),
                button("folder", "Open folder").icon("folder").on_click(move |_, _, cx| cx.open_with_system(&root)),
                cx,
            ));

        let s = cx.settings();
        let after = s.remove_files;
        let ages = move || {
            RemoveAfter::ALL.iter().fold(nav::Menu::new(), |menu, &age| {
                let choose = move |_: &mut Window, cx: &mut App| {
                    change(cx, |s| s.remove_files = age);
                    tell_backend(cx)
                };
                menu.item("", age.label(), choose).checked(age == after)
            })
        };
        let said = s.remove_files.days().map(|_| round(self.storage.tidied.as_ref(), now(), s.clock_24h));
        let itself = section("Cleaning up", cx)
            .note("Files stay when their message is starred or pinned, when they came in the last week, when you changed them, and when you sent them from this computer. The others show as not downloaded afterwards, and your phone may no longer have all of them.")
            .row(setting(
                "Remove downloaded files after",
                said.unwrap_or_else(|| "Files stay until you clear them".into()),
                chooser("remove-files", "Remove downloaded files after", after.label(), ages, false, cx),
                cx,
            ));

        let mut list = section("By chat", cx).note("Clearing removes files from this computer only. Messages stay, and most files can be downloaded again while your phone still has them.");
        if let Some(error) = &self.storage.error {
            list = list.row(
                row().px(px(14.)).py(px(12.)).gap(px(10.)).child(grow().child(hint(error.clone(), cx).text_color(t.danger))).child(
                    button("again", "Try again").small().on_click(cx.listener(|this, _, _, cx| this.measure(cx))),
                ),
            );
        }
        match &chats {
            None => list = list.row(row().justify_center().h(px(72.)).child(spinner(20., t.text3, cx))),
            Some(rows) if rows.is_empty() => {
                list = list.row(empty("hard-drives", "No files here", "Photos, videos and documents you download show up here by chat.", cx).h(px(180.)))
            }
            Some(rows) => {
                let h = hub.read(cx);
                let guarded = cx.settings().lock_code.is_some();
                let rows = piles(rows, |jid| guarded && h.chat(jid).is_some_and(|c| c.locked));
                let most = rows.first().map_or(1, |r| r.size).max(1);
                for (i, Pile { chats, size, files, locked }) in rows.iter().take(ROWS).enumerate() {
                    let jid = &chats[0];
                    // What is not a person or a group has a sign where the others have a face.
                    let (shown, face) = match () {
                        _ if *locked => ("Locked chats".to_owned(), sign("lock-key", cx)),
                        _ if jid == STATUS_CHAT => ("Status updates".to_owned(), sign("circle-dashed", cx)),
                        _ => {
                            let name = h.name(jid);
                            let face = h.chat(jid).and_then(|c| c.avatar.clone());
                            (private(&name, cx), avatar(jid, &name, face.as_deref(), FACE).into_any_element())
                        }
                    };
                    let (view, chats, amount) = (view.clone(), chats.clone(), human_size(*size));
                    let ask = shown.clone();
                    list = list.row(
                        row()
                            .px(px(14.))
                            .py(px(9.))
                            .gap(px(12.))
                            .child(face)
                            .child(
                                grow()
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .child(grow().overflow_hidden().whitespace_nowrap().text_ellipsis().child(words(shown)))
                                            .child(div().flex_none().text_size(px(12.)).text_color(t.text2).child(format!("{amount}, {}", plural(*files as usize, "file")))),
                                    )
                                    .child(
                                        div().mt(px(6.)).h(px(4.)).w_full().rounded(px(2.)).bg(t.field).child(
                                            div().h_full().rounded(px(2.)).bg(t.accent).w(gpui::relative((*size as f32 / most as f32).max(0.01))),
                                        ),
                                    ),
                            )
                            .child(
                                button(("clear", i), "Clear")
                                    .small()
                                    .busy(busy.as_deref() == Some(jid))
                                    .disabled(busy.is_some())
                                    .on_click(move |_, window, cx| confirm_clear(view.clone(), Some(chats.clone()), &format!("{amount} from {ask}"), window, cx)),
                            ),
                    );
                }
                if rows.len() > ROWS {
                    list = list.row(hint(format!("and {} with less", plural(rows.len() - ROWS, "more chat")), cx).px(px(14.)).py(px(10.)));
                }
                let amount = human_size(media);
                list = list.row(setting(
                    "Everything",
                    "The files of all chats at once",
                    button("clear-all", "Clear all files…")
                        .danger()
                        .busy(busy.as_deref() == Some(""))
                        .disabled(busy.is_some())
                        .on_click(move |_, window, cx| confirm_clear(view.clone(), None, &format!("{amount} from all chats"), window, cx)),
                    cx,
                ));
            }
        }
        vec![total.into_any_element(), itself.into_any_element(), list.into_any_element()]
    }
}

const FACE: f32 = 36.;
fn sign(glyph: &str, cx: &App) -> AnyElement {
    let look = cx.look();
    let disc = div().flex().flex_none().items_center().justify_center().size(px(FACE)).rounded(look.avatar_radius(px(FACE))).bg(look.t.field);
    disc.child(icon(glyph, 18., look.t.text2)).into_any_element()
}

fn confirm_clear(view: gpui::WeakEntity<SettingsPane>, chats: Option<Vec<String>>, what: &str, window: &mut Window, cx: &mut App) {
    nav::confirm(
        "Delete these files?",
        format!("This removes {what} from this computer. The messages stay. Files your phone no longer has cannot be downloaded again."),
        "Delete files",
        move |window, cx| {
            let chats = chats.clone();
            view.update(cx, |this, cx| this.clear(chats, window, cx)).ok();
        },
        window,
        cx,
    )
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;
    use crate::store::NewMessage;

    #[test]
    fn locked_chats_are_one_row_without_names() {
        let all = [("a".to_owned(), 90, 3), ("b".to_owned(), 60, 2), ("c".to_owned(), 50, 1), ("d".to_owned(), 5, 1)];
        let open = piles(&all, |_| false);
        assert_eq!(open.iter().map(|p| p.chats.len()).collect::<Vec<_>>(), [1, 1, 1, 1]);
        let some = piles(&all, |c| c == "b" || c == "c");
        assert_eq!(some[0], Pile { chats: vec!["b".into(), "c".into()], size: 110, files: 3, locked: true }, "together they are the largest");
        assert_eq!(some[1..].iter().map(|p| p.chats[0].as_str()).collect::<Vec<_>>(), ["a", "d"]);
    }

    #[test]
    fn the_last_round_is_told_in_words() {
        let now = crate::ui::fmt::next_at(12, 0, 1_700_000_000);
        let done = |files, bytes| Tidied { at: now - 3600, days: 30, files, bytes };
        assert!(round(None, now, true).contains("in a moment"));
        assert_eq!(round(Some(&done(12, 214_000_000)), now, true), "Last time, today at 11:00: 12 files removed, 214.0 MB free again.");
        assert_eq!(round(Some(&done(0, 0)), now + 86_400, true), "Last looked through yesterday at 11:00. There was nothing to remove.");
    }

    #[test]
    fn only_files_of_tern_are_deleted() {
        let base = std::env::temp_dir().join(format!("tern-storage-{}", std::process::id()));
        let root = base.join("data");
        std::fs::create_dir_all(root.join("media")).unwrap();
        let (inside, outside) = (root.join("media/a.jpg"), base.join("mine.jpg"));
        std::fs::write(&inside, "x").unwrap();
        std::fs::write(&outside, "x").unwrap();
        let sneaky = root.join("..").join("mine.jpg");
        let used = root.join("media/playing.mp4");
        std::fs::write(&used, "x").unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        for (i, path) in [&inside, &outside, &sneaky, &used].into_iter().enumerate() {
            let media = Media { path: Some(path.to_string_lossy().into_owned()), ..Default::default() };
            let detail = Detail { media: Some(media), ..Default::default() };
            let message = NewMessage { id: i.to_string(), chat: "1@g.us".into(), raw: Some(vec![1]), detail, ..Default::default() };
            store.insert(&message, false, false).unwrap();
        }
        // As a player holds a video.
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&used).unwrap();
        assert_eq!(free(&store, None, &root).unwrap(), (1, 1));
        assert!(!inside.exists() && outside.exists() && used.exists());
        std::mem::drop(held);
        assert_eq!(free(&store, None, &root).unwrap(), (1, 0), "it is still known");
        assert!(!used.exists() && outside.exists());
        std::fs::remove_dir_all(base).unwrap();
    }
}
