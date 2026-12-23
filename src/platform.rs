//! What Tern asks of Windows directly.

use std::path::PathBuf;

use gpui::Window;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, HICON, HWND_NOTOPMOST,
    HWND_TOPMOST, ICON_BIG, ICON_SMALL, IsIconic, IsWindowVisible, LR_DEFAULTCOLOR, SM_CXICON, SM_CXSMICON, SPI_GETCLIENTAREAANIMATION,
    SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SYSTEM_METRICS_INDEX, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageW, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SystemParametersInfoW,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_SETICON,
};
use windows::core::{HSTRING, PCWSTR, w};

/// Whether "Show animations in Windows" is on.
pub fn animations_on() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: the pointer is to a live BOOL, which is what this query writes.
    let asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    asked.is_err() || on.as_bool()
}

fn hwnd(window: &Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Hides the window with this [`handle`]; the tray icon brings it back. Windows calls into the window
/// while it does so, and the app must not be in the middle of an update then.
pub fn hide(handle: isize) {
    // SAFETY: a window that is gone by now is refused by Windows.
    let _ = unsafe { ShowWindow(HWND(handle as *mut _), SW_HIDE) };
}

/// Shows it again, in front of the others. The same goes for this.
pub fn show(handle: isize) {
    let h = HWND(handle as *mut _);
    // SAFETY: as above.
    unsafe {
        let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(h);
    }
}

pub fn is_visible(window: &Window) -> bool {
    // SAFETY: as above.
    hwnd(window).is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() })
}

/// Makes the window invisible to screenshots and screen sharing.
pub fn block_capture(window: &Window, on: bool) {
    if let Some(h) = hwnd(window) {
        // SAFETY: as above.
        let done = unsafe { SetWindowDisplayAffinity(h, if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE }) };
        if let Err(error) = done {
            log::warn!("capture protection: {error}");
        }
    }
}

