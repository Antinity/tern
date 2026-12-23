//! Announces a release to every Tern that is already installed (`src/update.rs`).
//!
//! ```text
//! release keygen <private file> <public file>
//!     Makes the two halves of a key, once and for all. The public one is setup/update.pub in the repository. The
//!     private one never comes near it: whoever has it can put a program on the computer of everybody who uses Tern.
//! release announce <private file> <setup.exe> <version> <notes.txt> <folder>
//!     Writes update.json and update.json.sig into the folder. Both go beside the setup on the page of the release.
//!     There is a line in the notes for each thing that is new, five at most.
//! ```

#[path = "../../../src/update/news.rs"]
#[allow(dead_code)]
mod news;

use std::fs::{self, File};
use std::io::{Error, Result, Write as _};
use std::path::Path;
use std::process::ExitCode;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair as _};

/// What every Tern of this version checks the next announcement with.
const PUBLIC: &str = include_str!("../../update.pub");

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        ["keygen", private, public] => keygen(Path::new(private), Path::new(public)),
        ["announce", private, setup, version, notes, folder] => {
            announce(Path::new(private), Path::new(setup), version, Path::new(notes), Path::new(folder), PUBLIC)
        }
        _ => Err(wrong("usage: release keygen <private file> <public file>\n       release announce <private file> <setup.exe> <version> <notes.txt> <folder>")),
    };
    let Err(error) = done else { return ExitCode::SUCCESS };
    eprintln!("{error}");
    ExitCode::FAILURE
}

fn wrong(text: impl Into<String>) -> Error {
    Error::other(text.into())
}

/// Never over a file that is there: without the old private half no Tern out there would take another update.
fn keygen(private: &Path, public: &Path) -> Result<()> {
    for file in [private, public] {
        if file.exists() {
            return Err(wrong(format!("{} exists already and is not overwritten", file.display())));
        }
    }
    let made = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).map_err(|_| wrong("Windows gave no random numbers"))?;
    let key = Ed25519KeyPair::from_pkcs8(made.as_ref()).map_err(|e| wrong(e.to_string()))?;
    // It has a folder of its own, which is not there the first time.
    private.parent().map_or(Ok(()), fs::create_dir_all)?;
    for (file, half) in [(private, made.as_ref()), (public, key.public_key().as_ref())] {
        writeln!(File::create_new(file)?, "{}", BASE64_STANDARD.encode(half))?;
    }
    println!("Keep {} safe and secret, and put {} into the repository as setup/update.pub.", private.display(), public.display());
    Ok(())
}

fn announce(private: &Path, setup: &Path, version: &str, notes: &Path, folder: &Path, public: &str) -> Result<()> {
    let of = |file: &Path, error: Error| wrong(format!("{}: {error}", file.display()));
    let key = fs::read_to_string(private).map_err(|e| of(private, e))?;
    let key = BASE64_STANDARD.decode(key.trim()).ok().and_then(|key| Ed25519KeyPair::from_pkcs8(&key).ok());
    let key = key.ok_or_else(|| wrong(format!("{} is not a key that `release keygen` made", private.display())))?;
    let content = fs::read(setup).map_err(|e| of(setup, e))?;
    let sha256: String = digest(&SHA256, &content).as_ref().iter().map(|b| format!("{b:02x}")).collect();
    let file = setup.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let text = fs::read_to_string(notes).map_err(|e| of(notes, e))?;
    let lines: Vec<&str> = text.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.is_empty()).collect();

    if news::numbers(version).is_none() {
        return Err(wrong(format!("{version} is not a version that Tern compares: it has to be numbers with dots between them")));
    }
    if !news::is_name(file) {
        return Err(wrong(format!("{file} is not a name that Tern takes: it has to be Tern-, letters, digits, dots and dashes, and .exe")));
    }
    if lines.len() > news::LINES {
        return Err(wrong(format!("there are {} notes, and room for {}", lines.len(), news::LINES)));
    }
    let all = serde_json::json!({ "version": version, "notes": lines, "setup": { "file": file, "size": content.len(), "sha256": sha256 } });
    let text = format!("{all:#}\n");
    let signature = format!("{}\n", BASE64_STANDARD.encode(key.sign(text.as_bytes())));
    // As every Tern will do it.
    news::read(text.as_bytes(), signature.as_bytes(), public)
        .map_err(|why| wrong(format!("No Tern would take this: does {} belong to setup/update.pub? {why}", private.display())))?;
    fs::write(folder.join(news::FILE), text)?;
    fs::write(folder.join(news::SIGNATURE), signature)?;
    println!("Announced {file}, version {version}, {:.1} MB, with {} notes", content.len() as f64 / 1e6, lines.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tern-release-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn write(&self, name: &str, text: &str) -> PathBuf {
            fs::write(self.0.join(name), text).unwrap();
            self.0.join(name)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_key_is_made_once() {
        let dir = Temp::new("keys");
        let [private, public, other] = [".tern/private", "public", "other"].map(|n| dir.0.join(n));
        keygen(&private, &public).unwrap();
        let before = (fs::read(&private).unwrap(), fs::read(&public).unwrap());
        assert!(keygen(&private, &other).is_err() && keygen(&other, &public).is_err());
        assert_eq!((fs::read(&private).unwrap(), fs::read(&public).unwrap()), before);
        assert!(!other.exists(), "nor half of a new one");
    }

    #[test]
    fn tern_takes_what_is_announced_with_the_right_key_only() {
        let dir = Temp::new("announce");
        let (private, public) = (dir.0.join("private"), dir.0.join("public"));
        keygen(&private, &public).unwrap();
        let public = fs::read_to_string(public).unwrap();
        let (setup, notes) = (dir.write("Tern-Setup-1.2.0.exe", "setup"), dir.write("notes.txt", "\u{feff}One – thing.\r\n\r\n  Another.  \r\n"));
        let announce = |setup: &Path, version: &str, notes: &Path, public: &str| announce(&private, setup, version, notes, &dir.0, public);
        announce(&setup, "1.2.0", &notes, &public).unwrap();
        let read = |name: &str| fs::read(dir.0.join(name)).unwrap();
        let news = news::read(&read(news::FILE), &read(news::SIGNATURE), &public).unwrap();
        assert_eq!((news.version.as_str(), news.size, news.file.as_str()), ("1.2.0", 5, "Tern-Setup-1.2.0.exe"));
        assert_eq!(news.notes, ["One – thing.", "Another."]);

        let refused = |done: Result<()>, why: &str| assert!(done.unwrap_err().to_string().contains(why), "{why}");
        refused(announce(&setup, "1.2.0", &notes, PUBLIC), "belong to setup/update.pub");
        refused(announce(&setup, "1.2.0-beta", &notes, &public), "is not a version");
        refused(announce(&dir.write("setup 1.exe", "x"), "1.2.0", &notes, &public), "is not a name");
        refused(announce(&setup, "1.2.0", &dir.write("many.txt", "1\n2\n3\n4\n5\n6"), &public), "room for 5");
    }
}
