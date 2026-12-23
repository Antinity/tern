//! The icon of Tern: the ones it comes with, a picture of one's own, and the places that show it.
//!
//! A running program can say what its window, its sign beside the clock and its notifications look like. The
//! program file and the shortcuts to it keep the icon they were built with, whatever is chosen here.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, AppContext, Asset, Global, IntoElement, ParentElement, PathPromptOptions, RenderImage, RenderOnce, SharedString, Styled, Task,
    Window, div, img, prelude::FluentBuilder, px,
};
use image::{RgbaImage, imageops};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use crate::platform;
use crate::settings::{ActiveSettings, SettingsGlobal, change, hex};
use crate::theme::choice;

choice!(
    /// What Tern looks like on the taskbar. scripts/icons.py draws all but the last, which is the person's own.
    /// WhatsApp's logo is not among them: it is a trademark, and Tern is not made by WhatsApp.
    AppIcon { #[default] Tern = "Tern", Green = "Green", Blue = "Blue", Sunset = "Sunset", Mono = "Mono", Bubble = "Bubble",
        Own = "Your own" });

/// How wide the large pictures are, and the copy that is kept of one's own.
const SIDE: u32 = 256;
/// Up to this width an icon is taken from the picture that is drawn for small sizes, which is 64 wide.
const SMALL: u32 = 48;
/// The least a picture of one's own may be wide and high, and the most it may have in pixels and in bytes.
const LEAST: u32 = 64;
const MOST_PIXELS: u64 = 64_000_000;
const MOST_BYTES: u64 = 20 * 1024 * 1024;

struct Icons {
    /// The folder of the profile, where one's own picture is kept.
    root: PathBuf,
    own: Option<Arc<RgbaImage>>,
    /// Counts the pictures of one's own, so that what was made from the last one is not taken for this one.
    turn: usize,
    reading: bool,
    /// Why the last file cannot be the icon.
    problem: Option<SharedString>,
    window: Option<isize>,
    /// What Windows was told and in which sizes, and the icons it was given, which it does not copy.
    told: Option<(AppIcon, usize, [u32; 2])>,
    given: Vec<platform::Icon>,
    telling: Option<Task<()>>,
}
impl Global for Icons {}

/// Reads the picture of one's own, if there is one. Windows hears of the icon only from [`follow`].
pub fn install(root: PathBuf, cx: &mut App) {
    let own = image::open(kept(&root)).ok().map(|p| Arc::new(fit(p.into_rgba8(), SIDE)));
    cx.set_global(Icons { root, own, turn: 0, reading: false, problem: None, window: None, told: None, given: vec![], telling: None });
}

fn kept(root: &Path) -> PathBuf {
    root.join("icon.png")
}

/// The icon in use. The picture of one's own may be gone from its folder.
pub fn now(cx: &App) -> AppIcon {
    match cx.settings().icon {
        AppIcon::Own if !has_own(cx) => AppIcon::default(),
        icon => icon,
    }
}
pub fn has_own(cx: &App) -> bool {
    cx.global::<Icons>().own.is_some()
}
pub fn is_reading(cx: &App) -> bool {
    cx.global::<Icons>().reading
}
pub fn problem(cx: &App) -> Option<SharedString> {
    cx.global::<Icons>().problem.clone()
}

// ---- pictures ---------------------------------------------------------------------------------

/// The picture an icon of this width is made from.
fn picture(icon: AppIcon, side: u32, own: Option<&RgbaImage>) -> Option<RgbaImage> {
    let name = match icon {
        AppIcon::Tern => "tern",
        AppIcon::Green => "green",
        AppIcon::Blue => "blue",
        AppIcon::Sunset => "sunset",
        AppIcon::Mono => "mono",
        AppIcon::Bubble => "bubble",
        AppIcon::Own => return own.cloned(),
    };
    let file = crate::assets::Assets::get(&format!("app/{name}{}.png", if side <= SMALL { "-small" } else { "" }))?;
    Some(image::load_from_memory(&file.data).ok()?.into_rgba8())
}

