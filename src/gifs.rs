//! GIFs from GIPHY: what is asked there, how the answers are read, and where the films come from.
//!
//! GIPHY wants a key, which everybody gets for free. Nothing is asked before a person has put in their own, and
//! the made-up account never asks: it finds the clips that come with it.

use std::fmt;
use std::io::Read;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::Value;
use whatsapp_rust::http::{HttpClient, HttpRequest, UreqHttpClient};

use crate::wa::demo;

/// Where a key is made.
pub const KEYS: &str = "https://developers.giphy.com/dashboard/";
const ASK: &str = "https://api.giphy.com/v1/gifs";
/// How many one answer brings. A new key may ask a hundred times an hour.
const PAGE: usize = 24;
/// GIPHY goes no further than this in one search, and reads no more than this of its words.
const LAST: u64 = 4_999;
const WORDS: usize = 50;
/// Of a film that is heavier a smaller version is sent.
const HEAVY: u64 = 4_000_000;
/// Nothing that is fetched is larger than this.
const MOST: u64 = 32_000_000;
/// What is popular does not change from one minute to the next.
const FRESH: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq)]
pub struct Gif {
    /// Letters and digits.
    pub id: String,
    /// What is to be seen, for whoever cannot see it.
    pub title: String,
    pub width: u32,
    pub height: u32,
    /// The MP4 to look at in the grid, and the one that is sent.
    pub small: String,
    pub large: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub gifs: Vec<Gif>,
    /// Where to go on, if there is more.
    pub next: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// GIPHY does not know the key, or has closed it.
    Key,
    /// The key has asked too often.
    Often,
    /// No connection, or an answer that is none.
    Away,
}

impl Trouble {
    /// The same where there is little room, below what was found before.
    pub fn brief(self) -> &'static str {
        match self {
            Self::Key => "GIPHY refuses the key.",
            Self::Often => "No more this hour.",
            Self::Away => "GIPHY cannot be reached.",
        }
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Key => "GIPHY does not accept this key. Check that all of it is there, or make a new one.",
            Self::Often => "GIPHY answers a key only so many times an hour. Try again later.",
            Self::Away => "GIPHY could not be reached. Check your connection and try again.",
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Giphy { key: String },
    /// The clips of the made-up account, for which nothing leaves this computer.
    Demo,
}

impl Source {
    /// GIFs for these words from the given one on; what is popular when there are no words. Blocking.
    pub fn find(&self, words: &str, from: usize) -> Result<Found, Trouble> {
        static POPULAR: Mutex<Option<(String, Instant, Found)>> = Mutex::new(None);
        let Self::Giphy { key } = self else { return Ok(clips(words, from)) };
        let popular = words.trim().is_empty() && from == 0;
        if popular && let Some((_, _, found)) = POPULAR.lock().as_ref().filter(|(k, at, _)| k == key && at.elapsed() < FRESH) {
            return Ok(found.clone());
        }
        let (status, body) = get(&question(key, words, from))?;
        let found = answer(status, &body)?;
        if popular {
            *POPULAR.lock() = Some((key.clone(), Instant::now(), found.clone()));
        }
        Ok(found)
    }

    /// The film at an address that [`Self::find`] gave. Blocking.
    pub fn fetch(&self, address: &str) -> Result<Vec<u8>, Trouble> {
        match self {
            Self::Demo => demo::clip(address).ok_or(Trouble::Away),
            Self::Giphy { .. } => match get(address)? {
                (200, film) if !film.is_empty() => Ok(film),
                _ => Err(Trouble::Away),
            },
        }
    }
}

