//! Space that looks after itself: once a day, downloaded files that have grown old are removed. Their messages stay
//! and offer them for download again.

use std::fs::Metadata;
use std::path::{Component, Path};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::store::Store;

const DAY: i64 = 86_400;
/// What came to this computer more recently than this stays, however old its message is.
pub const LATELY: Duration = Duration::from_secs(7 * 86_400);
/// Where the last round is noted.
const NOTE: &str = "tidied";

/// What the last round came to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tidied {
    pub at: i64,
    /// How old files were allowed to get.
    pub days: i64,
    pub files: u32,
    pub bytes: u64,
}

pub fn last(store: &Store) -> Option<Tidied> {
    serde_json::from_str(&store.get(NOTE)?).ok()
}

/// Removes the pictures that were pasted, edited or fetched for a message that was never sent, and that nobody took
/// away before Tern ended. What is not older than `before` belongs to somebody who is writing now.
pub fn leftovers(store: &Store, media: &Path, before: SystemTime) {
    for file in std::fs::read_dir(media).into_iter().flatten().flatten() {
        let name = file.file_name();
        let made_here = name.to_str().is_some_and(|n| ["pasted-", "edited-", "gif-"].iter().any(|kind| n.starts_with(kind)));
        let is_old = || file.metadata().and_then(|m| m.modified()).is_ok_and(|at| at < before);
        // A very large one was sent from where it is.
        if made_here && is_old() && store.needs_file(&file.path().to_string_lossy()).is_ok_and(|needed| !needed) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// Whether it is time for a round: a day has gone by since the last one, or another age was chosen.
pub fn is_due(last: Option<&Tidied>, days: i64, now: i64) -> bool {
    // A clock that was set back must not put it off for ever.
    last.is_none_or(|l| l.days != days || !(0..DAY).contains(&(now - l.at)))
}

/// Whether a file is still as it came, `size` bytes, and came longer ago than `lately`. Somebody may have written
/// into a document since, and that can be had nowhere else.
fn may_go(file: &Metadata, size: u64, lately: Duration) -> bool {
    let (Ok(made), Ok(written)) = (file.created(), file.modified()) else { return false };
    // It is written within minutes of its creation when it comes. One that took longer stays, which does no harm.
    let changed = written.duration_since(made).is_ok_and(|later| later.as_secs() > 600);
    file.len() == size && !changed && made.max(written).elapsed().is_ok_and(|age| age >= lately)
}

/// Removes files whose messages are older than `days`, and only from inside of `root`. Also returns the chats that
/// look different now.
pub fn run(store: &Store, root: &Path, days: i64, lately: Duration, now: i64) -> Result<(Tidied, Vec<String>)> {
    let mut done = Tidied { at: now, days, ..Default::default() };
    let mut gone = vec![];
    for (file, size) in store.old_files(now - days * DAY)? {
        let path = Path::new(&file);
        if !path.starts_with(root) || path.components().any(|c| c == Component::ParentDir) {
            continue;
        }
        match std::fs::metadata(path) {
            // One that is open somewhere cannot be removed, and waits for tomorrow.
            Ok(found) if may_go(&found, size, lately) && std::fs::remove_file(path).is_ok() => {
                (done.files, done.bytes) = (done.files + 1, done.bytes + found.len());
                gone.push(file);
            }
            // Somebody was quicker.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => gone.push(file),
            _ => {}
        }
    }
    let chats = store.forget_files(&gone)?;
    store.set(NOTE, &serde_json::to_string(&done)?)?;
    Ok((done, chats))
}

#[cfg(test)]
mod tests {
    use std::fs::{File, FileTimes};
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    use std::path::PathBuf;
    use std::time::SystemTime;

    use super::*;
    use crate::model::{Detail, Media};
    use crate::store::NewMessage;

    const CHAT: &str = "1@g.us";
    const NOW: i64 = 1_800_000_000;

    fn ago(days: u64) -> SystemTime {
        SystemTime::now() - Duration::from_secs(days * DAY as u64)
    }
    /// A file with five bytes in it that came and was last written so many days ago.
    fn put(path: PathBuf, came: u64, written: u64) -> PathBuf {
        std::fs::write(&path, "12345").unwrap();
        let times = FileTimes::new().set_created(ago(came)).set_modified(ago(written));
        File::options().write(true).open(&path).unwrap().set_times(times).unwrap();
        path
    }

    #[test]
    fn only_what_is_old_untouched_and_ours_is_removed() {
        let base = std::env::temp_dir().join(format!("tern-tidy-{}", std::process::id()));
        let root = base.join("media");
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        let file = |name: &str, path: &Path, days: i64, size: u64| {
            let media = Media { path: Some(path.to_string_lossy().into_owned()), size, ..Default::default() };
            let detail = Detail { media: Some(media), ..Default::default() };
            let m = NewMessage { id: name.into(), chat: CHAT.into(), ts: NOW - days * DAY, raw: Some(vec![1]), detail, ..Default::default() };
            store.insert(&m, false, false).unwrap();
        };
        let old = put(root.join("old.jpg"), 60, 60);
        let fresh = put(root.join("fresh.jpg"), 10, 10);
        let lately = put(root.join("lately.jpg"), 2, 2);
        let grown = put(root.join("grown.docx"), 60, 60);
        let edited = put(root.join("edited.docx"), 60, 20);
        // An hour after it came, and of the same size again.
        let noted = put(root.join("noted.xls"), 60, 60);
        let later = FileTimes::new().set_modified(ago(60) + Duration::from_secs(3600));
        File::options().write(true).open(&noted).unwrap().set_times(later).unwrap();
        let theirs = put(base.join("theirs.jpg"), 60, 60);
        let open = put(root.join("open.mp4"), 60, 60);
        let lost = root.join("lost.jpg");
        for (name, path, days, size) in [
            ("old", &old, 60, 5), ("fresh", &fresh, 10, 5), ("lately", &lately, 60, 5), ("grown", &grown, 60, 4), ("edited", &edited, 60, 5), ("noted", &noted, 60, 5),
            ("theirs", &theirs, 60, 5), ("open", &open, 60, 5), ("lost", &lost, 60, 5),
        ] {
            file(name, path, days, size);
        }
        let held = File::options().read(true).share_mode(0).open(&open).unwrap();
        let (done, chats) = run(&store, &root, 30, LATELY, NOW).unwrap();
        assert_eq!((done.files, done.bytes, chats), (1, 5, vec![CHAT.to_owned()]));
        assert_eq!(last(&store), Some(done));
        assert!(!old.exists() && [&fresh, &lately, &grown, &edited, &noted, &theirs, &open].iter().all(|p| p.exists()));
        let here = |name: &str| store.message(CHAT, name).unwrap().unwrap().detail.media.unwrap().path.is_some();
        assert!(!here("old") && !here("lost") && here("lately") && here("open"));
        // The next day the player has let go of it.
        drop(held);
        assert_eq!(run(&store, &root, 30, LATELY, NOW + DAY).unwrap().0.files, 1);
        assert!(!open.exists());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn what_was_never_sent_is_removed_at_the_next_start() {
        let root = std::env::temp_dir().join(format!("tern-leftovers-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let store = Store::open(Path::new(":memory:")).unwrap();
        let [pasted, edited, gif, sent, other] =
            ["pasted-1.png", "edited-1.jpg", "gif-1.mp4", "pasted-huge.png", "3EB0AA.jpg"].map(|name| put(root.join(name), 1, 1));
        let media = Media { path: Some(sent.to_string_lossy().into_owned()), ..Default::default() };
        let detail = Detail { media: Some(media), ..Default::default() };
        store.insert(&NewMessage { id: "1".into(), chat: CHAT.into(), detail, ..Default::default() }, false, false).unwrap();
        let begun = SystemTime::now();
        let writing = root.join("pasted-now.png");
        std::fs::write(&writing, "1").unwrap();
        File::options().write(true).open(&writing).unwrap().set_modified(begun + Duration::from_secs(1)).unwrap();
        leftovers(&store, &root, begun);
        assert!([&pasted, &edited, &gif].iter().all(|p| !p.exists()));
        assert!(sent.exists() && other.exists() && writing.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_round_is_made_once_a_day() {
        let done = Tidied { at: NOW, days: 30, ..Default::default() };
        assert!(is_due(None, 30, NOW));
        assert!(!is_due(Some(&done), 30, NOW) && !is_due(Some(&done), 30, NOW + DAY - 1));
        assert!(is_due(Some(&done), 30, NOW + DAY) && is_due(Some(&done), 90, NOW + 5));
        assert!(is_due(Some(&done), 30, NOW - 40 * DAY), "the clock was wrong at the time");
        let store = Store::open(Path::new(":memory:")).unwrap();
        assert_eq!(last(&store), None);
        store.set(NOTE, "{oops").unwrap();
        assert_eq!(last(&store), None);
    }
}