pub fn keep_on_top(window: &Window, on: bool) {
    if let Some(h) = hwnd(window) {
        let place = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        // SAFETY: as above.
        let _ = unsafe { SetWindowPos(h, Some(place), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
    }
}

/// The window as a number that may be kept and used outside an update.
pub fn handle(window: &Window) -> Option<isize> {
    hwnd(window).map(|h| h.0 as isize)
}

/// The scale Windows asks this window to be drawn at.
pub fn system_scale(handle: isize) -> f32 {
    // SAFETY: a stale handle only makes this return 0.
    let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(HWND(handle as *mut _)) };
    if dpi == 0 { 1. } else { dpi as f32 / 96. }
}

/// Draws the whole window at `zoom` times the scale Windows asks for, keeping its size on screen.
///
/// The toolkit follows whatever scale a window is told its monitor has, so telling it another one makes
/// everything larger or smaller together, text included, and as sharp as ever. Must not be called while
/// the app is being updated: the toolkit answers at once.
pub fn announce_scale(handle: isize, zoom: f32) {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsZoomed, SWP_NOZORDER, WM_DPICHANGED};
    let h = HWND(handle as *mut _);
    let dpi = (system_scale(handle) * zoom * 96.).round() as usize;
    let mut rect = RECT::default();
    // SAFETY: the rectangle outlives the call, which returns only when the message has been handled.
    unsafe {
        if GetWindowRect(h, &mut rect).is_err() {
            return;
        }
        // The toolkit takes the new scale along with a change of size, so the size has to change for a
        // moment. A maximised window it measures again by itself.
        let nudge = !IsZoomed(h).as_bool();
        rect.bottom += nudge as i32;
        SendMessageW(h, WM_DPICHANGED, Some(WPARAM(dpi | dpi << 16)), Some(LPARAM(&raw const rect as isize)));
        if nudge {
            let (w, tall) = (rect.right - rect.left, rect.bottom - rect.top - 1);
            let _ = SetWindowPos(h, None, rect.left, rect.top, w, tall, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// Flashes the taskbar button until the window comes to the front.
pub fn ask_attention(window: &Window) {
    if let Some(h) = hwnd(window) {
        let info = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd: h,
            dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
            uCount: 3,
            dwTimeout: 0,
        };
        // SAFETY: the struct is complete and only read.
        let _ = unsafe { FlashWindowEx(&info) };
    }
}

/// Puts a dot with the unread count on the taskbar button, or clears it.
pub fn set_badge(window: &Window, unread: u32) {
    let Some(h) = hwnd(window) else { return };
    // SAFETY: COM is initialised by gpui on this thread; the icon outlives the call that copies it.
    unsafe {
        let Ok(bar) = CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER) else { return };
        if unread == 0 {
            let _ = bar.SetOverlayIcon(h, HICON::default(), PCWSTR::null());
            return;
        }
        let png = badge_png(unread);
        if let Ok(icon) = CreateIconFromResourceEx(&png, true, 0x0003_0000, 32, 32, LR_DEFAULTCOLOR) {
            let _ = bar.SetOverlayIcon(h, icon, &HSTRING::from(format!("{unread} unread")));
            let _ = DestroyIcon(icon);
        }
    }
}

/// Digits as 3×5 dots: enough for a badge, and no font needs loading for it.
const DIGITS: [u16; 10] = [
    0b111_101_101_101_111, 0b010_110_010_010_111, 0b111_001_111_100_111, 0b111_001_111_001_111, 0b101_101_111_001_001,
    0b111_100_111_001_111, 0b111_100_111_101_111, 0b111_001_010_010_010, 0b111_101_111_101_111, 0b111_101_111_001_111,
];

fn badge_png(unread: u32) -> Vec<u8> {
    let text: Vec<usize> = unread.min(99).to_string().bytes().map(|b| (b - b'0') as usize).collect();
    let scale = if text.len() == 1 { 4 } else { 3 };
    let width = (text.len() * 4 - 1) * scale;
    let (left, top) = ((32 - width) / 2, (32 - 5 * scale) / 2);
    let image = image::RgbaImage::from_fn(32, 32, |x, y| {
        let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
        let cover = (15.5 - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0., 1.);
        let (px, py) = ((x as usize).checked_sub(left), (y as usize).checked_sub(top));
        let lit = match (px, py) {
            (Some(px), Some(py)) if px < width && py < 5 * scale => {
                let (cell, column, line) = (px / (4 * scale), px % (4 * scale) / scale, py / scale);
                column < 3 && DIGITS[text[cell]] >> (14 - (line * 3 + column)) & 1 == 1
            }
            _ => false,
        };
        if lit { image::Rgba([255, 255, 255, 255]) } else { image::Rgba([225, 48, 48, (cover * 255.) as u8]) }
    });
    let mut out = std::io::Cursor::new(vec![]);
    // Writing to memory cannot fail.
    let _ = image.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

// ---- the icon -----------------------------------------------------------------------------------

/// An icon in the hands of Windows. Whoever shows it does not copy it, so it is kept until it has another.
pub struct Icon(HICON);

impl Icon {
    /// From a PNG of `side` by `side` pixels.
    pub fn new(png: &[u8], side: u32) -> Option<Self> {
        // SAFETY: the bytes are only read.
        unsafe { CreateIconFromResourceEx(png, true, 0x0003_0000, side as i32, side as i32, LR_DEFAULTCOLOR) }.ok().map(Self)
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: this is the only handle to it.
        let _ = unsafe { DestroyIcon(self.0) };
    }
}

fn metric(index: SYSTEM_METRICS_INDEX, dpi: u32) -> u32 {
    // SAFETY: only asks; a number Windows does not know gives 0.
    unsafe { GetSystemMetricsForDpi(index, dpi) }.max(16) as u32
}

/// How wide the small icon of this window is and the large one, which the taskbar and Alt+Tab show.
pub fn icon_sides(handle: isize) -> [u32; 2] {
    let dpi = (system_scale(handle) * 96.) as u32;
    [metric(SM_CXSMICON, dpi), metric(SM_CXICON, dpi)]
}

/// How wide an icon beside the clock is.
pub fn tray_side() -> u32 {
    // SAFETY: only asks.
    metric(SM_CXSMICON, unsafe { GetDpiForSystem() })
}

/// Gives a window its icons. Windows calls into the window meanwhile, as with [`show`].
pub fn wear(handle: isize, small: &Icon, large: &Icon) {
    for (which, icon) in [(ICON_SMALL, small), (ICON_BIG, large)] {
        // SAFETY: a window that is gone by now is refused by Windows.
        unsafe { SendMessageW(HWND(handle as *mut _), WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(icon.0.0 as isize))) };
    }
}

/// The picture beside the name on our notifications, for all profiles. The toolkit puts the name there.
pub fn set_notification_icon(file: &std::path::Path) -> windows::core::Result<()> {
    const APP: PCWSTR = w!("Software\\Classes\\AppUserModelId\\app.tern.desktop");
    let path = HSTRING::from(file);
    let bytes = (path.len() as u32 + 1) * 2;
    // SAFETY: the string is null-terminated and `bytes` counts the terminator.
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, APP, w!("IconUri"), REG_SZ.0, Some(path.as_ptr() as *const _), bytes) }.ok()
}

