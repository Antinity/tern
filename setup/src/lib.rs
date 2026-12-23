//! What the setup carries behind its own program: files, packed with the compression of Windows itself.
//!
//! ```text
//! MAGIC      8 bytes
//! SHA-256   32 bytes, of all that follows
//! length     8 bytes, of all that follows this number
//! files      how many (4 bytes), then for each the length of its name (2), its name, its size (8)
//! blocks     how many (4 bytes), then for each its size packed (4) and unpacked (4)
//! the blocks themselves: the files one after another, cut into blocks that are packed on their own
//! ```
//!
//! Numbers have their smallest byte first. It begins where the last section of the program ends, not at a
//! distance from the end of the file, because a signature would be added there.

use std::ffi::c_void;
use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf};

use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::Compression::{
    COMPRESS_ALGORITHM_LZMS, COMPRESS_INFORMATION_CLASS_BLOCK_SIZE, COMPRESSOR_HANDLE, CloseCompressor, CloseDecompressor, Compress,
    CreateCompressor, CreateDecompressor, DECOMPRESSOR_HANDLE, Decompress, SetCompressorInformation,
};

const MAGIC: &[u8; 8] = b"TERNPK01";
/// Every block is unpacked by a thread of its own, so more of them are quicker and fewer are smaller.
const BLOCK: usize = 24 << 20;

/// A name as it goes into the payload and the content of that file.
pub type Entry = (String, Vec<u8>);

fn damaged() -> Error {
    Error::new(ErrorKind::InvalidData, "This download is damaged. Please download it again.")
}

fn sha256(data: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    // SAFETY: the algorithm is one that is always open, and the output has the length of its hash.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.ok()?;
    Ok(out)
}

fn pack_block(raw: &[u8]) -> Result<Vec<u8>> {
    let mut handle = COMPRESSOR_HANDLE::default();
    let window = BLOCK as u32;
    // A little more than the content has room for one that cannot be made smaller.
    let mut out = vec![0; raw.len() + raw.len() / 8 + 4096];
    let mut size = 0;
    // SAFETY: the pointers are to live values and buffers whose lengths are passed along.
    unsafe {
        CreateCompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle)?;
        let packed = SetCompressorInformation(handle, COMPRESS_INFORMATION_CLASS_BLOCK_SIZE, &raw const window as *const c_void, 4)
            .and_then(|()| Compress(handle, Some(raw.as_ptr().cast()), raw.len(), Some(out.as_mut_ptr().cast()), out.len(), &mut size));
        let _ = CloseCompressor(handle);
        packed?;
    }
    out.truncate(size);
    Ok(out)
}

fn unpack_block(packed: &[u8], raw: &mut [u8]) -> Result<()> {
    let mut handle = DECOMPRESSOR_HANDLE::default();
    let mut size = 0;
    // SAFETY: as above.
    let done = unsafe {
        CreateDecompressor(COMPRESS_ALGORITHM_LZMS, None, &mut handle)?;
        let done = Decompress(handle, Some(packed.as_ptr().cast()), packed.len(), Some(raw.as_mut_ptr().cast()), raw.len(), Some(&mut size));
        let _ = CloseDecompressor(handle);
        done
    };
    if done.is_err() || size != raw.len() { Err(damaged()) } else { Ok(()) }
}

/// Packs files into what is put behind the program.
pub fn pack(files: &[Entry]) -> Result<Vec<u8>> {
    let raw: Vec<u8> = files.iter().flat_map(|(_, content)| content).copied().collect();
    let blocks = std::thread::scope(|s| {
        let work: Vec<_> = raw.chunks(BLOCK).map(|b| s.spawn(move || Ok::<_, Error>((pack_block(b)?, b.len())))).collect();
        work.into_iter().map(|w| w.join().expect("packing does not panic")).collect::<Result<Vec<_>>>()
    })?;
    let mut rest = vec![];
    rest.extend((files.len() as u32).to_le_bytes());
    for (name, content) in files {
        rest.extend((name.len() as u16).to_le_bytes());
        rest.extend(name.as_bytes());
        rest.extend((content.len() as u64).to_le_bytes());
    }
    rest.extend((blocks.len() as u32).to_le_bytes());
    for (packed, size) in &blocks {
        rest.extend((packed.len() as u32).to_le_bytes());
        rest.extend((*size as u32).to_le_bytes());
    }
    for (packed, _) in &blocks {
        rest.extend(packed);
    }
    let mut body = (rest.len() as u64).to_le_bytes().to_vec();
    body.append(&mut rest);
    let mut out = MAGIC.to_vec();
    out.extend(sha256(&body)?);
    out.append(&mut body);
    Ok(out)
}

/// Takes numbers and pieces from the front, and says "damaged" where there is too little.
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (piece, rest) = self.0.split_at_checked(n).ok_or_else(damaged)?;
        self.0 = rest;
        Ok(piece)
    }
    fn number<const N: usize>(&mut self) -> Result<usize> {
        let mut all = [0; 8];
        all[..N].copy_from_slice(self.take(N)?);
        Ok(u64::from_le_bytes(all) as usize)
    }
}