/// A key as it was pasted, if it can be one: GIPHY makes them of 32 letters and digits.
pub fn key(text: &str) -> Option<String> {
    let text = text.trim();
    ((16..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| text.to_owned())
}

fn question(key: &str, words: &str, from: usize) -> String {
    let words: String = words.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(WORDS).collect();
    let what = if words.is_empty() { "trending?".to_owned() } else { format!("search?q={}&", escaped(&words)) };
    format!("{ASK}/{what}api_key={key}&limit={PAGE}&offset={from}&rating=pg-13")
}

fn escaped(words: &str) -> String {
    let one = |b: u8| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") };
    words.bytes().map(one).collect()
}

fn get(address: &str) -> Result<(u16, Vec<u8>), Trouble> {
    static CLIENT: LazyLock<UreqHttpClient> = LazyLock::new(|| UreqHttpClient::new().with_max_body_bytes(MOST));
    // What went wrong may name the address, with the key and the words in it, and is therefore not logged.
    let answer = CLIENT.execute_streaming(HttpRequest::get(address).with_header("User-Agent", "Tern")).map_err(|_| Trouble::Away)?;
    let (status, mut body) = (answer.status_code, vec![]);
    let mut from = answer.body;
    from.read_to_end(&mut body).map_err(|_| Trouble::Away)?;
    if status != 200 {
        log::info!("GIPHY answered {status}");
    }
    Ok((status, body))
}

fn answer(status: u16, body: &[u8]) -> Result<Found, Trouble> {
    match status {
        200 => read(body).ok_or(Trouble::Away),
        401 | 403 => Err(Trouble::Key),
        429 => Err(Trouble::Often),
        _ => Err(Trouble::Away),
    }
}

fn read(body: &[u8]) -> Option<Found> {
    let all: Value = serde_json::from_slice(body).ok()?;
    let gifs = all["data"].as_array()?.iter().filter_map(gif).collect();
    let page = &all["pagination"];
    let [from, count, total] = ["offset", "count", "total_count"].map(|name| number(&page[name]));
    let next = from + count;
    // Where the total is missing, a full page is a sign that there is more.
    let more = count > 0 && next < LAST && if total > 0 { next < total } else { count >= PAGE as u64 };
    Some(Found { gifs, next: more.then_some(next as usize) })
}

/// Sizes come as text, the numbers of pages as numbers.
fn number(value: &Value) -> u64 {
    value.as_u64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

fn gif(value: &Value) -> Option<Gif> {
    let id = value["id"].as_str().filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))?;
    // Every GIF comes in a dozen versions, and some of them only as a GIF or a still picture.
    let film = |name: &str| {
        let version = &value["images"][name];
        let address = version["mp4"].as_str().filter(|a| is_theirs(a))?;
        Some((address.to_owned(), number(&version["mp4_size"]), [number(&version["width"]), number(&version["height"])]))
    };
    let small = ["fixed_width", "fixed_height", "downsized_small", "preview", "original"].into_iter().find_map(film)?;
    let mut large: Vec<_> = ["original", "original_mp4", "downsized_small", "fixed_height"].into_iter().filter_map(film).collect();
    let fits = large.iter().position(|(_, bytes, _)| *bytes <= HEAVY);
    let large = if large.is_empty() { small.0.clone() } else { large.swap_remove(fits.unwrap_or(large.len() - 1)).0 };
    let title = [&value["alt_text"], &value["title"]].into_iter().filter_map(Value::as_str).map(str::trim).find(|t| !t.is_empty());
    let [width, height] = small.2.map(|n| u32::try_from(n).unwrap_or(0));
    Some(Gif { id: id.to_owned(), title: title.unwrap_or("GIF").to_owned(), width, height, small: small.0, large })
}

/// Only films that GIPHY keeps itself are fetched, whatever an answer says.
fn is_theirs(address: &str) -> bool {
    let host = address.strip_prefix("https://").and_then(|rest| rest.split('/').next()).unwrap_or_default();
    host == "giphy.com" || host.ends_with(".giphy.com")
}

