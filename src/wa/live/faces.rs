//! Profile pictures: whose is asked for, when, and what is kept of the answer.
//!
//! Whoever is about to be drawn without a picture is asked for first ([`Command::Face`]). After that the newest
//! chats are gone through, again whenever there are more of them: after linking, most come in long after the
//! connection is there. One question at a time, and slowly enough not to look like scraping.

use std::path::{Path, PathBuf};
use std::time::Instant;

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
/// "There is none" is believed for less long of people one writes with. WhatsApp also says it of those who hide
/// their picture from strangers, and right after linking of some who do not.
const NONE: i64 = 3600;
/// A chat that is opened is worth another question sooner.
const OPENED: i64 = 300;
/// Once it is connected a download would wait for ever, and everybody else waits for it.
const PATIENCE: Duration = Duration::from_secs(30);

/// How the name of a small picture ends. The large version of it, if there is one, is beside it without this.
const SMALL: &str = "-s.jpg";

/// How many chats are gone through without anybody looking at them.
const NEWEST: usize = 200;
/// Scrolling fast through a long list leaves many behind that are no longer on the screen.
const WANTED: usize = 60;

/// Who is asked for next.
#[derive(Default)]
pub(super) struct Faces {
    /// Wanted on the screen, some of them seen in a group. The latest are at the end, and come first.
    wanted: Vec<(String, Option<String>)>,
    /// The newest chats that have not been gone through yet, the next one at the end.
    rest: Vec<String>,
    /// There are more chats than when `rest` was made.
    grown: bool,
    /// Somebody is asking.
    busy: bool,
    /// Until when WhatsApp wants to be left alone, and how long that is altogether.
    pause: Option<(Instant, Duration)>,
}

impl Faces {
    fn want(&mut self, who: String, group: Option<String>) {
        self.wanted.retain(|(w, _)| *w != who);
        self.wanted.push((who, group));
        if self.wanted.len() > WANTED {
            self.wanted.remove(0);
        }
    }

    /// Begins a pause: as long as WhatsApp says, or else twice as long as the last one.
    fn rest(&mut self, told: Option<Duration>) -> Duration {
        let length = told.unwrap_or_else(|| self.pause.map_or(PAUSE, |(_, last)| last * 2)).min(LONGEST);
        self.pause = Some((Instant::now() + length, length));
        length
    }

