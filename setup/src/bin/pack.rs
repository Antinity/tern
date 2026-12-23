//! Puts a folder behind the setup program: `pack <setup.exe> <folder> <result.exe>`.

use std::io::{Error, Result};
use std::path::Path;

use tern_setup::{files_in, pack, program_end};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [setup, folder, result] = args.as_slice() else {
        return Err(Error::other("usage: pack <setup.exe> <folder> <result.exe>"));
    };
    let mut out = std::fs::read(setup)?;
    let end = program_end(&out).ok_or_else(|| Error::other(format!("{} is not a program", setup.display())))?;
    out.truncate(end);
    let files = files_in(Path::new(folder))?;
    if !files.iter().any(|(name, _)| name == "tern.exe") {
        return Err(Error::other(format!("there is no tern.exe in {}", folder.display())));
    }
    let payload = pack(&files)?;
    let raw: usize = files.iter().map(|f| f.1.len()).sum();
    println!("{} files, {:.1} MB, packed {:.1} MB", files.len(), raw as f64 / 1e6, payload.len() as f64 / 1e6);
    out.extend(payload);
    std::fs::write(result, out)
}
