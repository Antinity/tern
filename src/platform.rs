//! What Tern asks of Windows directly.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use gpui::Window;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_MORE_DATA, GetLastError, HANDLE, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, GetCurrentThreadId, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VIRTUAL_KEY, VK_APPS, VK_BACK,
    VK_BROWSER_BACK, VK_BROWSER_FORWARD, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME, VK_INSERT, VK_LEFT, VK_NEXT, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP, VkKeyScanW,
};
use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetForegroundWindow, GetMessageW, HICON,
    HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IsIconic, IsWindowVisible, LR_DEFAULTCOLOR, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SM_CXICON, SM_CXSMICON, SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SYSTEM_METRICS_INDEX, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowPos,
    ShowWindow, SystemParametersInfoW, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_APP, WM_HOTKEY, WM_SETICON,
};
use windows::core::{HSTRING, PCWSTR, w};

/// The name of Tern's folders, shortcuts and registry entries. Only a development build can be told another
/// one, so that installing can be tried beside a Tern that is in use.
pub static PRODUCT: LazyLock<String> = LazyLock::new(|| {
    let other = if cfg!(debug_assertions) { std::env::var("TERN_PRODUCT").ok() } else { None };
    other.filter(|name| !name.is_empty()).unwrap_or_else(|| "Tern".into())
});

/// What makes Windows see the windows, the shortcuts and the notifications of Tern as one program.
pub static APP_ID: LazyLock<String> = LazyLock::new(|| match PRODUCT.as_str() {
    // It may run beside one that is installed, and has an icon of its own.
    "Tern" if PORTABLE.is_some() => "app.tern.portable".into(),
    "Tern" => "app.tern.desktop".into(),
    other => format!("app.tern.{}", other.to_lowercase().replace(' ', "-")),
});

/// The day weeks begin with, as it is set in Windows.
pub fn week_starts() -> chrono::Weekday {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
    let mut digit = [0u16; 2];
    // SAFETY: Windows writes one digit, from 0 for Monday on, and the zero behind it into the buffer it is given.
    unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut digit)) };
    chrono::Weekday::try_from(digit[0].wrapping_sub(b'0' as u16) as u8).unwrap_or(chrono::Weekday::Mon)
}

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

/// Lets the next program that wants to come to the front do so. Windows only allows that if the one in front agrees,
/// and a Tern that opens again after this one has closed was not started by anybody's hand.
pub fn give_way() {
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: only says yes.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

pub fn is_visible(window: &Window) -> bool {
    // SAFETY: as above.
    hwnd(window).is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() })
}

/// Whether this is the window that has the keyboard.
pub fn is_in_front(window: &Window) -> bool {
    // SAFETY: only asks.
    hwnd(window).is_some_and(|h| unsafe { GetForegroundWindow() } == h)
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

/// An icon for a window. The window does not copy it, so it has to be kept until there is another one.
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

/// How wide the small and the large icon of this window are.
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

/// The picture beside the name on our notifications, for all profiles.
pub fn set_notification_icon(file: &std::path::Path) -> windows::core::Result<()> {
    about_notifications(w!("IconUri"), &HSTRING::from(file))
}

/// The name on our notifications. Without it Windows shows none at all from a Tern that was not installed.
pub fn name_notifications() {
    if let Err(error) = about_notifications(w!("DisplayName"), &HSTRING::from(PRODUCT.as_str())) {
        log::warn!("the name on notifications: {error}");
    }
}

fn about_notifications(what: PCWSTR, text: &HSTRING) -> windows::core::Result<()> {
    let app = HSTRING::from(format!("Software\\Classes\\AppUserModelId\\{}", *APP_ID));
    let bytes = (text.len() as u32 + 1) * 2;
    // SAFETY: the string is null-terminated and `bytes` counts the terminator.
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &app, what, REG_SZ.0, Some(text.as_ptr() as *const _), bytes) }.ok()
}

// ---- keys for the whole computer ----------------------------------------------------------------

/// Keys as Windows wants them: which of Ctrl, Alt and Shift are held, and the number of the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    held: HOT_KEY_MODIFIERS,
    key: u32,
}