/// A picture in the middle of a square of `side` pixels: whole, as it is, and with nothing around it.
fn fit(mut picture: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = picture.dimensions();
    if (w, h) == (side, side) {
        return picture;
    }
    let longest = w.max(h).max(1) as u64;
    let scaled = |v: u32| ((v as u64 * side as u64 + longest / 2) / longest).max(1) as u32;
    // A colour counts by how much it covers. What is transparent has one too, and would darken the edges.
    for p in picture.pixels_mut() {
        let a = p.0[3] as u32;
        p.0[..3].iter_mut().for_each(|c| *c = ((*c as u32 * a + 127) / 255) as u8);
    }
    let mut small = imageops::resize(&picture, scaled(w), scaled(h), imageops::FilterType::CatmullRom);
    for p in small.pixels_mut().filter(|p| p.0[3] > 0) {
        let a = p.0[3] as u32;
        p.0[..3].iter_mut().for_each(|c| *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8);
    }
    let mut square = RgbaImage::new(side, side);
    let start = |v: u32| ((side - v) / 2) as i64;
    imageops::replace(&mut square, &small, start(small.width()), start(small.height()));
    square
}

fn png(picture: &RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    // Writing to memory cannot fail.
    let _ = picture.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

/// Reads a file somebody wants as the icon. The error is a sentence.
fn read(path: &Path) -> Result<RgbaImage, String> {
    use image::ImageDecoder;
    const UNREADABLE: &str = "That file is not a picture Tern can show. Try a PNG, JPEG or WebP.";
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MOST_BYTES) {
        return Err("That file is larger than 20 MB. Save the picture smaller and try again.".into());
    }
    let reader = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(|_| UNREADABLE)?;
    let mut decoder = reader.into_decoder().map_err(|_| UNREADABLE)?;
    let (w, h) = decoder.dimensions();
    if w.min(h) < LEAST {
        return Err(format!("That picture is only {w} × {h} pixels. An icon needs at least {LEAST} × {LEAST}."));
    }
    // A small file can unfold to more than there is memory for.
    if w as u64 * h as u64 > MOST_PIXELS {
        return Err(format!("That picture is {w} × {h} pixels, which is too many. Save it smaller and try again."));
    }
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder).map_err(|_| UNREADABLE)?;
    picture.apply_orientation(orientation);
    Ok(fit(picture.into_rgba8(), SIDE))
}

// ---- choosing ---------------------------------------------------------------------------------

pub fn set(icon: AppIcon, cx: &mut App) {
    cx.global_mut::<Icons>().problem = None;
    change(cx, |s| s.icon = icon);
    cx.refresh_windows()
}

/// Asks for a picture to be the icon.
pub fn choose(window: &mut Window, cx: &mut App) {
    let asked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Use as icon".into()) });
    window
        .spawn(cx, async move |cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            cx.update(|_, cx| take(path, cx)).ok();
        })
        .detach();
}

/// Makes the picture in a file the icon and keeps a copy of it, or says why it cannot be one.
pub fn take(path: PathBuf, cx: &mut App) {
    let icons = cx.global_mut::<Icons>();
    (icons.reading, icons.problem) = (true, None);
    let to = kept(&icons.root);
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let taken = cx.background_spawn(async move {
            let picture = read(&path)?;
            // A crash never leaves half a picture under the name that is looked for.
            let part = to.with_extension("part");
            let saved = std::fs::write(&part, png(&picture)).and_then(|()| std::fs::rename(&part, &to));
            saved.map_err(|error| format!("The picture could not be saved: {error}"))?;
            Ok::<_, String>(picture)
        });
        let taken = taken.await;
        cx.update(|cx| {
            let icons = cx.global_mut::<Icons>();
            icons.reading = false;
            match taken {
                Ok(picture) => {
                    (icons.own, icons.turn) = (Some(Arc::new(picture)), icons.turn + 1);
                    change(cx, |s| s.icon = AppIcon::Own);
                    // Where it was one's own already, the settings are the same as before.
                    tell(cx)
                }
                Err(why) => icons.problem = Some(why.into()),
            }
            cx.refresh_windows()
        });
    })
    .detach();
}

/// Forgets the picture of one's own. Where it was the icon, that is the one Tern comes with again.
pub fn remove(cx: &mut App) {
    let icons = cx.global_mut::<Icons>();
    if let Err(error) = std::fs::remove_file(kept(&icons.root)) {
        log::warn!("the icon of one's own: {error}");
    }
    (icons.own, icons.problem) = (None, None);
    change(cx, |s| {
        if s.icon == AppIcon::Own {
            s.icon = AppIcon::default()
        }
    });
    cx.refresh_windows();
}

