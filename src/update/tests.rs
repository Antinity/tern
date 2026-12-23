use std::collections::HashMap;

use ring::signature::Ed25519KeyPair;

use super::http::tests::{ok, serve};
use super::news::tests::{announcement, maker, sign};
use super::*;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tern-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Self(dir)
    }
    fn names(&self) -> Vec<String> {
        let mut all: Vec<_> = fs::read_dir(&self.0).into_iter().flatten().flatten().map(|f| f.file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const SETUP: &str = "Tern-Setup-1.2.0.exe";

fn content() -> Vec<u8> {
    (0..700_000u32).map(|i| (i * 31 % 253) as u8).collect()
}

/// The page of the releases with version 1.2.0 on it, where the setup is `content`.
fn page(key: &Ed25519KeyPair, text: &str, content: &[u8]) -> String {
    serve(HashMap::from([
        ("/releases/latest/download/update.json".to_owned(), ok(text.as_bytes())),
        ("/releases/latest/download/update.json.sig".to_owned(), ok(sign(key, text).as_bytes())),
        (format!("/releases/download/v1.2.0/{SETUP}"), ok(content)),
    ])) + "/releases"
}

fn some(version: &str) -> News {
    News { version: version.into(), size: 1000, ..made_up() }
}

#[test]
fn a_new_version_is_found_fetched_and_found_again_at_the_next_start() {
    let ((key, public), dir, content) = (maker(), Temp::new("whole"), content());
    let releases = page(&key, &announcement("1.2.0", SETUP, &content), &content);
    let news = look(&releases, &public, "1.1.0").unwrap().unwrap();
    assert_eq!((news.version.as_str(), news.size), ("1.2.0", 700_000));
    for (same_or_newer, what) in [("1.2.0", "the same"), ("1.2", "the same"), ("1.10.0", "an older one that is announced again")] {
        assert_eq!(look(&releases, &public, same_or_newer).unwrap(), None, "{what}");
    }

    let steps = std::cell::RefCell::new(vec![]);
    fetch(&releases, &news, &dir.0, &AtomicBool::new(false), &|n| steps.borrow_mut().push(n)).unwrap();
    assert_eq!(dir.names(), [SETUP, news::FILE, news::SIGNATURE]);
    assert!(fs::read(dir.0.join(SETUP)).unwrap() == content);
    let steps = steps.into_inner();
    assert!(steps.is_sorted() && steps.last() == Some(&700_000) && steps.len() > 3, "{steps:?}");

    assert_eq!(recall(&dir.0, &public, "1.1.0"), Left::Ready(news.clone()));
    fs::write(dir.0.join(REPORT), "The disk is full.").unwrap();
    assert_eq!(recall(&dir.0, &public, "1.1.0"), Left::Failed(news.clone(), "The disk is full.".into()));
    // The first start of the new version says so once, and what is here has done its work.
    assert_eq!(recall(&dir.0, &public, "1.2.0"), Left::Installed(news));
    assert_eq!(recall(&dir.0, &public, "1.2.0"), Left::Nothing);
    clear(&dir.0);
    assert!(!dir.0.exists());
}

#[test]
fn what_was_not_signed_or_announced_is_not_taken() {
    let ((key, public), dir, content) = (maker(), Temp::new("bad"), content());
    let text = announcement("1.2.0", SETUP, &content);
    let stranger = page(&maker().0, &text, &content);
    assert!(look(&stranger, &public, "1.1.0").unwrap_err().contains("not signed"));
    // Somebody who answers with an announcement that was signed for another text.
    let mixed = serve(HashMap::from([
        ("/latest/download/update.json".to_owned(), ok(announcement("9.9.9", SETUP, &content).as_bytes())),
        ("/latest/download/update.json.sig".to_owned(), ok(sign(&key, &text).as_bytes())),
    ]));
    assert!(look(&mixed, &public, "1.1.0").is_err());
    let beta = announcement("2.0.0-beta", SETUP, &content);
    assert_eq!(look(&page(&key, &beta, &content), &public, "1.1.0"), Ok(None), "not for everybody");

    let news = news::read(text.as_bytes(), sign(&key, &text).as_bytes(), &public).unwrap();
    let mut changed = content.clone();
    changed[300_000] ^= 1;
    for (what, sent) in [("one byte", changed), ("too long", [&content[..], b"more"].concat()[4..].to_vec()), ("too much", vec![7; 900_000])] {
        let failed = fetch(&page(&key, &text, &sent), &news, &dir.0, &AtomicBool::new(false), &|_| {}).unwrap_err();
        assert_eq!(failed, WRONG, "{what}");
        assert_eq!(dir.names(), Vec::<String>::new(), "{what}");
    }
    let failed = fetch(&page(&key, &text, &content[..5000]), &news, &dir.0, &AtomicBool::new(false), &|_| {}).unwrap_err();
    assert_eq!((failed.as_str(), dir.names().len()), ("The connection was lost. Try again.", 0));
}

#[test]
fn nothing_there_is_nothing_new_and_no_answer_is_an_error() {
    let public = maker().1;
    assert_eq!(look(&serve(HashMap::new()), &public, "1.1.0"), Ok(None));
    // An announcement without its signature, as a release that is only half there has it.
    let half = serve(HashMap::from([("/latest/download/update.json".to_owned(), ok(announcement("1.2.0", SETUP, b"x").as_bytes()))]));
    assert_eq!(look(&half, &public, "1.1.0"), Ok(None));
    let broken = b"HTTP/1.1 500 Oh\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    let broken = serve(HashMap::from([("/latest/download/update.json".to_owned(), broken)]));
    assert_eq!(look(&broken, &public, "1.1.0").unwrap_err(), "GitHub answered with an error (500). Try again later.");
}

#[test]
fn a_download_that_is_stopped_leaves_nothing() {
    let ((key, public), dir, content) = (maker(), Temp::new("stop"), content());
    let text = announcement("1.2.0", SETUP, &content);
    let news = news::read(text.as_bytes(), sign(&key, &text).as_bytes(), &public).unwrap();
    let stop = AtomicBool::new(false);
    assert!(fetch(&page(&key, &text, &content), &news, &dir.0, &stop, &|_| stop.store(true, Ordering::Relaxed)).is_err());
    assert_eq!(dir.names(), Vec::<String>::new());
}

#[test]
fn what_was_changed_on_the_disk_is_neither_offered_nor_started() {
    let ((key, public), dir, content) = (maker(), Temp::new("changed"), content());
    let text = announcement("1.2.0", SETUP, &content);
    let releases = page(&key, &text, &content);
    let news = look(&releases, &public, "1.1.0").unwrap().unwrap();
    let fetch = || fetch(&releases, &news, &dir.0, &AtomicBool::new(false), &|_| {}).unwrap();

    fetch();
    let mut other = content.clone();
    other[0] ^= 1;
    fs::write(dir.0.join(SETUP), &other).unwrap();
    assert!(matches!(hand_over(&dir.0, &news, &dir.0), Event::Spoilt(why) if why.contains("has changed since")));
    assert_eq!(recall(&dir.0, &public, "1.1.0"), Left::Nothing);

    fetch();
    // An announcement that names what was put there, but that nobody signed.
    fs::write(dir.0.join(SETUP), b"evil").unwrap();
    fs::write(dir.0.join(news::FILE), announcement("1.2.0", SETUP, b"evil")).unwrap();
    assert_eq!(recall(&dir.0, &public, "1.1.0"), Left::Nothing);

    fetch();
    fs::remove_file(dir.0.join(SETUP)).unwrap();
    assert!(matches!(hand_over(&dir.0, &news, &dir.0), Event::Spoilt(_)));
}

#[test]
fn a_setup_that_is_right_runs_and_its_end_is_heard() {
    let dir = Temp::new("runs");
    fs::create_dir_all(&dir.0).unwrap();
    // A program of Windows that does not understand what a setup is told, and says so with its code.
    let program = fs::read(PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/hostname.exe")).unwrap();
    fs::write(dir.0.join(SETUP), &program).unwrap();
    fs::write(dir.0.join(REPORT), "from the last time").unwrap();
    let news = News { file: SETUP.into(), size: program.len() as u64, sha256: crate::settings::hex(&sha2::Sha256::digest(&program)), ..some("1.2.0") };
    assert_eq!(hand_over(&dir.0, &news, &dir.0), Event::Failed("The setup ended without saying why (1). Try again.".into()));
}

#[test]
fn the_setup_cannot_be_changed_between_the_check_and_the_start() {
    use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let (dir, content) = (Temp::new("held"), content());
    fs::create_dir_all(&dir.0).unwrap();
    let setup = dir.0.join(SETUP);
    fs::write(&setup, &content).unwrap();
    // As `hand_over` opens it.
    let mut held = File::options().read(true).share_mode(FILE_SHARE_READ.0).open(&setup).unwrap();
    let (_, public) = maker();
    let news = News { size: content.len() as u64, sha256: crate::settings::hex(&sha2::Sha256::digest(&content)), ..some("1.2.0") };
    assert!(is_right(&mut held, &news).unwrap() && !public.is_empty());
    assert!(File::options().write(true).open(&setup).is_err() && fs::write(&setup, b"evil").is_err());
    assert!(fs::remove_file(&setup).is_err() && fs::rename(&setup, dir.0.join("away.exe")).is_err());
    assert!(fs::rename(&dir.0, dir.0.with_extension("away")).is_err(), "nor the folder around it");
    assert!(fs::read(&setup).unwrap() == content, "Windows itself can read it to run it");
}

#[test]
fn every_state_goes_where_it_should() {
    use Event::*;
    let (news, newer) = (some("1.2.0"), some("1.3.0"));
    let after = |state: &State, event: Event| state.clone().after(event);
    let (available, fetching, ready) = (State::Available(news.clone()), State::Fetching(news.clone(), 0), State::Ready(news.clone()));
    let installing = State::Installing(news.clone());
    let failed = |here| State::Failed { news: news.clone(), here, why: "why".into() };

    // The way it usually goes.
    assert_eq!(after(&State::Newest, Looked(Some(news.clone()))), available);
    assert_eq!(after(&available, Fetch), fetching);
    assert_eq!(after(&fetching, Arrived(500)), State::Fetching(news.clone(), 500));
    assert_eq!(after(&fetching, Fetched), ready);
    assert_eq!(after(&ready, Install), installing);
    // And the ways it can go wrong.
    assert_eq!(after(&fetching, Stopped), available);
    assert_eq!(after(&fetching, Failed("why".into())), failed(false));
    assert_eq!(after(&installing, Failed("why".into())), failed(true));
    assert_eq!(after(&installing, Spoilt("why".into())), failed(false));
    assert_eq!(after(&failed(false), Fetch), fetching);
    assert_eq!(after(&failed(true), Install), installing);
    // What is not here cannot be installed.
    assert_eq!(after(&failed(false), Install), failed(false));
    assert_eq!(after(&available, Install), available);

    // A newer one takes the place of one that waits, and one that was taken back goes.
    for state in [&State::Newest, &available, &ready, &failed(false), &failed(true)] {
        assert_eq!(after(state, Looked(Some(newer.clone()))), State::Available(newer.clone()), "{state:?}");
        assert_eq!(after(state, Looked(None)), State::Newest, "{state:?}");
    }
    // The same one again does not undo what was done.
    assert_eq!(after(&ready, Looked(Some(news.clone()))), ready);
    assert_eq!(after(&failed(true), Looked(Some(news.clone()))), failed(true));
    assert_eq!(after(&failed(false), Looked(Some(news.clone()))), available);
    // Nothing disturbs what is at work.
    for state in [&fetching, &installing] {
        for event in [Looked(None), Looked(Some(newer.clone())), Fetch, Install] {
            assert_eq!(after(state, event.clone()), *state, "{event:?}");
        }
    }
    // What comes too late changes nothing.
    for event in [Arrived(900), Fetched, Stopped, Failed("why".into()), Spoilt("why".into())] {
        for state in [&State::Newest, &available, &ready] {
            assert_eq!(after(state, event.clone()), *state, "{event:?}");
        }
    }
}

#[test]
fn only_a_released_tern_with_a_real_account_asks_github() {
    let at = |s: &str| Some(s.to_owned());
    // The tests are a development build.
    assert_eq!((source(false, None), source(true, None)), (Source::Nowhere, Source::MadeUp));
    assert_eq!(source(true, at("http://127.0.0.1:8123/releases/")), Source::Web("http://127.0.0.1:8123/releases".into()));
    assert_eq!(source(false, at("https://example.com/releases")), Source::Web("https://example.com/releases".into()));
    for odd in ["http://example.com", "http://127.0.0.1.example.com:80", "file:///c:/x", ""] {
        assert_eq!(source(false, at(odd)), Source::Nowhere, "{odd}");
    }
}

#[test]
fn the_key_in_the_repository_is_one() {
    let text = announcement("1.2.0", SETUP, b"x");
    // It cannot have signed this, but it has the right form: 32 bytes, not something that was cut off.
    let bytes = KEY.trim().len() / 4 * 3 - KEY.trim().bytes().filter(|b| *b == b'=').count();
    assert_eq!(bytes, 32);
    assert!(news::read(text.as_bytes(), sign(&maker().0, &text).as_bytes(), KEY).is_err());
}