impl Chord {
    /// `key` is a name as GPUI has it, "f5" or "j". `None` for a sign that this keyboard cannot type.
    pub fn new(control: bool, alt: bool, shift: bool, key: &str) -> Option<Self> {
        let named = match key {
            "space" => VK_SPACE,
            "tab" => VK_TAB,
            "enter" => VK_RETURN,
            "escape" => VK_ESCAPE,
            "backspace" => VK_BACK,
            "insert" => VK_INSERT,
            "delete" => VK_DELETE,
            "home" => VK_HOME,
            "end" => VK_END,
            "pageup" => VK_PRIOR,
            "pagedown" => VK_NEXT,
            "up" => VK_UP,
            "down" => VK_DOWN,
            "left" => VK_LEFT,
            "right" => VK_RIGHT,
            "back" => VK_BROWSER_BACK,
            "forward" => VK_BROWSER_FORWARD,
            "menu" => VK_APPS,
            _ => VIRTUAL_KEY(0),
        };
        let number = key.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()).filter(|n| (1..=24).contains(n));
        let mut letters = key.encode_utf16();
        let (code, typed_with_shift) = match (named.0, number, letters.next(), letters.next()) {
            (0, Some(n), ..) => (VK_F1.0 + n - 1, false),
            (0, None, Some(sign), None) => {
                // SAFETY: only asks the keyboard in use where a sign is.
                let at = unsafe { VkKeyScanW(sign) };
                // Below are the key and above it what it takes, of which only Shift can be had here.
                let (code, takes) = (at as u16 & 0xff, at >> 8);
                if !matches!(takes, 0 | 1) {
                    return None;
                }
                (code, takes == 1)
            }
            (0, ..) => return None,
            (code, ..) => (code, false),
        };
        let mut held = HOT_KEY_MODIFIERS(0);
        for (on, one) in [(control, MOD_CONTROL), (alt, MOD_ALT), (shift || typed_with_shift, MOD_SHIFT)] {
            if on {
                held |= one;
            }
        }
        Some(Self { held, key: code as u32 })
    }
}

/// Listens for keys that are pressed anywhere, also in another program.
pub struct Everywhere {
    thread: u32,
}

/// Asks the thread that listens for other keys.
const LISTEN_FOR: u32 = WM_APP + 1;

impl Everywhere {
    /// `pressed` is called on another thread, and so is `answered` after every [`Self::listen_for`]: whether the
    /// keys could be had. They cannot when another program has them.
    pub fn start(pressed: impl Fn() + Send + 'static, answered: impl Fn(bool) + Send + 'static) -> Option<Self> {
        let (tell, told) = std::sync::mpsc::channel();
        let listen = move || {
            let mut message = MSG::default();
            // SAFETY: the message outlives every call. The first one only makes the queue that others are put in, and
            // keys belong to the thread that asked for them, which is always this one.
            unsafe {
                let _ = PeekMessageW(&mut message, None, WM_APP, WM_APP, PM_NOREMOVE);
                let _ = tell.send(GetCurrentThreadId());
                let mut has = false;
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    match message.message {
                        WM_HOTKEY => pressed(),
                        LISTEN_FOR => {
                            if std::mem::take(&mut has) {
                                let _ = UnregisterHotKey(None, 1);
                            }
                            let (held, key) = (HOT_KEY_MODIFIERS(message.wParam.0 as u32), message.lParam.0 as u32);
                            // Held a little longer, it must not show and hide Tern in turns.
                            has = key != 0 && RegisterHotKey(None, 1, held | MOD_NOREPEAT, key).is_ok();
                            answered(has || key == 0);
                        }
                        _ => {}
                    }
                }
            }
        };
        std::thread::Builder::new().name("keys".into()).spawn(listen).ok()?;
        Some(Self { thread: told.recv().ok()? })
    }

    /// Other keys from now on, or none. The ones before are free for others again.
    pub fn listen_for(&self, keys: Option<Chord>) {
        let (held, key) = keys.map_or((0, 0), |c| (c.held.0, c.key));
        // SAFETY: the thread lives as long as the program, and the message is made of two numbers.
        let _ = unsafe { PostThreadMessageW(self.thread, LISTEN_FOR, WPARAM(held as usize), LPARAM(key as isize)) };
    }
}

// ---- starting with Windows ----------------------------------------------------------------------

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn starts_with_windows() -> bool {
    sign_in_command().is_some()
}

/// What Windows starts for us when somebody signs in.
pub fn sign_in_command() -> Option<String> {
    let (name, mut text, mut bytes) = (HSTRING::from(PRODUCT.as_str()), [0u16; 1024], 2048);
    // SAFETY: the buffer is as long as is said, and Windows ends the text with a zero.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, &name, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut bytes)) };
    // A text that is too long for this is there all the same.
    (read.is_ok() || read == ERROR_MORE_DATA).then(|| String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default()))
}

pub fn start_with_windows(on: bool) -> anyhow::Result<()> {
    start_at_sign_in(&std::env::current_exe()?, on)
}

/// The same for a Tern that is somewhere else, such as the one that is being installed.
pub fn start_at_sign_in(exe: &Path, on: bool) -> anyhow::Result<()> {
    let name = HSTRING::from(PRODUCT.as_str());
    if on {
        let command = HSTRING::from(format!("\"{}\" --hidden", exe.display()));
        let bytes = (command.len() as u32 + 1) * 2;
        // SAFETY: the string is null-terminated and `bytes` counts the terminator.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, RUN, &name, REG_SZ.0, Some(command.as_ptr() as *const _), bytes) }.ok()?;
    } else if starts_with_windows() {
        // SAFETY: deletes only Tern's own value.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, &name) }.ok()?;
    }
    Ok(())
}

