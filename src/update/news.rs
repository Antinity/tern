//! What a release says about itself: `update.json`, and beside it `update.json.sig` with the signature of its bytes.
//!
//! ```text
//! { "version": "1.2.0",
//!   "notes": ["What is new, in up to five short lines"],
//!   "setup": { "file": "Tern-Setup-1.2.0.exe", "size": 23413938, "sha256": "3a5f…" } }
//! ```
//!
//! `setup/src/bin/release.rs`, which writes both, reads them with this file too: it never signs what Tern would refuse.

use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;

pub const FILE: &str = "update.json";
pub const SIGNATURE: &str = "update.json.sig";
/// No setup is larger than this, so whoever answers in the place of GitHub cannot fill the disk.
pub const LARGEST: u64 = 300_000_000;
/// There is room for this many lines with this many letters.
pub const LINES: usize = 5;
const LETTERS: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub struct News {
    pub version: String,
    pub notes: Vec<String>,
    /// The setup: what it is called, how many bytes it has, and their SHA-256 in small hex letters.
    pub file: String,
    pub size: u64,
    pub sha256: String,
    /// The text and its signature as they came, to be checked again when they come from the disk.
    pub raw: [Vec<u8>; 2],
}

/// Reads an announcement, if it was signed with the private half of `key`. The error is a sentence.
pub fn read(text: &[u8], signature: &[u8], key: &str) -> Result<News, &'static str> {
    let signed = (|| {
        let (key, sealed) = (unbase64(key.as_bytes())?, unbase64(signature)?);
        UnparsedPublicKey::new(&ED25519, key).verify(text, &sealed).ok()
    })();
    if signed.is_none() {
        return Err("The news of a new version is not signed by the maker of Tern, so it was ignored.");
    }
    let news = parse(text).ok_or("The news of a new version cannot be read by this one. Get it from the page of the project.")?;
    Ok(News { raw: [text.to_vec(), signature.to_vec()], ..news })
}

fn parse(text: &[u8]) -> Option<News> {
    let all: Value = serde_json::from_slice(text).ok()?;
    let word = |v: &Value| v.as_str().map(str::to_owned);
    let setup = &all["setup"];
    let news = News {
        version: word(&all["version"])?,
        notes: all["notes"].as_array().into_iter().flatten().filter_map(|n| line(n.as_str()?)).take(LINES).collect(),
        file: word(&setup["file"])?,
        size: setup["size"].as_u64()?,
        sha256: word(&setup["sha256"])?,
        raw: Default::default(),
    };
    let hex = news.sha256.len() == 64 && news.sha256.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    (hex && is_name(&news.file) && (1..=LARGEST).contains(&news.size)).then_some(news)
}

/// Whether a setup may be called this. It becomes the end of an address and the name of a file: nothing in it may
/// lead anywhere else, and with this beginning it cannot be one of the names Windows keeps for devices.
pub fn is_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    name.len() <= 80 && name.starts_with("Tern-") && name.ends_with(".exe") && name.chars().all(plain)
}

/// One line of what is new.
fn line(text: &str) -> Option<String> {
    let text: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let text = text.trim();
    match text.char_indices().nth(LETTERS) {
        _ if text.is_empty() => None,
        Some((end, _)) => Some(format!("{}…", text[..end].trim_end())),
        None => Some(text.to_owned()),
    }
}

/// The numbers of a version, or nothing if there is anything else in it, such as "-beta".
pub fn numbers(version: &str) -> Option<[u32; 4]> {
    let mut out = [0; 4];
    for (i, part) in version.split('.').enumerate() {
        // A plus sign would be a number too.
        let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        *out.get_mut(i)? = digits.then(|| part.parse().ok()).flatten()?;
    }
    Some(out)
}

pub fn is_newer(version: &str, than: &str) -> bool {
    numbers(version).zip(numbers(than)).is_some_and(|(a, b)| a > b)
}

/// Undoes base64, with the signs at its end that make the length come out even.
fn unbase64(text: &[u8]) -> Option<Vec<u8>> {
    let text = text.trim_ascii();
    let data = text.strip_suffix(b"==").or_else(|| text.strip_suffix(b"=")).unwrap_or(text);
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0);
    for c in data {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        (bits, held) = (bits << 6 | value as u32, held + 6);
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    text.len().is_multiple_of(4).then_some(out)
}

