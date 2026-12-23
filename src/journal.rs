//! What Tern notes about its own work, in a file that can go along with the report of a problem.
//!
//! This session's is `tern.log` in the folder of the profile; that of the one before is kept beside it. Messages
//! are never noted, and of phone numbers only the last two digits, which tell them apart.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use parking_lot::Mutex;

pub const NAME: &str = "tern.log";
const BEFORE: &str = "tern.previous.log";
/// Something that goes wrong over and over must not fill the disk.
const MOST: usize = 4_000_000;

/// The file, and how much is in it.
static KEPT: Mutex<Option<(File, usize)>> = Mutex::new(None);

/// Starts noting, for now only on the terminal.
pub fn start() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,tern=info"))
        .format(|terminal, record| {
            let time = chrono::Local::now().format("%H:%M:%S%.3f");
            let line = format!("{time} {:<5} {}: {}\n", record.level(), record.target(), without_numbers(&record.args().to_string()));
            if let Some((file, size)) = KEPT.lock().as_mut().filter(|(_, size)| *size < MOST) {
                *size += line.len();
                let _ = file.write_all(line.as_bytes());
            }
            terminal.write_all(line.as_bytes())
        })
        .init();
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        log::error!("{panic}");
        usual(panic)
    }));
}

/// Goes on in a file in this folder.
pub fn keep(folder: &Path) {
    let file = folder.join(NAME);
    // There is none at the first start.
    let _ = std::fs::rename(&file, folder.join(BEFORE));
    match File::create(&file) {
        Ok(file) => {
            *KEPT.lock() = Some((file, 0));
            log::info!("Tern {} started on {}", env!("CARGO_PKG_VERSION"), chrono::Local::now().format("%d %B %Y"));
        }
        Err(error) => log::warn!("there is no log file: {error}"),
    }
}

/// Cuts phone numbers, and the ids that are made of them, down to their last two digits.
fn without_numbers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, from) = rest.split_at(at);
        let length = from.find(|c: char| !c.is_ascii_digit()).unwrap_or(from.len());
        let (number, after) = from.split_at(length);
        out += before;
        if length >= 7 {
            out.push('…');
            out += &number[length - 2..];
        } else {
            out += number;
        }
        rest = after;
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_numbers_stay_out_of_the_log() {
        assert_eq!(without_numbers("no answer from 31612345678@s.whatsapp.net:12"), "no answer from …78@s.whatsapp.net:12");
        assert_eq!(without_numbers("+49 1512 3456789, twice 1234567"), "+49 1512 …89, twice …67");
        for text in ["", "code 503 after 120000 ms", "naïve 🎈 12"] {
            assert_eq!(without_numbers(text), text);
        }
    }
}