// ---- one instance -------------------------------------------------------------------------------

/// Held for as long as this is the running Tern for a profile.
pub struct Instance {
    _mutex: HANDLE,
    show: HANDLE,
    quit: HANDLE,
}
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

/// `None` when Tern already runs with this profile; that one is asked to come forward. One that is
/// just closing cannot, so this waits a moment for it to be gone and then takes its place.
pub fn only_instance(profile: &str) -> Option<Instance> {
    claim(profile, 5000)
}

/// A short name for a place on the disk, for where the place itself cannot be written.
fn mark(path: &Path) -> String {
    use sha2::Digest as _;
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    crate::settings::hex(&sha2::Sha256::digest(path.to_string_lossy().to_lowercase()))[..16].to_owned()
}

/// What the Tern of a profile holds while it runs. A portable one has messages of its own, and may run
/// beside another Tern with a profile of the same name.
fn held(what: &str, profile: &str) -> HSTRING {
    let place = PORTABLE.as_deref().and_then(Path::parent).map(|folder| format!("-{}", mark(folder))).unwrap_or_default();
    HSTRING::from(format!("Local\\{}-{what}-{profile}{place}", *PRODUCT))
}

/// Whether some Tern runs with this profile.
pub fn is_running(profile: &str) -> bool {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    // SAFETY: the name is a valid string, and the handle is closed again.
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &held("one", profile)).and_then(|m| CloseHandle(m)) }.is_ok()
}

fn quit_name(exe: &Path) -> HSTRING {
    HSTRING::from(format!("Local\\{}-quit-{}", *PRODUCT, mark(exe)))
}