#[cfg(test)]
pub mod tests {
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    const LETTERS64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn base64(bytes: &[u8]) -> String {
        let mut out = String::new();
        for part in bytes.chunks(3) {
            let all = part.iter().chain(&[0, 0]).take(3).fold(0u32, |all, b| all << 8 | *b as u32);
            for i in 0..4 {
                out.push(if i <= part.len() { LETTERS64[(all >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
            }
        }
        out
    }

    /// Whoever releases Tern: the key, and the public half as it is kept in the repository.
    pub fn maker() -> (Ed25519KeyPair, String) {
        let made = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(made.as_ref()).unwrap();
        let public = format!("{}\r\n", base64(key.public_key().as_ref()));
        (key, public)
    }

    pub fn sign(key: &Ed25519KeyPair, text: &str) -> String {
        format!("{}\n", base64(key.sign(text.as_bytes()).as_ref()))
    }

    pub fn announcement(version: &str, file: &str, content: &[u8]) -> String {
        let sha256: String = ring::digest::digest(&ring::digest::SHA256, content).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        serde_json::json!({
            "version": version, "notes": ["One thing", "Another"], "later": { "unknown": 1 },
            "setup": { "file": file, "size": content.len(), "sha256": sha256 },
        })
        .to_string()
    }

    #[test]
    fn numbers_are_compared_as_numbers() {
        for (new, old) in [("1.10", "1.9"), ("1.10.0", "1.9.9"), ("2.0.0", "1.99.99"), ("1.2.1", "1.2"), ("1.2.0.1", "1.2.0")] {
            assert!(is_newer(new, old) && !is_newer(old, new), "{new} and {old}");
        }
        assert!(!is_newer("1.2", "1.2.0") && !is_newer("1.2.0", "1.2.0"), "the same");
        for odd in ["", "1.", ".1", "1..2", "v2.0", "2.0-beta", "2.0.0-rc.1", "2.0+7", "+2.0", "2.0 ", "1.2.3.4.5", "99999999999.0", "٢.0"] {
            assert_eq!(numbers(odd), None, "{odd}");
            assert!(!is_newer(odd, "1.0") && !is_newer("9.0", odd), "{odd}");
        }
    }

    #[test]
    fn only_what_the_maker_signed_is_read() {
        let (key, public) = maker();
        let text = announcement("1.2.0", "Tern-Setup-1.2.0.exe", b"setup");
        let sealed = sign(&key, &text);
        let news = read(text.as_bytes(), sealed.as_bytes(), &public).unwrap();
        assert_eq!((news.version.as_str(), news.file.as_str(), news.size), ("1.2.0", "Tern-Setup-1.2.0.exe", 5));
        assert_eq!(news.notes, ["One thing", "Another"]);
        assert_eq!(news.raw, [text.clone().into_bytes(), sealed.clone().into_bytes()]);

        let refused = |text: &[u8], sealed: &[u8], key: &str| read(text, sealed, key).unwrap_err().contains("not signed");
        // One byte changed, wherever it is.
        for at in 0..text.len() {
            let mut other = text.clone().into_bytes();
            other[at] ^= 1;
            assert!(refused(&other, sealed.as_bytes(), &public), "byte {at}");
        }
        assert!(refused(text.as_bytes(), sealed.as_bytes(), &maker().1), "somebody else's key");
        assert!(refused(text.as_bytes(), sign(&maker().0, &text).as_bytes(), &public), "signed by somebody else");
        for odd in ["", "=", "====", "not base64!", &sealed[..40]] {
            assert!(refused(text.as_bytes(), odd.as_bytes(), &public), "{odd:?}");
            assert!(refused(text.as_bytes(), sealed.as_bytes(), odd), "{odd:?} as the key");
        }
    }

    #[test]
    fn a_name_leads_nowhere_else() {
        assert!(is_name("Tern-Setup-1.2.0.exe"));
        let long = format!("Tern-{}.exe", "a".repeat(80));
        for name in [
            "", ".", "..", "..exe", "../Tern-Setup.exe", "Tern-../../x.exe", "Tern-Setup\\x.exe", "C:Tern-Setup.exe", "Tern-Setup.exe:x.exe",
            "Tern-Setup 1.exe", "Tern-Setup%2e.exe", "Tern-Setup?.exe", "Tern-Setup#.exe", "Tern-Größe.exe", "Tern-Setup.exe\0.exe", "Tern-Setup.bat",
            "Tern-Setup.exe.", "nul.exe", "tern.exe", "Tern_Setup.exe", &long,
        ] {
            assert!(!is_name(name), "{name:?}");
            assert_eq!(parse(announcement("1.2.0", name, b"x").as_bytes()), None, "{name:?}");
        }
    }

    #[test]
    fn what_makes_no_sense_is_refused_and_notes_are_kept_short() {
        let with = |change: fn(&mut Value)| {
            let mut all: Value = serde_json::from_str(&announcement("1.2.0", "Tern-Setup-1.2.0.exe", b"x")).unwrap();
            change(&mut all);
            parse(all.to_string().as_bytes())
        };
        assert!(with(|_| {}).is_some());
        assert_eq!(with(|a| a["setup"]["size"] = 0.into()), None);
        assert_eq!(with(|a| a["setup"]["size"] = (LARGEST + 1).into()), None);
        assert_eq!(with(|a| a["setup"]["size"] = "5".into()), None);
        assert_eq!(with(|a| a["setup"]["sha256"] = "abc".into()), None);
        assert_eq!(with(|a| a["setup"]["sha256"] = "A".repeat(64).into()), None);
        assert_eq!(with(|a| a["version"] = Value::Null), None);
        assert_eq!((parse(b""), parse(b"[]"), parse(b"\xff\xfe")), (None, None, None));

        assert_eq!(with(|a| a["notes"] = Value::Null).unwrap().notes, Vec::<String>::new());
        let notes = with(|a| a["notes"] = serde_json::json!([" a\nb\t", "", 7, "é".repeat(200), "4", "5", "6", "7"])).unwrap().notes;
        assert_eq!(notes.len(), LINES);
        assert_eq!((notes[0].as_str(), notes[1].chars().count(), notes[4].as_str()), ("a b", LETTERS + 1, "6"));
    }

    #[test]
    fn base64_comes_back() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE=")] {
            assert_eq!((base64(plain.as_bytes()), unbase64(coded.as_bytes())), (coded.to_owned(), Some(plain.into())));
        }
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(unbase64(base64(&all).as_bytes()), Some(all));
        assert_eq!((unbase64(b"Zm9"), unbase64(b"Zm 9v"), unbase64(b"Z=g=")), (None, None, None));
    }
}