    fn rest_left(&self) -> Option<Duration> {
        self.pause.and_then(|(until, _)| until.checked_duration_since(Instant::now())).filter(|left| !left.is_zero())
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> (Vec<&str>, bool, bool) {
        (self.wanted.iter().map(|(who, _)| who.as_str()).collect(), self.grown, self.busy)
    }

    /// The next one, the group they were seen in, and whether it is for the screen. When there is none, whoever is
    /// asking is done.
    pub(super) fn next(&mut self, newest: impl FnOnce() -> Vec<String>, due: impl Fn(&str) -> bool) -> Option<(String, Option<String>, bool)> {
        while let Some((who, group)) = self.wanted.pop() {
            if due(&who) {
                return Some((who, group, true));
            }
        }
        if std::mem::take(&mut self.grown) {
            self.rest = newest();
            self.rest.reverse();
        }
        while let Some(who) = self.rest.pop() {
            if due(&who) {
                return Some((who, None, false));
            }
        }
        self.busy = false;
        None
    }
}

/// What WhatsApp says about a picture.
enum Found {
    Picture { id: String, bytes: Vec<u8> },
    /// The one that is known.
    Same,
    None,
    /// It is hidden from this account, for now or for good.
    Refused,
}

/// Why there is no answer.
#[derive(PartialEq)]
enum Miss {
    /// Asking again at once would not help.
    Failed,
    /// WhatsApp wants to be left alone for this long.
    Wait(Duration),
    Offline,
}

fn is_due(face: &Face, now: i64) -> bool {
    let believed = match &face.path {
        Some(path) if Path::new(path).exists() => KNOWN,
        // The file is gone.
        Some(_) => 0,
        // Strangers in groups are asked for by the dozen, and WhatsApp takes that badly.
        None if !face.chat => KNOWN,
        None => NONE,
    };
    face.asked <= now - believed
}

fn large(small: &str) -> Option<PathBuf> {
    small.strip_suffix(SMALL).map(|name| format!("{name}.jpg").into())
}

/// The best version there is of a picture, for the places that show it large.
pub fn largest(picture: &str) -> String {
    large(picture).filter(|p| p.exists()).map_or_else(|| picture.to_owned(), |p| text(&p))
}

fn remove(picture: &str) {
    let _ = std::fs::remove_file(picture);
    if let Some(large) = large(picture) {
        let _ = std::fs::remove_file(large);
    }
}

impl Live {
    /// Somebody is on the screen without a picture.
    pub(super) fn want_face(self: &Arc<Self>, who: String, group: Option<String>) {
        // Not for an account that has just been forgotten, and nobody who would only push others out of the queue.
        if self.me().is_empty() || !is_due(&self.face(&who), now()) {
            return;
        }
        self.faces.lock().want(who, group);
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
        loop {
            let Ok(client) = self.client() else {
                self.faces.lock().busy = false;
                return;
            };
            let next = self.faces.lock().next(|| self.newest(), |who| is_due(&self.face(who), now()));
            let Some((who, group, seen)) = next else { return };
            let wait = match self.fetch_face(&client, &who, group.as_deref()).await {
                Ok(()) | Err(Miss::Failed) => if seen { SOON } else { SLOW },
                Err(Miss::Wait(wait)) => {
                    self.faces.lock().want(who, group);
                    wait
                }
                Err(Miss::Offline) => {
                    self.faces.lock().want(who, group);
                    SLOW
                }
            };
            // It keeps the session open, which logging out has to delete, and a pause can be a long one.
            drop(client);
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

    /// A chat is opened, and in the panel beside it the picture is large.
    pub(super) async fn open_face(&self, client: &Client, who: &str) {
        let face = self.face(who);
        let old = if face.path.is_some() { KNOWN } else { OPENED };
        if (face.asked <= now() - old || is_due(&face, now())) && self.fetch_face(client, who, None).await.is_err() {
            return;
        }
        let Some(file) = self.face(who).path.as_deref().and_then(large).filter(|f| !f.exists()) else { return };
        let _one = self.asking.lock().await;
        let epoch = self.epoch.load(Ordering::SeqCst);
        if let Ok(Found::Picture { bytes, .. }) = self.ask(client, who, None, ProfilePictureType::Full, None).await
            && self.epoch.load(Ordering::SeqCst) == epoch
        {
            if let Err(error) = std::fs::write(&file, &bytes) {
                log::warn!("a profile picture could not be saved: {error}");
            }
            self.emit(Out::Chats);
        }
    }

    /// A picture was changed. If the new one cannot be had now, it is asked for at the next opportunity: the old
    /// one stays on the screen until then, where nobody misses it.
    pub(super) async fn renew_face(self: &Arc<Self>, client: &Client, who: &str) {
        if self.fetch_face(client, who, None).await.is_err() {
            self.keep(self.store.forget_face(who));
            self.want_face(who.to_owned(), None);
        }
    }

    /// Asks for somebody's small picture and keeps what comes of it. `group` is one they were seen in.
    async fn fetch_face(&self, client: &Client, who: &str, group: Option<&str>) -> std::result::Result<(), Miss> {
        // One at a time, also when a chat is opened meanwhile: each has to know what the one before has found.
        let _one = self.asking.lock().await;
        let epoch = self.epoch.load(Ordering::SeqCst);
        let old = self.face(who);
        // It is only sent again when it is another one, or when it is not here.
        let held = old.path.as_deref().filter(|p| p.ends_with(SMALL) && Path::new(p).exists());
        let found = self.ask(client, who, group, ProfilePictureType::Preview, held.and(old.id.as_deref())).await?;
        // The account may have been forgotten in the meantime, and its folder with it.
        if self.epoch.load(Ordering::SeqCst) != epoch {
            return Err(Miss::Failed);
        }
        match found {
            // What was shown to this account once does not have to go because a group was left, or because
            // somebody has not written for a while.
            Found::Same | Found::Refused => {
                self.keep(self.store.set_avatar(who, held, held.and(old.id.as_deref())));
            }
            Found::None => {
                self.keep(self.store.set_avatar(who, None, None));
                if let Some(old) = old.path {
                    remove(&old);
                    self.emit(Out::Chats);
                }
            }
            Found::Picture { id, bytes } => {
                // A new name each time: what could not be shown once under one is never tried again.
                let part = |of: &str| local_name(of, "", "").trim_end_matches(".bin").to_owned();
                let path = self.paths.avatars().join(format!("{}-{}-{}{SMALL}", part(who), part(&id), now()));
                if let Err(error) = std::fs::write(&path, &bytes) {
                    log::warn!("a profile picture could not be saved: {error}");
                    return Err(Miss::Failed);
                }
                let path = text(&path);
                self.keep(self.store.set_avatar(who, Some(&path), Some(&id)));
                if let Some(old) = old.path.filter(|o| *o != path) {
                    remove(&old);
                }
                self.emit(Out::Chats);
            }
        }
        Ok(())
    }

    /// `known` is the picture that is here.
    async fn ask(&self, client: &Client, who: &str, group: Option<&str>, size: ProfilePictureType, known: Option<&str>) -> std::result::Result<Found, Miss> {
        let (Ok(jid), ChatKind::Direct | ChatKind::Group) = (parse_jid(who), ChatKind::of(who)) else { return Err(Miss::Failed) };
        if let Some(left) = self.faces.lock().rest_left() {
            return Err(Miss::Wait(left));
        }
        let jid = hidden(client, &jid).await.unwrap_or(jid);
        let group = group.and_then(|g| parse_jid(g).ok());
        let target = if jid.is_group() { ProfilePictureTarget::Group(&jid) } else { ProfilePictureTarget::Contact(&jid) };
        let ask = |target| ProfilePictureRequest::new(target, size).existing_id(known).common_gid(group.as_ref());
        let mut answer = client.pictures().lookup(ask(target)).await;
        // A community is a group as well, whose picture is kept somewhere else.
        if jid.is_group() && matches!(answer, Ok(ProfilePictureLookup::NotAuthorized))
            && let Ok(other @ (ProfilePictureLookup::Found(_) | ProfilePictureLookup::Unchanged)) = client.pictures().lookup(ask(ProfilePictureTarget::Community(&jid))).await
        {
            answer = Ok(other);
        }
        let picture = match answer {
            Ok(ProfilePictureLookup::Found(picture)) => picture,
            Ok(ProfilePictureLookup::Unchanged) => return Ok(Found::Same),
            Ok(ProfilePictureLookup::NotAuthorized) => return Ok(Found::Refused),
            Ok(_) => return Ok(Found::None),
            Err(ContactError::Iq(IqError::ServerError { code: 429, backoff, .. })) => {
                let wait = self.faces.lock().rest(backoff.map(|s| Duration::from_secs(s.into())));
                log::info!("WhatsApp wants no more questions about profile pictures for {} seconds", wait.as_secs());
                return Err(Miss::Wait(wait));
            }
            Err(ContactError::Iq(
                IqError::NotConnected | IqError::Socket(_) | IqError::ClientState(_) | IqError::Disconnected(_) | IqError::InternalChannelClosed,
            )) => return Err(Miss::Offline),
            Err(error) => {
                log::debug!("a profile picture could not be looked up: {error}");
                return Err(Miss::Failed);
            }
        };
        self.faces.lock().pause = None;
        let web = UreqHttpClient::new().with_max_body_bytes(4_000_000);
        let failed = match tokio::time::timeout(PATIENCE, web.execute(HttpRequest::get(&picture.url))).await {
            Ok(Ok(r)) if r.status_code == 200 => return Ok(Found::Picture { id: picture.id, bytes: r.body.to_vec() }),
            Ok(Ok(r)) => r.status_code.to_string(),
            Ok(Err(error)) => error.to_string(),
            Err(_) => "it took too long".to_owned(),
        };
        log::debug!("a profile picture could not be fetched: {failed}");
        Err(Miss::Failed)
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
        faces.want("a".into(), None);
        faces.want("b".into(), Some("g".into()));
        faces.want("a".into(), None);
        let mut order = vec![];
        while let Some((who, group, seen)) = faces.next(|| names(&["n1", "a", "n2"]), |who| who != "n1") {
            order.push(format!("{who}{}{}", group.unwrap_or_default(), if seen { "!" } else { "" }));
            // Wanted while the newest chats are being gone through.
            if who == "a" && !seen {
                faces.want("c".into(), None);
            }
        }
        assert_eq!(order, ["a!", "bg!", "a", "c!", "n2"]);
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
        (0..200).for_each(|i| faces.want(i.to_string(), None));
        assert_eq!((faces.wanted.len(), faces.wanted.last().unwrap().0.as_str()), (WANTED, "199"));
    }

    #[test]
    fn none_is_believed_for_an_hour_and_a_picture_for_a_day() {
        let here = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let face = |path: Option<&str>, ago: i64, chat: bool| Face { path: path.map(Into::into), id: None, asked: 1_000_000 - ago, chat };
        let at = |path: Option<&str>, ago: i64| is_due(&face(path, ago, true), 1_000_000);
        assert!(is_due(&Face::default(), 1_000_000), "never asked");
        let stranger = |ago: i64| is_due(&face(None, ago, false), 1_000_000);
        assert!(!stranger(7200) && stranger(86_400), "WhatsApp does not like many questions about strangers");
        assert!(!at(None, 1800) && at(None, 3600));
        assert!(!at(Some(&here), 7200) && at(Some(&here), 86_400));
        assert!(at(Some("a file that is gone"), 1));
    }

    #[test]
    fn a_pause_is_kept_by_everybody_and_grows() {
        let mut faces = Faces::default();
        assert_eq!(faces.rest_left(), None);
        assert_eq!((faces.rest(None), faces.rest(None), faces.rest(None)), (PAUSE, PAUSE * 2, PAUSE * 4));
        assert!(faces.rest_left().is_some_and(|left| left > PAUSE * 3));
        assert_eq!(faces.rest(Some(Duration::from_secs(7))), Duration::from_secs(7));
        assert_eq!(faces.rest(Some(Duration::from_secs(90_000))), LONGEST, "nobody waits for a day");
    }

    #[test]
    fn the_large_version_is_beside_the_small_one() {
        let dir = std::env::temp_dir().join(format!("tern-faces-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (small, other) = (dir.join("1-2-3-s.jpg"), dir.join("channel.jpg"));
        let small = text(&small);
        assert_eq!(largest(&small), small, "as long as there is no other");
        let big = large(&small).unwrap();
        assert_eq!(big, dir.join("1-2-3.jpg"));
        [Path::new(&small), &big].iter().for_each(|p| std::fs::write(p, b"x").unwrap());
        assert_eq!((largest(&small), largest(&text(&other))), (text(&big), text(&other)));
        remove(&small);
        assert!(!Path::new(&small).exists() && !big.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