/// Asks every Tern that was started from this file to quit and waits until it has. False when one is still
/// there in the end.
pub fn ask_to_quit(exe: &Path, patience: Duration) -> bool {
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, ResetEvent};
    let (name, end) = (quit_name(exe), Instant::now() + patience);
    loop {
        // The event is there for as long as somebody who listens to it is.
        // SAFETY: the name is a valid string, and the handle is closed after its last use.
        unsafe {
            let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &name) else { return true };
            let late = Instant::now() >= end;
            // Whoever is started after this was given up must not be sent away by it.
            let _ = if late { ResetEvent(event) } else { SetEvent(event) };
            let _ = CloseHandle(event);
            if late {
                return false;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn claim(profile: &str, wait_ms: u32) -> Option<Instance> {
    let name = |what: &str| held(what, profile);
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
        // Without it the installer has to ask people to quit Tern themselves.
        let quit = std::env::current_exe().ok().and_then(|exe| CreateEventW(None, true, false, &quit_name(&exe)).ok());
        Some(Instance { _mutex: mutex, show, quit: quit.unwrap_or_default() })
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

    /// Calls back when the installer needs the program file.
    pub fn on_quit(&self, f: impl FnOnce() + Send + 'static) {
        let quit = self.quit.0 as usize;
        std::thread::spawn(move || {
            // SAFETY: as above.
            if unsafe { WaitForSingleObject(HANDLE(quit as *mut _), INFINITE) } == WAIT_OBJECT_0 {
                f();
            }
        });
    }
}

// ---- places -------------------------------------------------------------------------------------

/// Where a portable Tern keeps everything. Tern is portable when there is a file named `portable`, with any
/// content or none, beside the program.
pub static PORTABLE: LazyLock<Option<PathBuf>> = LazyLock::new(|| portable_data(&std::env::current_exe().ok()?));

/// The same for a Tern that is somewhere else, such as the one that is being updated.
pub fn portable_data(exe: &Path) -> Option<PathBuf> {
    let folder = exe.parent()?;
    folder.join("portable").is_file().then(|| folder.join("data"))
}

fn app_data() -> anyhow::Result<directories::BaseDirs> {
    directories::BaseDirs::new().ok_or_else(|| anyhow::anyhow!("Windows did not say where app data goes"))
}

/// The folder with a folder for every profile: `%APPDATA%\Tern`, or the one beside a portable Tern.
pub fn data_root() -> anyhow::Result<PathBuf> {
    match &*PORTABLE {
        Some(data) => Ok(data.clone()),
        None => Ok(app_data()?.data_dir().join(PRODUCT.as_str())),
    }
}

/// The archive, session, settings and media of a profile.
pub fn data_dir(profile: &str) -> anyhow::Result<PathBuf> {
    let dir = data_root()?.join(profile);
    let probe = dir.join("probe.tmp");
    // Where even looking is not allowed, an existing folder seems to be in its own way. Writing says why.
    let made = std::fs::create_dir_all(&dir).or_else(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { Ok(()) } else { Err(e) });
    let made = made.and_then(|()| std::fs::write(&probe, [])).and_then(|()| std::fs::remove_file(&probe));
    if let Err(error) = made {
        let advice = if PORTABLE.is_some() {
            " This is the portable Tern, which keeps everything beside the program. Move its folder to a place where you can save files."
        } else {
            ""
        };
        anyhow::bail!("Tern cannot save anything in {}: {}{advice}", dir.display(), crate::install::reason(&error));
    }
    Ok(dir)
}

/// Where emoji fonts go that were downloaded, for all profiles.
pub fn emoji_dir() -> anyhow::Result<PathBuf> {
    Ok(match &*PORTABLE {
        // No profile can have a space in its name, so this is not the folder of one.
        Some(data) => data.join("emoji fonts"),
        None => app_data()?.data_local_dir().join(PRODUCT.as_str()).join("emoji"),
    })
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
    fn keys_for_the_whole_computer_are_told_in_the_numbers_of_windows() {
        let chord = |keys: &str| {
            let (held, key) = keys.rsplit_once('-').unwrap_or(("", keys));
            Chord::new(held.contains("ctrl"), held.contains("alt"), held.contains("shift"), key).map(|c| (c.held.0, c.key))
        };
        let (alt, ctrl, shift) = (MOD_ALT.0, MOD_CONTROL.0, MOD_SHIFT.0);
        assert_eq!(chord("ctrl-alt-j"), Some((ctrl | alt, 0x4a)));
        assert_eq!(chord("alt-shift-space"), Some((alt | shift, 0x20)));
        assert_eq!((chord("ctrl-f1"), chord("f24"), chord("ctrl-pageup")), (Some((ctrl, 0x70)), Some((0, 0x87)), Some((ctrl, 0x21))));
        // Not the letter F, nor a key that does not exist.
        assert_eq!(chord("ctrl-alt-f"), Some((ctrl | alt, 0x46)));
        assert_eq!((chord("f25"), chord("f0"), chord("nonsense"), chord(""), chord("ctrl-alt-今")), (None, None, None, None, None));
    }

    #[test]
    fn a_chord_is_given_back_and_a_taken_one_is_refused() {
        let (tell, told) = std::sync::mpsc::channel();
        let listen = || {
            let tell = tell.clone();
            Everywhere::start(|| {}, move |had| tell.send(had).unwrap()).unwrap()
        };
        let wait = || told.recv_timeout(Duration::from_secs(5)).unwrap();
        // Nobody presses this one, and nobody else asks for it.
        let keys = Chord::new(true, true, true, "f23");
        let (one, other) = (listen(), listen());
        one.listen_for(keys);
        assert!(wait());
        other.listen_for(keys);
        assert!(!wait(), "the first one has it");
        one.listen_for(None);
        assert!(wait());
        other.listen_for(keys);
        assert!(wait(), "it was given back");
        other.listen_for(None);
        assert!(wait());
    }

    #[test]
    fn a_file_beside_the_program_makes_it_portable() {
        let dir = std::env::temp_dir().join(format!("tern-portable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("tern.exe");
        assert_eq!(portable_data(&exe), None);
        // A folder of that name is somebody's own.
        std::fs::create_dir(dir.join("portable")).unwrap();
        assert_eq!(portable_data(&exe), None);
        std::fs::remove_dir(dir.join("portable")).unwrap();
        std::fs::write(dir.join("portable"), []).unwrap();
        assert_eq!(portable_data(&exe), Some(dir.join("data")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn whoever_runs_from_a_file_can_be_asked_to_quit() {
        let dir = std::env::temp_dir().join(format!("tern-quit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("tern.exe");
        std::fs::write(&exe, []).unwrap();
        assert!(ask_to_quit(&exe, Duration::ZERO), "nobody is there");
        // SAFETY: the name is a valid string.
        let quit = unsafe { CreateEventW(None, true, false, &quit_name(&exe)) }.unwrap();
        assert!(!ask_to_quit(&exe, Duration::from_millis(120)), "it does not listen");
        // SAFETY: the event is open.
        assert_ne!(unsafe { WaitForSingleObject(quit, 0) }, WAIT_OBJECT_0, "the question is taken back");
        let handle = quit.0 as usize;
        let listens = std::thread::spawn(move || {
            let quit = HANDLE(handle as *mut _);
            // SAFETY: this is the only one to close it, as a process does when it ends.
            unsafe { WaitForSingleObject(quit, 5000) == WAIT_OBJECT_0 && CloseHandle(quit).is_ok() }
        });
        // The name of a file is the same in any case.
        assert!(ask_to_quit(&dir.join("TERN.exe"), Duration::from_secs(5)));
        assert!(listens.join().unwrap());
        std::fs::remove_dir_all(dir).unwrap();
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
