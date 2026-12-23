//! `Tern-Setup-<version>.exe`: unpacks the Tern it carries into a folder of its own among the temporary
//! files, lets that Tern install itself (`tern.exe --install`), and clears up.
//!
//! `--quiet`, `--dir <folder>` and `--update <report>` are passed on, and so is the exit code: 0 when Tern is
//! installed. The last one is how a Tern that has fetched this brings itself up to date (`src/update.rs`).
#![windows_subsystem = "windows"]

mod splash;

use std::ffi::OsString;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tern_setup::{program_end, unpack};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::WaitForInputIdle;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
use windows::core::{HSTRING, w};

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--quiet");
    match run(&args, quiet) {
        Ok(code) => exit(code),
        Err(error) => {
            let text = plain(&error);
            eprintln!("{text}");
            // The Tern that started this reads there what went wrong.
            if let Some(report) = args.iter().skip_while(|a| *a != "--update").nth(1) {
                let _ = std::fs::write(report, &text);
            }
            if !quiet {
                // SAFETY: the texts live until the box is closed.
                unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Tern could not be installed"), MB_ICONERROR) };
            }
            exit(1)
        }
    }
}

fn run(args: &[OsString], quiet: bool) -> Result<i32> {
    let splash = (!quiet).then(splash::Splash::soon);
    let exe = std::fs::read(std::env::current_exe()?)?;
    let payload = program_end(&exe).map(|end| &exe[end..]).filter(|p| !p.is_empty());
    let payload = payload.ok_or_else(|| Error::new(ErrorKind::InvalidData, "This download is not complete. Please download it again."))?;

    let folder = Folder::new()?;
    unpack(payload, &folder.0)?;
    drop(exe);
    let mut tern = Command::new(folder.0.join("tern.exe")).arg("--install").args(args).spawn()?;
    if let Some(splash) = splash {
        // SAFETY: the handle belongs to `tern`, which outlives the call.
        unsafe { WaitForInputIdle(HANDLE(tern.as_raw_handle()), 20_000) };
        splash.close();
    }
    Ok(tern.wait()?.code().unwrap_or(1))
}

/// A folder nobody else has put anything in, which goes away again.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Result<Self> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let path = std::env::temp_dir().join(format!("Tern-Setup-{:x}-{:x}", std::process::id(), now.subsec_nanos()));
        // Fails if it exists: a DLL somebody left in it would be loaded by what is started there.
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        // Windows lets go of a program a moment after it has ended, and a virus scanner may take longer.
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.0).is_ok() || !Path::new(&self.0).exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// What went wrong, as a sentence.
fn plain(error: &Error) -> String {
    match error.kind() {
        ErrorKind::StorageFull => "There is not enough space on the disk with the temporary files to unpack Tern.".into(),
        ErrorKind::PermissionDenied => format!("Windows did not allow Tern to be unpacked in {}.", std::env::temp_dir().display()),
        _ => error.to_string(),
    }
}
