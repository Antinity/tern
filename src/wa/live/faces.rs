//! Profile pictures: whose is asked for, when, and what is kept of the answer.
//!
//! Whoever is about to be drawn without a picture is asked for first ([`Command::Face`]). After that the newest
//! chats are gone through, again whenever there are more of them: after linking, most come in long after the
//! connection is there. One question at a time, and slowly enough not to look like scraping.

use std::path::Path;

use whatsapp_rust::http::{HttpClient, HttpRequest, UreqHttpClient};
use whatsapp_rust::{ContactError, IqError, ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType};

use super::media::{local_name, text};
use super::*;
use crate::store::Face;

/// Between two questions: for the screen, and for what nobody is looking at.
const SOON: Duration = Duration::from_millis(150);
const SLOW: Duration = Duration::from_millis(400);
/// When WhatsApp wants to be left alone and does not say for how long. It doubles up to `LONGEST`.
const PAUSE: Duration = Duration::from_secs(30);
const LONGEST: Duration = Duration::from_secs(900);

/// A picture that is known is looked up again after a day: changes are announced, but not everybody's.
const KNOWN: i64 = 86_400;
/// "There is none" is believed for less long. WhatsApp also says it of those who hide their picture from
/// strangers, and right after linking of some who do not.
const NONE: i64 = 3600;
/// A chat that is opened is worth another question sooner.
const OPENED: i64 = 300;

/// How many chats are gone through without anybody looking at them.
const NEWEST: usize = 200;
/// Scrolling fast through a long list leaves many behind that are no longer on the screen.
const WANTED: usize = 60;

/// Who is asked for next.
#[derive(Default)]
pub(super) struct Faces {
    /// Wanted on the screen. The latest are at the end, and come first.
    wanted: Vec<String>,
    /// The newest chats that have not been gone through yet, the next one at the end.
    rest: Vec<String>,
    /// There are more chats than when `rest` was made.
    grown: bool,
    /// Somebody is asking.
    busy: bool,
}

impl Faces {
    fn want(&mut self, who: String) {
        self.wanted.retain(|w| *w != who);
        self.wanted.push(who);
        if self.wanted.len() > WANTED {
            self.wanted.remove(0);
        }
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> (&[String], bool, bool) {
        (&self.wanted, self.grown, self.busy)
    }

    /// The next one, and whether it is for the screen. When there is none, whoever is asking is done.
    fn next(&mut self, newest: impl FnOnce() -> Vec<String>, due: impl Fn(&str) -> bool) -> Option<(String, bool)> {
        while let Some(who) = self.wanted.pop() {
            if due(&who) {
                return Some((who, true));
            }
        }
        if std::mem::take(&mut self.grown) {
            self.rest = newest();
            self.rest.reverse();
        }
        while let Some(who) = self.rest.pop() {
            if due(&who) {
                return Some((who, false));
            }
        }
        self.busy = false;
        None
    }
}

/// What came of a question.
#[derive(PartialEq)]
enum Answer {
    /// It is known now, be it that there is no picture.
    Known,
    /// There was no answer, or the picture could not be fetched. Asking again at once would not help.
    Failed,
    /// WhatsApp wants to be left alone, for this long if it says so.
    Wait(Option<Duration>),
    Offline,
}

fn is_due(face: &Face, now: i64) -> bool {
    let here = face.path.as_ref().is_some_and(|p| Path::new(p).exists());
    face.asked <= now - if here { KNOWN } else if face.path.is_none() { NONE } else { 0 }
}

/// The small version of a picture, as opposed to the one for the panel beside a chat.
fn is_small(path: &str) -> bool {
    path.ends_with("-s.jpg")
}

impl Live {
    /// Somebody is on the screen without a picture.
    pub(super) fn want_face(self: &Arc<Self>, who: String) {
        self.faces.lock().want(who);
        self.look_for_faces();
    }

    /// There may be more chats than before, or the connection is back.
    pub(super) fn more_faces(self: &Arc<Self>) {
        self.faces.lock().grown = true;
        self.look_for_faces();
    }