// ---- in Windows -------------------------------------------------------------------------------

/// The icon beside the clock.
pub fn beside_the_clock(cx: &App) -> Option<RgbaImage> {
    let side = platform::tray_side();
    picture(now(cx), side, cx.global::<Icons>().own.as_deref()).map(|p| fit(p, side))
}

/// Tells Windows which icon the program has, now and whenever another one is chosen. The window of a call needs
/// none: it is neither on the taskbar nor among the windows Alt+Tab shows.
pub fn follow(window: &Window, cx: &mut App) {
    cx.global_mut::<Icons>().window = platform::handle(window);
    tell(cx);
    cx.observe_global::<SettingsGlobal>(tell).detach();
}

/// The same once more, for a window that has just been opened.
pub fn again(cx: &mut App) {
    if cx.try_global::<Icons>().is_some_and(|i| i.window.is_some()) {
        cx.global_mut::<Icons>().told = None;
        tell(cx);
    }
}

fn tell(cx: &mut App) {
    let icon = now(cx);
    let icons = cx.global_mut::<Icons>();
    let Some(window) = icons.window else { return };
    // They differ on a monitor with another scale. A window that was moved there saved its place, which leads here.
    let sides = platform::icon_sides(window);
    let what = (icon, icons.turn, sides);
    if icons.told.replace(what) == Some(what) {
        return;
    }
    let (own, root) = (icons.own.clone(), icons.root.clone());
    // Another choice made before this one is through takes its place.
    let telling = cx.spawn(async move |cx| {
        let made = cx.background_spawn(async move {
            let make = |from, side| picture(icon, from, own.as_deref()).map(|p| png(&fit(p, side)));
            // On a notification it is as small as beside the clock.
            if let Some(Err(error)) = make(SMALL, 64).map(|p| put_on_notifications(&root, &p)) {
                log::warn!("the icon on notifications: {error:#}");
            }
            sides.map(|side| (side, make(side, side)))
        });
        let made = made.await.map(|(side, png)| platform::Icon::new(&png?, side));
        let [Some(small), Some(large)] = made else { return log::warn!("Windows did not take the icon") };
        // Windows calls into the window here, so the app must not be in the middle of an update.
        platform::wear(window, &small, &large);
        for other in cx.update(crate::ui::popout::handles) {
            platform::wear(other, &small, &large);
        }
        cx.update(|cx| {
            if let Some(picture) = beside_the_clock(cx) {
                crate::tray::set_icon(picture, cx);
            }
            // Only now does nothing show the ones it had before.
            cx.global_mut::<Icons>().given = vec![small, large];
        });
    });
    cx.global_mut::<Icons>().telling = Some(telling);
}

/// Windows reads this one from a file. Another icon gets another name, in case Windows remembers the picture.
fn put_on_notifications(root: &Path, png: &[u8]) -> anyhow::Result<()> {
    const NAME: &str = "notification-";
    let name = format!("{NAME}{}.png", &hex(&sha2::Sha256::digest(png))[..8]);
    std::fs::write(root.join(&name), png)?;
    platform::set_notification_icon(&root.join(&name))?;
    for file in std::fs::read_dir(root)?.flatten() {
        let other = file.file_name();
        if other.to_string_lossy().starts_with(NAME) && other != *name {
            let _ = std::fs::remove_file(file.path());
        }
    }
    Ok(())
}

// ---- in the app -------------------------------------------------------------------------------

/// Pictures in the size they are drawn at, because the toolkit makes a large one small without care.
struct Drawn;
impl Asset for Drawn {
    /// Which icon, how many pixels wide, and the turn of one's own.
    type Source = (AppIcon, u32, usize);
    type Output = Option<Arc<RenderImage>>;

    fn load((icon, side, _): Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let own = cx.global::<Icons>().own.clone();
        async move {
            // In a window an icon has the air around it that it has on the desktop, however small it is.
            let mut picture = fit(picture(icon, SIDE, own.as_deref())?, side);
            // The toolkit wants blue first.
            picture.pixels_mut().for_each(|p| p.0.swap(0, 2));
            Some(Arc::new(RenderImage::new([image::Frame::new(picture)])))
        }
    }
}

/// The icon in use, where Tern shows itself.
pub fn mark(side: f32) -> Mark {
    Mark { icon: None, side }
}
/// Any of them, to choose from.
pub fn sample(icon: AppIcon, side: f32) -> Mark {
    Mark { icon: Some(icon), side }
}