/// Unpacks what [`pack`] made into a folder.
pub fn unpack(payload: &[u8], into: &Path) -> Result<()> {
    let mut r = Reader(payload);
    if r.take(8)? != MAGIC {
        return Err(damaged());
    }
    let sum = r.take(32)?;
    // A signature may follow, so what counts is the length that is written here.
    let length = Reader(r.0).number::<8>()?;
    let body = r.take(length.checked_add(8).ok_or_else(damaged)?)?;

    let mut r = Reader(&body[8..]);
    let mut files = vec![];
    for _ in 0..r.number::<4>()? {
        let length = r.number::<2>()?;
        let name = PathBuf::from(std::str::from_utf8(r.take(length)?).map_err(|_| damaged())?);
        if !name.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(damaged());
        }
        files.push((name, r.number::<8>()?));
    }
    let mut blocks = vec![];
    for _ in 0..r.number::<4>()? {
        blocks.push((r.number::<4>()?, r.number::<4>()?));
    }
    let total: usize = blocks.iter().map(|b| b.1).sum();
    if total != files.iter().map(|f| f.1).sum() {
        return Err(damaged());
    }
    let mut raw = vec![0; total];
    std::thread::scope(|s| {
        let whole = s.spawn(|| sha256(body));
        let mut work = vec![];
        let mut room = raw.as_mut_slice();
        for &(packed, size) in &blocks {
            let (packed, place) = (r.take(packed)?, room.split_off_mut(..size).ok_or_else(damaged)?);
            work.push(s.spawn(move || unpack_block(packed, place)));
        }
        let sound = whole.join().expect("hashing does not panic")? == sum;
        for w in work {
            w.join().expect("unpacking does not panic")?;
        }
        if sound { Ok(()) } else { Err(damaged()) }
    })?;
    let mut rest = raw.as_slice();
    for (name, size) in files {
        let path = into.join(name);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let (content, more) = rest.split_at(size);
        std::fs::write(path, content)?;
        rest = more;
    }
    Ok(())
}

/// Where the program itself ends in a file: behind the last of its sections.
pub fn program_end(exe: &[u8]) -> Option<usize> {
    let number = |at: usize, n: usize| exe.get(at..at + n).map(|b| b.iter().rev().fold(0usize, |v, b| v << 8 | *b as usize));
    let pe = number(0x3c, 4)?;
    if exe.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let (sections, optional) = (number(pe + 6, 2)?, number(pe + 20, 2)?);
    let table = pe + 24 + optional;
    let ends = (0..sections).map(|i| Some(number(table + i * 40 + 20, 4)? + number(table + i * 40 + 16, 4)?));
    ends.collect::<Option<Vec<_>>>()?.into_iter().max().filter(|end| *end <= exe.len())
}

/// The files of a folder and of the folders in it, named as they are found from there.
pub fn files_in(folder: &Path) -> Result<Vec<Entry>> {
    fn walk(folder: &Path, prefix: &str, out: &mut Vec<Entry>) -> Result<()> {
        let mut found = std::fs::read_dir(folder)?.collect::<Result<Vec<_>>>()?;
        found.sort_by_key(|e| e.file_name());
        for e in found {
            let name = e.file_name().into_string().map_err(|n| Error::other(format!("{} cannot be packed", n.display())))?;
            let name = format!("{prefix}{name}");
            if e.file_type()?.is_dir() {
                walk(&e.path(), &format!("{name}/"), out)?;
            } else {
                out.push((name, std::fs::read(e.path())?));
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(folder, "", &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tern-pack-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Something that packs well, something that does not, an empty file and more than one block.
    fn some() -> Vec<Entry> {
        let mut seed = 7u32;
        let noise = (0..300_000).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        });
        vec![
            ("tern.exe".into(), b"tern ".iter().copied().cycle().take(BLOCK + 1234).collect()),
            ("licenses/größe.txt".into(), noise.collect()),
            ("empty".into(), vec![]),
        ]
    }

    #[test]
    fn what_is_packed_comes_out_again() {
        let (files, dir) = (some(), Temp::new("round"));
        let mut packed = pack(&files).unwrap();
        assert!(packed.len() < 400_000, "{} bytes", packed.len());
        // As a signature would.
        packed.extend([1, 2, 3]);
        unpack(&packed, &dir.0).unwrap();
        let mut out = files_in(&dir.0).unwrap();
        out.sort();
        let mut files = files;
        files.sort();
        assert!(out == files);
    }

    #[test]
    fn damage_is_noticed_and_nothing_is_written() {
        let packed = pack(&some()).unwrap();
        let try_it = |bytes: &[u8], name: &str| {
            let dir = Temp::new(name);
            let error = unpack(bytes, &dir.0).unwrap_err();
            assert!(error.to_string().contains("damaged"), "{name}: {error}");
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0, "{name}");
        };
        try_it(&packed[..packed.len() - 1], "cut");
        try_it(b"", "nothing");
        try_it(b"TERNPK01", "only the beginning");
        // The beginning, the hash, the length, a name, and the blocks.
        for at in [0, 9, 41, 60, packed.len() / 2, packed.len() - 1] {
            let mut bad = packed.clone();
            bad[at] ^= 0x10;
            try_it(&bad, "flipped");
        }
    }

    #[test]
    fn names_never_lead_out_of_the_folder() {
        for name in ["../x", "a/../../x", "/x", "C:/x", "C:x", "\\\\server\\x"] {
            let dir = Temp::new("out");
            let packed = pack(&[(name.into(), vec![1])]).unwrap();
            assert!(unpack(&packed, &dir.0).is_err(), "{name}");
        }
    }

    #[test]
    fn the_program_ends_where_its_sections_do() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let end = program_end(&exe).unwrap();
        assert!(end > 1000 && end <= exe.len());
        let mut more = exe[..end].to_vec();
        more.extend(b"anything");
        assert_eq!(program_end(&more), Some(end));
        assert_eq!(program_end(b"MZ"), None);
        assert_eq!(program_end(&[0; 400]), None);
    }
}