    fn look_for_faces(self: &Arc<Self>) {
        // Without a connection everything stays as it is; `more_faces` is called when there is one again.
        if self.client().is_err() || std::mem::replace(&mut self.faces.lock().busy, true) {
            return;
        }
        let app = self.clone();
        tokio::spawn(async move { app.ask_for_faces().await });
    }

    async fn ask_for_faces(&self) {
        let mut pause = PAUSE;
        loop {
            let Ok(client) = self.client() else {
                self.faces.lock().busy = false;
                return;
            };
            let next = self.faces.lock().next(|| self.newest(), |who| is_due(&self.face(who), now()));
            let Some((who, seen)) = next else { return };
            let wait = match self.fetch_face(&client, &who, false).await {
                Answer::Known | Answer::Failed => {
                    pause = PAUSE;
                    if seen { SOON } else { SLOW }
                }
                Answer::Wait(told) => {
                    let wait = told.unwrap_or(pause).min(LONGEST);
                    pause = (pause * 2).min(LONGEST);
                    log::info!("WhatsApp wants no more questions about profile pictures for {} seconds", wait.as_secs());
                    self.faces.lock().want(who);
                    wait
                }
                Answer::Offline => {
                    self.faces.lock().want(who);
                    SLOW
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// The chats at the top of the list, and this account's own picture.
    fn newest(&self) -> Vec<String> {
        let me = self.me();
        let chats = self.keep(self.store.chats(&me)).unwrap_or_default();
        let real = chats.into_iter().filter(|c| matches!(c.kind, ChatKind::Direct | ChatKind::Group)).map(|c| c.jid).take(NEWEST);
        std::iter::once(me).chain(real).filter(|jid| !jid.is_empty()).collect()
    }

    pub(super) fn face(&self, who: &str) -> Face {
        self.keep(self.store.face(who)).unwrap_or_default()
    }

    /// Looks up a picture for the screen it is large on. A small one that is there stays until then.
    pub(super) async fn open_face(&self, client: &Client, who: &str) {
        let face = self.face(who);
        let old = if face.path.is_some() { KNOWN } else { OPENED };
        if face.asked <= now() - old || face.path.as_deref().is_some_and(is_small) {
            self.fetch_face(client, who, true).await;
        }
    }

    /// A picture was changed. If the new one cannot be had now, it is asked for at the next opportunity.
    pub(super) async fn renew_face(&self, client: &Client, who: &str, full: bool) {
        if self.fetch_face(client, who, full).await != Answer::Known {
            self.keep(self.store.forget_face(who));
        }
    }

    async fn fetch_face(&self, client: &Client, who: &str, full: bool) -> Answer {
        let (Ok(jid), ChatKind::Direct | ChatKind::Group) = (parse_jid(who), ChatKind::of(who)) else { return Answer::Failed };
        // One at a time, also when a chat is opened meanwhile: each has to know what the one before has found.
        let _one = self.asking.lock().await;
        let epoch = self.epoch.load(Ordering::SeqCst);
        let target = if jid.is_group() { ProfilePictureTarget::Group(&jid) } else { ProfilePictureTarget::Contact(&jid) };
        let size = if full { ProfilePictureType::Full } else { ProfilePictureType::Preview };
        let old = self.face(who);
        // It is only sent again when it is another one, or when it is not here in this size.
        let held = old.path.as_deref().filter(|p| Path::new(p).exists() && (!full || !is_small(p)));
        let request = ProfilePictureRequest::new(target, size).existing_id(held.and(old.id.as_deref()));
        let found = match client.pictures().lookup(request).await {
            Ok(ProfilePictureLookup::Found(picture)) => picture,
            Ok(ProfilePictureLookup::Unchanged) => {
                self.keep(self.store.set_avatar(who, old.path.as_deref(), old.id.as_deref()));
                return Answer::Known;
            }
            Ok(_) => {
                self.keep(self.store.set_avatar(who, None, None));
                if let Some(old) = old.path {
                    let _ = std::fs::remove_file(old);
                    self.emit(Out::Chats);
                }
                return Answer::Known;
            }
            Err(ContactError::Iq(IqError::ServerError { code: 429, backoff, .. })) => {
                return Answer::Wait(backoff.map(|s| Duration::from_secs(s.into())));
            }
            Err(ContactError::Iq(
                IqError::NotConnected | IqError::Socket(_) | IqError::ClientState(_) | IqError::Disconnected(_) | IqError::InternalChannelClosed,
            )) => return Answer::Offline,
            Err(error) => {
                log::debug!("a profile picture could not be looked up: {error}");
                return Answer::Failed;
            }
        };
        let bytes = match UreqHttpClient::new().with_max_body_bytes(4_000_000).execute(HttpRequest::get(&found.url)).await {
            Ok(r) if r.status_code == 200 => r.body,
            Ok(r) => {
                log::debug!("a profile picture could not be fetched: {}", r.status_code);
                return Answer::Failed;
            }
            Err(error) => {
                log::debug!("a profile picture could not be fetched: {error}");
                return Answer::Failed;
            }
        };
        // The account may have been forgotten in the meantime, and its folder with it.
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return Answer::Failed;
        }
        // A new name for each picture, so no cache shows the old one.
        let part = |of: &str| local_name(of, "", "").trim_end_matches(".bin").to_owned();
        let path = self.paths.avatars().join(format!("{}-{}{}.jpg", part(who), part(&found.id), if full { "" } else { "-s" }));
        if let Err(error) = std::fs::write(&path, &bytes) {
            log::warn!("a profile picture could not be saved: {error}");
            return Answer::Failed;
        }
        let path = text(&path);
        self.keep(self.store.set_avatar(who, Some(&path), Some(&found.id)));
        if let Some(old) = old.path.filter(|o| *o != path) {
            let _ = std::fs::remove_file(old);
        }
        self.emit(Out::Chats);
        Answer::Known
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn who_is_on_the_screen_comes_first_and_then_the_newest_chats() {
        let mut faces = Faces { busy: true, grown: true, ..Default::default() };
        faces.want("a".into());
        faces.want("b".into());
        faces.want("a".into());
        let mut order = vec![];
        while let Some((who, seen)) = faces.next(|| names(&["n1", "a", "n2"]), |who| who != "n1") {
            order.push(format!("{who}{}", if seen { "!" } else { "" }));
            // Wanted while the newest chats are being gone through.
            if who == "a" && !seen {
                faces.want("c".into());
            }
        }
        assert_eq!(order, ["a!", "b!", "a", "c!", "n2"]);
        assert!(!faces.busy, "whoever asks next begins anew");
    }

    #[test]
    fn chats_that_come_in_later_are_gone_through_as_well() {
        let mut faces = Faces { grown: true, ..Default::default() };
        assert_eq!(faces.next(|| names(&["one"]), |_| true).unwrap().0, "one");
        assert!(faces.next(|| unreachable!("nothing has changed"), |_| true).is_none());
        faces.grown = true;
        assert_eq!(faces.next(|| names(&["two", "one"]), |_| true).unwrap().0, "two");
    }

    #[test]
    fn a_fast_scroll_leaves_only_the_last_ones() {
        let mut faces = Faces::default();
        (0..200).for_each(|i| faces.want(i.to_string()));
        assert_eq!((faces.wanted.len(), faces.wanted.last().unwrap().as_str()), (WANTED, "199"));
    }

    #[test]
    fn none_is_believed_for_an_hour_and_a_picture_for_a_day() {
        let here = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let at = |path: Option<&str>, ago: i64| is_due(&Face { path: path.map(Into::into), id: None, asked: 1_000_000 - ago }, 1_000_000);
        assert!(is_due(&Face::default(), 1_000_000), "never asked");
        assert!(!at(None, 1800) && at(None, 3600));
        assert!(!at(Some(&here), 7200) && at(Some(&here), 86_400));
        assert!(at(Some("a file that is gone"), 1));
        assert!(is_small("C:\\a\\1-2-s.jpg") && !is_small("C:\\a\\1-2.jpg"));
    }
}