#[derive(IntoElement)]
pub struct Mark {
    icon: Option<AppIcon>,
    side: f32,
}
impl RenderOnce for Mark {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let icon = self.icon.unwrap_or_else(|| now(cx));
        let turn = if icon == AppIcon::Own { cx.global::<Icons>().turn } else { 0 };
        let pixels = (self.side * window.scale_factor()).round().max(1.) as u32;
        let picture = window.use_asset::<Drawn>(&(icon, pixels, turn), cx).flatten();
        div().flex_none().size(px(self.side)).when_some(picture, |el, p| el.child(img(p).size_full()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    const RED: Rgba<u8> = Rgba([200, 30, 30, 255]);
    const CLEAR: u8 = 0;

    #[test]
    fn a_picture_is_fitted_whole_into_the_square() {
        // Wide, high and square, larger and smaller than the icon.
        for (w, h) in [(400, 200), (100, 200), (64, 64), (3000, 70), (256, 256)] {
            let square = fit(RgbaImage::from_pixel(w, h, RED), SIDE);
            assert_eq!(square.dimensions(), (SIDE, SIDE));
            let filled = |at: fn(u32) -> (u32, u32)| (0..SIDE).filter(|i| square.get_pixel(at(*i).0, at(*i).1).0[3] > 127).count() as f32;
            let (across, down) = (filled(|i| (i, SIDE / 2)), filled(|i| (SIDE / 2, i)));
            let longest = w.max(h) as f32;
            assert!((across - SIDE as f32 * w as f32 / longest).abs() <= 1., "{w} × {h} is {across} wide");
            assert!((down - SIDE as f32 * h as f32 / longest).abs() <= 1., "{w} × {h} is {down} high");
            assert_eq!(*square.get_pixel(SIDE / 2, SIDE / 2), RED);
            if w != h {
                assert_eq!(square.get_pixel(0, 0).0[3], CLEAR, "nothing is around it");
            }
        }
    }

    #[test]
    fn transparent_edges_do_not_turn_dark() {
        // What is transparent is black in most files.
        let picture = RgbaImage::from_fn(300, 300, |x, _| if x < 150 { RED } else { Rgba([0, 0, 0, 0]) });
        let small = fit(picture, 16);
        let seen = small.pixels().filter(|p| p.0[3] > 8);
        assert!(seen.clone().count() >= 128);
        for p in seen {
            assert!(p.0[0].abs_diff(200) < 12 && p.0[1].abs_diff(30) < 12, "{p:?}");
        }
    }

    #[test]
    fn every_icon_has_both_pictures() {
        for &icon in AppIcon::ALL.iter().filter(|i| **i != AppIcon::Own) {
            assert_eq!(picture(icon, SMALL, None).unwrap().dimensions(), (64, 64), "{icon:?}");
            assert_eq!(picture(icon, SMALL + 1, None).unwrap().dimensions(), (SIDE, SIDE), "{icon:?}");
            assert_eq!(picture(icon, SIDE, None).unwrap().get_pixel(0, 0).0[3], CLEAR, "{icon:?} has corners");
        }
        assert!(picture(AppIcon::Own, SIDE, None).is_none());
    }

    #[test]
    fn files_that_cannot_be_the_icon_are_explained() {
        let dir = std::env::temp_dir().join(format!("tern-icon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let fine = file("fine.png", &png(&RgbaImage::from_pixel(64, 100, RED)));
        assert_eq!(read(&fine).unwrap().dimensions(), (SIDE, SIDE));
        // What it is called does not matter, only what is in it.
        assert!(read(&file("really-a-png.txt", &std::fs::read(&fine).unwrap())).is_ok());
        let small = read(&file("small.png", &png(&RgbaImage::from_pixel(200, 63, RED)))).unwrap_err();
        assert!(small.contains("200 × 63") && small.contains("64 × 64"), "{small}");
        assert!(read(&file("text.png", b"not a picture")).unwrap_err().contains("not a picture"));
        assert!(read(&dir.join("gone.png")).is_err());
        let huge = dir.join("huge.png");
        std::fs::File::create(&huge).unwrap().set_len(MOST_BYTES + 1).unwrap();
        assert!(read(&huge).unwrap_err().contains("20 MB"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
