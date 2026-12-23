//! A small window that says that something is going on, for computers where that takes a while.

use std::cell::OnceCell;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreateSolidBrush, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint,
    FW_NORMAL, FillRect, GetMonitorInfoW, HDC, HFONT, InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, PAINTSTRUCT,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DI_NORMAL, DefWindowProcW, DestroyWindow, DispatchMessageW, DrawIconEx, GetClientRect, GetCursorPos,
    GetMessageW, HICON, HTCAPTION, IDC_APPSTARTING, IMAGE_ICON, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, MSG, PostQuitMessage,
    RegisterClassW, SPI_GETCLIENTAREAANIMATION, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer,
    SetWindowPos, ShowWindow, SystemParametersInfoW, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

/// Quicker than this, a window would only flash.
const PATIENCE: Duration = Duration::from_millis(500);
/// At the usual scale: the window, what it leaves free at its edges, the icon and the bar.
const SIZE: [i32; 2] = [280, 72];
const EDGE: i32 = 20;
const ICON: i32 = 32;
const BAR: i32 = 4;
/// How long the bar takes from one side to the other.
const ROUND: Duration = Duration::from_millis(1400);

/// Goes away when it is closed, or never comes if that is soon enough.
pub struct Splash {
    open: Sender<()>,
    thread: JoinHandle<()>,
}

impl Splash {
    pub fn soon() -> Self {
        let (open, closed) = channel();
        let thread = std::thread::spawn(move || {
            if closed.recv_timeout(PATIENCE) == Err(RecvTimeoutError::Timeout) {
                show(closed);
            }
        });
        Self { open, thread }
    }

    pub fn close(self) {
        drop(self.open);
        let _ = self.thread.join();
    }
}

/// The colours of Tern as it looks at first, light or dark as Windows is.
struct Colours {
    ground: COLORREF,
    text: COLORREF,
    track: COLORREF,
    accent: COLORREF,
}

impl Colours {
    fn of_windows() -> Self {
        let (mut light, mut size) = (1u32, 4u32);
        // SAFETY: both pointers are to live numbers, and the value has the size of the first.
        let _ = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut size),
            )
        };
        // Windows writes a colour as blue, green, red.
        let c = |rgb: u32| COLORREF((rgb & 0xff) << 16 | rgb & 0xff00 | rgb >> 16);
        let [ground, text, track, accent] =
            if light != 0 { [0xffffff, 0x111b21, 0xe6e7e8, 0x1daa61] } else { [0x161717, 0xf2f4f3, 0x333434, 0x21c063] };
        Self { ground: c(ground), text: c(text), track: c(track), accent: c(accent) }
    }
}

struct State {
    closed: Receiver<()>,
    colours: Colours,
    scale: f32,
    font: HFONT,
    icon: HICON,
    since: Instant,
    /// Whether "Show animations in Windows" is on.
    moves: bool,
}

thread_local! {
    static STATE: OnceCell<State> = const { OnceCell::new() };
}

