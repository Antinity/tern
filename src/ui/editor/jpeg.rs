//! Writing a JPEG on several threads.
//!
//! The encoder of `image` needs two seconds for a photo of 24 million pixels. A JPEG may have places where its
//! compression begins anew, meant for readers that lost their way. So the picture is cut into bands, each of them
//! is written as a picture of its own, and their contents are joined with a mark in between. Whoever reads it gets
//! the same pixels as if it had been written in one go.

use image::codecs::jpeg::JpegEncoder;
use image::{ExtendedColorType, ImageEncoder, ImageResult, RgbImage};

use super::photo::by_rows;

/// The pixels are compressed in squares of this side.
const SQUARE: usize = 8;
/// So many rows of squares make a band, unless they are too long for the number of them to be written down.
const BAND: usize = 32;

/// The marks before the parts of a file: how large the picture is, how often it begins anew, and the pixels.
const SIZE: u8 = 0xc0;
const AGAIN: u8 = 0xdd;
const PIXELS: u8 = 0xda;

/// Where a part begins and ends. Each has a mark of two bytes and then says how long it is.
fn part(file: &[u8], mark: u8) -> Option<(usize, usize)> {
    let mut at = 2;
    while let Some(&[0xff, kind, high, low]) = file.get(at..at + 4) {
        let end = at + 2 + usize::from(u16::from_be_bytes([high, low]));
        if kind == mark {
            return Some((at, end));
        }
        at = end;
    }
    None
}

fn band(pixels: &[u8], width: usize, quality: u8, profile: Option<&[u8]>) -> ImageResult<Vec<u8>> {
    let mut file = vec![];
    let mut encoder = JpegEncoder::new_with_quality(&mut file, quality);
    if let Some(profile) = profile {
        // Without it the colours of a phone's photo would be a little pale; it is no reason to fail.
        let _ = encoder.set_icc_profile(profile.to_vec());
    }
    encoder.write_image(pixels, width as u32, (pixels.len() / (width * 3)) as u32, ExtendedColorType::Rgb8)?;
    Ok(file)
}

/// `every` squares lie between the beginnings of two files.
fn join(files: &[Vec<u8>], height: u16, every: u16) -> Option<Vec<u8>> {
    let first = files.first()?;
    let ((size, _), (pixels, _)) = (part(first, SIZE)?, part(first, PIXELS)?);
    let mut out = first[..pixels].to_vec();
    // The first one says that it is as high as all of them. That stands behind its mark, its length and one byte.
    out[size + 5..size + 7].copy_from_slice(&height.to_be_bytes());
    out.extend([0xff, AGAIN, 0, 4]);
    out.extend(every.to_be_bytes());
    out.extend(&first[pixels..first.len() - 2]);
    for (i, file) in files.iter().enumerate().skip(1) {
        out.extend([0xff, 0xd0 + ((i - 1) % 8) as u8]);
        out.extend(&file[part(file, PIXELS)?.1..file.len() - 2]);
    }
    out.extend([0xff, 0xd9]);
    Some(out)
}

pub fn write(picture: &RgbImage, quality: u8, profile: Option<&[u8]>) -> ImageResult<Vec<u8>> {
    let (width, pixels) = (picture.width() as usize, picture.as_raw().as_slice());
    let across = width.div_ceil(SQUARE);
    let high = BAND.min(usize::from(u16::MAX) / across).max(1);
    let every = high * across;
    let bands: Vec<&[u8]> = pixels.chunks((high * SQUARE * width * 3).max(1)).collect();
    let sizes = u16::try_from(picture.height()).ok().zip(u16::try_from(every).ok());
    let Some((height, every)) = sizes.filter(|_| bands.len() > 1) else { return band(pixels, width, quality, profile) };
    let mut files: Vec<Option<ImageResult<Vec<u8>>>> = bands.iter().map(|_| None).collect();
    by_rows(&mut files, 1, |first, files| {
        for (i, file) in files.iter_mut().enumerate() {
            *file = Some(band(bands[first + i], width, quality, profile.filter(|_| first + i == 0)));
        }
    });
    let files = files.into_iter().flatten().collect::<ImageResult<Vec<_>>>()?;
    join(&files, height, every).map_or_else(|| band(pixels, width, quality, profile), Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageDecoder;

    #[test]
    fn bands_that_are_joined_are_the_same_picture() {
        // Something with noise in it, and with sizes that do not end with a square or a band.
        for (w, h) in [(203, 611), (1000, 256), (64, 2100), (7, 5)] {
            let picture = RgbImage::from_fn(w, h, |x, y| {
                let noise = (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761) >> 27;
                image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8 ^ noise as u8, (noise * 6) as u8])
            });
            let (joined, whole) = (write(&picture, 93, None).unwrap(), band(picture.as_raw(), w as usize, 93, None).unwrap());
            let read = |file: &[u8]| image::load_from_memory_with_format(file, image::ImageFormat::Jpeg).unwrap().to_rgb8();
            assert!(read(&joined) == read(&whole), "{w} x {h}");
            assert_eq!(part(&joined, AGAIN).is_some(), h > (BAND * SQUARE) as u32);
        }
    }

    #[test]
    fn what_the_colours_mean_is_written_once() {
        let picture = RgbImage::from_pixel(300, 900, image::Rgb([200, 30, 40]));
        let file = write(&picture, 90, Some(b"a profile of colours")).unwrap();
        assert_eq!(file.windows(20).filter(|w| *w == b"a profile of colours").count(), 1);
        let mut decoder = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(file)).unwrap();
        assert_eq!(decoder.dimensions(), (300, 900));
        assert_eq!(decoder.icc_profile().unwrap().as_deref(), Some(b"a profile of colours".as_slice()));
    }
}
