//! Files and pictures that were copied elsewhere and are pasted here.

use std::path::{Path, PathBuf};

use gpui::{ClipboardEntry, ClipboardItem, ImageFormat};

pub enum Pasted {
    Files(Vec<PathBuf>),
    /// A picture, and what its file ends in.
    Picture(Vec<u8>, &'static str),
}

/// What there is to attach. Nothing leaves the paste to the text field.
pub fn read(item: &ClipboardItem) -> Option<Pasted> {
    // Office copies a picture of the text along with the text; the text is what was meant.
    let has_text = item.entries().iter().any(|e| matches!(e, ClipboardEntry::String(s) if !s.text().trim().is_empty()));
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) if !paths.paths().is_empty() => Some(Pasted::Files(paths.paths().to_vec())),
        ClipboardEntry::Image(image) if !has_text => {
            let ext = match image.format {
                ImageFormat::Png => "png",
                ImageFormat::Jpeg => "jpg",
                ImageFormat::Webp => "webp",
                ImageFormat::Gif => "gif",
                _ => return None,
            };
            Some(Pasted::Picture(image.bytes.clone(), ext))
        }
        _ => None,
    })
}

/// Writes a pasted picture to a file, which is deleted again if it is not sent. Blocking.
pub fn keep(dir: &Path, bytes: &[u8], ext: &str) -> std::io::Result<PathBuf> {
    let path = dir.join(format!("pasted-{}.{ext}", chrono::Local::now().format("%Y%m%d-%H%M%S%3f")));
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ExternalPaths, Image};

    #[test]
    fn text_goes_before_the_picture_of_it_and_files_before_both() {
        let picture = || ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, vec![1, 2]));
        let item = |entries: Vec<ClipboardEntry>| ClipboardItem { entries };
        assert!(matches!(read(&item(vec![picture()])), Some(Pasted::Picture(bytes, "png")) if bytes == [1, 2]));
        let text = || ClipboardEntry::String(gpui::ClipboardString::new("a table".into()));
        assert!(read(&item(vec![text(), picture()])).is_none());
        let files = ClipboardEntry::ExternalPaths(ExternalPaths([PathBuf::from("C:/a.jpg")].into_iter().collect()));
        assert!(matches!(read(&item(vec![text(), files])), Some(Pasted::Files(paths)) if paths == [PathBuf::from("C:/a.jpg")]));
    }
}