/// What the made-up account finds. It comes in small pages, so that there is something to go on to.
fn clips(words: &str, from: usize) -> Found {
    const FEW: usize = 3;
    let words = words.to_lowercase();
    let fits = |title: &str| words.split_whitespace().all(|w| title.to_lowercase().contains(w));
    let all: Vec<Gif> = demo::CLIPS
        .iter()
        .filter(|(_, title, _)| fits(title))
        .map(|&(name, title, (width, height))| Gif { id: name.into(), title: title.into(), width, height, small: name.into(), large: name.into() })
        .collect();
    let next = from + FEW;
    Found { next: (next < all.len()).then_some(next), gifs: all.into_iter().skip(from).take(FEW).collect() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped like an answer of GIPHY, with nothing of theirs in it.
    const ANSWER: &str = r#"{
      "data": [
        {"type":"gif","id":"aB3xY","title":"Dancing Goat GIF by Example","alt_text":"A goat dances on a rock","images":{
          "original":{"height":"270","width":"480","size":"2100000","url":"https://media1.giphy.com/media/aB3xY/giphy.gif","mp4_size":"310000","mp4":"https://media1.giphy.com/media/aB3xY/giphy.mp4","frames":"25"},
          "fixed_width":{"height":"113","width":"200","url":"https://media1.giphy.com/media/aB3xY/200w.gif","mp4_size":"41000","mp4":"https://media1.giphy.com/media/aB3xY/200w.mp4"},
          "downsized_small":{"height":"200","width":"355","mp4_size":"90000","mp4":"https://media1.giphy.com/media/aB3xY/giphy-downsized-small.mp4"},
          "original_still":{"height":"270","width":"480","url":"https://media1.giphy.com/media/aB3xY/giphy_s.gif"}}},
        {"type":"gif","id":"heavy1","title":"  ","images":{
          "original":{"height":400,"width":400,"mp4_size":9000000,"mp4":"https://media2.giphy.com/media/heavy1/giphy.mp4"},
          "original_mp4":{"height":"400","width":"400","mp4_size":"8000000","mp4":"https://media2.giphy.com/media/heavy1/giphy-4.mp4"},
          "downsized_small":{"height":"100","width":"100","mp4_size":"150000","mp4":"https://media2.giphy.com/media/heavy1/small.mp4"},
          "preview":{"height":"150","width":"150","mp4_size":"30000","mp4":"https://media2.giphy.com/media/heavy1/preview.mp4"}}},
        {"type":"gif","id":"onlygif","title":"No film","images":{"original":{"height":"9","width":"9","url":"https://media1.giphy.com/media/onlygif/giphy.gif"}}},
        {"type":"gif","id":"elsewhere","title":"Not theirs","images":{"original":{"height":"9","width":"9","mp4":"https://giphy.com.example.org/x.mp4","mp4_size":"1"}}},
        {"type":"gif","id":"../../up","title":"Not an id","images":{"original":{"mp4":"https://media1.giphy.com/media/x/giphy.mp4"}}},
        {"type":"gif"}
      ],
      "pagination":{"total_count":2931,"count":24,"offset":24},
      "meta":{"status":200,"msg":"OK","response_id":"x"}}"#;

    #[test]
    fn answers_are_read_as_far_as_they_go() {
        let found = answer(200, ANSWER.as_bytes()).unwrap();
        let at = |file: &str| format!("https://media1.giphy.com/media/aB3xY/{file}");
        let goat = Gif { id: "aB3xY".into(), title: "A goat dances on a rock".into(), width: 200, height: 113, small: at("200w.mp4"), large: at("giphy.mp4") };
        assert_eq!(found.gifs[0], goat);
        // Of a heavy one the smaller version is sent; one without a title still has a name.
        let heavy = &found.gifs[1];
        assert_eq!((heavy.title.as_str(), heavy.large.ends_with("/small.mp4"), heavy.small.ends_with("/small.mp4")), ("GIF", true, true));
        assert_eq!(found.gifs.len(), 2, "without a film, from elsewhere, or with an id that is none");
        assert_eq!(found.next, Some(48));
    }

    #[test]
    fn the_end_of_a_search_is_known() {
        let page = |page: &str| answer(200, format!(r#"{{"data":[],"pagination":{page}}}"#).as_bytes()).unwrap().next;
        assert_eq!(page(r#"{"total_count":30,"count":6,"offset":24}"#), None);
        assert_eq!(page(r#"{"total_count":0,"count":0,"offset":0}"#), None);
        assert_eq!(page(r#"{"total_count":99999,"count":24,"offset":4980}"#), None, "GIPHY goes no further");
        assert_eq!(page(r#"{"count":24,"offset":0}"#), Some(24), "the total is missing");
        assert_eq!(page("{}"), None);
    }

    #[test]
    fn refusals_say_what_to_do() {
        for (status, trouble) in [(401, Trouble::Key), (403, Trouble::Key), (429, Trouble::Often), (500, Trouble::Away), (301, Trouble::Away)] {
            assert_eq!(answer(status, br#"{"meta":{"status":403,"msg":"Forbidden"}}"#), Err(trouble), "{status}");
        }
        for broken in ["", "<html>", "{}", r#"{"data":7}"#] {
            assert_eq!(answer(200, broken.as_bytes()), Err(Trouble::Away), "{broken}");
        }
    }

    #[test]
    fn questions_say_no_more_than_they_have_to() {
        let key = "k".repeat(32);
        let end = |from: usize| format!("api_key={key}&limit=24&offset={from}&rating=pg-13");
        assert_eq!(question(&key, "  ", 0), format!("https://api.giphy.com/v1/gifs/trending?{}", end(0)));
        assert_eq!(question(&key, " happy  goat & käse ", 24), format!("https://api.giphy.com/v1/gifs/search?q=happy%20goat%20%26%20k%C3%A4se&{}", end(24)));
        let long = question(&key, &"é".repeat(80), 0);
        assert_eq!(long.matches("%C3%A9").count(), WORDS);
    }

    #[test]
    fn a_key_is_letters_and_digits() {
        assert_eq!(key("  aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF \n").as_deref(), Some("aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF"));
        for text in ["", "short", "https://developers.giphy.com", "aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0e&q=", &"a".repeat(65)] {
            assert_eq!(key(text), None, "{text}");
        }
    }

    #[test]
    fn the_made_up_account_finds_its_own_clips() {
        let first = Source::Demo.find("", 0).unwrap();
        let second = Source::Demo.find("", first.next.unwrap()).unwrap();
        assert_eq!((first.gifs.len() + second.gifs.len(), second.next), (demo::CLIPS.len(), None));
        for gif in first.gifs.iter().chain(&second.gifs) {
            assert!(Source::Demo.fetch(&gif.large).unwrap().windows(4).any(|w| w == b"ftyp"), "{}", gif.id);
        }
        assert_eq!(Source::Demo.find(" GOAT ", 0).unwrap().gifs.len(), 1);
        assert_eq!(Source::Demo.find("zebra", 0).unwrap(), Found::default());
    }
}