fn show(closed: Receiver<()>) {
    // SAFETY: a window of this thread, which handles its messages until it is destroyed. Every pointer is to
    // something that lives during the call.
    unsafe {
        let program = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let class = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(on_message),
            hInstance: program,
            hCursor: LoadCursorW(None, IDC_APPSTARTING).unwrap_or_default(),
            lpszClassName: w!("TernSetup"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // On the screen where the program was started.
        let mut pointer = POINT::default();
        let _ = GetCursorPos(&mut pointer);
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(pointer, MONITOR_DEFAULTTOPRIMARY), &mut screen);
        let area = screen.rcWork;
        let made = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("Unpacking Tern"),
            WS_POPUP,
            area.left,
            area.top,
            1,
            1,
            None,
            None,
            Some(program),
            None,
        );
        let Ok(window) = made else { return };
        let scale = GetDpiForWindow(window).max(96) as f32 / 96.;
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let [wide, high] = SIZE.map(px);
        let font = CreateFontW(
            -px(14),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            Default::default(),
            Default::default(),
            Default::default(),
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let icon = LoadImageW(Some(program), PCWSTR(1 as _), IMAGE_ICON, px(ICON), px(ICON), LR_DEFAULTCOLOR);
        let mut moves = BOOL(1);
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut moves).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let state = State {
            closed,
            colours: Colours::of_windows(),
            scale,
            font,
            icon: HICON(icon.map(|i| i.0).unwrap_or_default()),
            since: Instant::now(),
            moves: moves.as_bool(),
        };
        STATE.with(|s| s.set(state).ok());
        // Windows 11 has round corners for whoever asks; Windows 10 does not know the question.
        let corners = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corners).cast(), 4);
        let (x, y) = ((area.left + area.right - wide) / 2, (area.top + area.bottom - high) / 2);
        let _ = SetWindowPos(window, None, x, y, wide, high, SWP_NOZORDER | SWP_NOACTIVATE);
        let _ = ShowWindow(window, SW_SHOW);
        SetTimer(Some(window), 1, 15, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

extern "system" fn on_message(window: HWND, message: u32, wide: WPARAM, long: LPARAM) -> LRESULT {
    // SAFETY: Windows calls this for a window of ours, on its thread.
    unsafe {
        match message {
            WM_TIMER => {
                if STATE.with(|s| s.get().is_none_or(|s| s.closed.try_recv() == Err(TryRecvError::Disconnected))) {
                    let _ = DestroyWindow(window);
                } else {
                    let _ = InvalidateRect(Some(window), None, false);
                }
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut paint);
                let mut room = RECT::default();
                let _ = GetClientRect(window, &mut room);
                STATE.with(|s| {
                    if let Some(s) = s.get() {
                        draw(s, dc, room)
                    }
                });
                let _ = EndPaint(window, &paint);
            }
            // Everything is painted over, and it can be moved out of the way but not closed.
            WM_ERASEBKGND => return LRESULT(1),
            WM_NCHITTEST => return LRESULT(HTCAPTION as isize),
            WM_CLOSE => {}
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(window, message, wide, long),
        }
    }
    LRESULT(0)
}

fn draw(s: &State, dc: HDC, room: RECT) {
    let px = |v: i32| (v as f32 * s.scale).round() as i32;
    let left = px(EDGE + ICON + 14);
    let bar = RECT { left, top: px(SIZE[1] / 2 + 9), right: room.right - px(EDGE), bottom: px(SIZE[1] / 2 + 9 + BAR) };
    let fill = |rect: RECT, colour: COLORREF| {
        // SAFETY: the brush lives until it has been used.
        unsafe {
            let brush = CreateSolidBrush(colour);
            FillRect(dc, &rect, brush);
            let _ = DeleteObject(brush.into());
        }
    };
    // Around the bar only, which is all that ever changes, so that nothing flickers.
    for r in [RECT { bottom: bar.top, ..room }, RECT { top: bar.bottom, ..room }, RECT { right: bar.left, ..room }, RECT { left: bar.right, ..room }] {
        fill(r, s.colours.ground);
    }
    let round = s.since.elapsed().as_secs_f32() / ROUND.as_secs_f32();
    let (length, part) = ((bar.right - bar.left) as f32, 0.35);
    let head = if s.moves { round.fract() * (1. + part) } else { 1. };
    let at = |share: f32| bar.left + (length * share.clamp(0., 1.)) as i32;
    let (from, to) = (at(if s.moves { head - part } else { 0. }), at(head));
    fill(RECT { right: from, ..bar }, s.colours.track);
    fill(RECT { left: from, right: to, ..bar }, s.colours.accent);
    fill(RECT { left: to, ..bar }, s.colours.track);
    // SAFETY: the font and the icon live as long as the state.
    unsafe {
        let _ = DrawIconEx(dc, px(EDGE), px((SIZE[1] - ICON) / 2), s.icon, px(ICON), px(ICON), 0, None, DI_NORMAL);
        let old = SelectObject(dc, s.font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, s.colours.text);
        let mut words = "Unpacking Tern".encode_utf16().collect::<Vec<_>>();
        let mut place = RECT { left, top: px(SIZE[1] / 2 - 18), right: bar.right, bottom: px(SIZE[1] / 2 + 4) };
        DrawTextW(dc, &mut words, &mut place, DT_LEFT | DT_SINGLELINE | DT_VCENTER);
        SelectObject(dc, old);
    }
}