// ---- starting with Windows ----------------------------------------------------------------------

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn starts_with_windows() -> bool {
    // SAFETY: only the presence of the value is asked for.
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("Tern"), RRF_RT_REG_SZ, None, None, None) }.is_ok()
}

pub fn start_with_windows(on: bool) -> anyhow::Result<()> {
    if on {
        let exe = std::env::current_exe()?;
        let command = HSTRING::from(format!("\"{}\" --hidden", exe.display()));
        let bytes = (command.len() as u32 + 1) * 2;
        // SAFETY: the string is null-terminated and `bytes` counts the terminator.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("Tern"), REG_SZ.0, Some(command.as_ptr() as *const _), bytes) }.ok()?;
    } else if starts_with_windows() {
        // SAFETY: deletes only Tern's own value.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Tern")) }.ok()?;
    }
    Ok(())
}

// ---- one instance -------------------------------------------------------------------------------

/// Held for as long as this is the running Tern for a profile.
pub struct Instance {
    _mutex: HANDLE,
    show: HANDLE,
}
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

/// `None` when Tern already runs with this profile; that one is asked to come forward. One that is
/// just closing cannot, so this waits a moment for it to be gone and then takes its place.
pub fn only_instance(profile: &str) -> Option<Instance> {
    claim(profile, 5000)
}

fn claim(profile: &str, wait_ms: u32) -> Option<Instance> {
    let name = |what: &str| HSTRING::from(format!("Local\\Tern-{what}-{profile}"));
    // SAFETY: names are valid strings; a failed call only means we go on without the guard.
    unsafe {
        let show = CreateEventW(None, false, false, &name("show")).ok()?;
        let mutex = CreateMutexW(None, true, &name("one")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = SetEvent(show);
            if !matches!(WaitForSingleObject(mutex, wait_ms), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                let _ = CloseHandle(mutex);
                return None;
            }
        }
        Some(Instance { _mutex: mutex, show })
    }
}

impl Instance {
    /// Calls back every time someone starts Tern again.
    pub fn on_show(&self, f: impl Fn() + Send + 'static) {
        let show = self.show.0 as usize;
        std::thread::spawn(move || {
            loop {
                // SAFETY: the event lives as long as the process.
                if unsafe { WaitForSingleObject(HANDLE(show as *mut _), INFINITE) } != WAIT_OBJECT_0 {
                    break;
                }
                f();
            }
        });
    }
}

// ---- places -------------------------------------------------------------------------------------

/// `%APPDATA%\Tern\<profile>`: archive, session, settings and media.
pub fn data_dir(profile: &str) -> anyhow::Result<PathBuf> {
    let base = directories::BaseDirs::new().ok_or_else(|| anyhow::anyhow!("Windows did not say where app data goes"))?;
    let dir = base.data_dir().join("Tern").join(profile);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// The text in a picture, read by the recogniser built into Windows.
pub fn read_text(bytes: &[u8]) -> anyhow::Result<String> {
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.FlushAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    let bitmap = BitmapDecoder::CreateAsync(&stream)?.join()?.GetSoftwareBitmapAsync()?.join()?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let lines = engine.RecognizeAsync(&bitmap)?.join()?.Lines()?;
    let mut out = vec![];
    for line in lines {
        out.push(line.Text()?.to_string());
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badges_are_pngs_of_the_right_size() {
        for n in [1, 9, 10, 250] {
            let image = image::load_from_memory(&badge_png(n)).unwrap().to_rgba8();
            assert_eq!(image.dimensions(), (32, 32));
            assert!(image.pixels().any(|p| p.0 == [255, 255, 255, 255]), "{n} has no digits");
            assert_eq!(image.get_pixel(0, 0).0[3], 0, "corners are clear");
        }
    }

    #[test]
    fn a_second_instance_steps_aside() {
        let profile = format!("test-{}", std::process::id());
        let start = |wait_ms| {
            let profile = profile.clone();
            std::thread::spawn(move || claim(&profile, wait_ms).is_some())
        };
        let first = claim(&profile, 0);
        assert!(first.is_some());
        assert!(!start(50).join().unwrap(), "the first one is still there");
        // A start while the last Tern is closing: whoever held the place is gone a moment later.
        let next = start(5000);
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: this thread owns the mutex, as the main thread of a closing Tern does.
        unsafe { windows::Win32::System::Threading::ReleaseMutex(first.unwrap()._mutex) }.unwrap();
        assert!(next.join().unwrap());
    }
}
