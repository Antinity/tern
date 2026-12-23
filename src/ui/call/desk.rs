//! Where the window of a call stands on the desktop, in the desktop's own pixels.
//!
//! The toolkit can size a window but not move one, and answers a move at once by calling back into the
//! app: `bare`, `put` and `show` must not be called while anything is being updated.

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetCursorPos, GetWindowRect, HWND_TOPMOST, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_POPUP,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The corner of the card that stays where it is when the card changes its size: the one nearest to a
/// corner of the screen, so that a card in the bottom right grows to the left and up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    pub x: i32,
    pub y: i32,
    pub right: bool,
    pub bottom: bool,
}

impl Spot {
    pub fn of(card: Rect, area: Rect) -> Self {
        let right = card.x + card.w / 2 > area.x + area.w / 2;
        let bottom = card.y + card.h / 2 > area.y + area.h / 2;
        Self { x: card.x + if right { card.w } else { 0 }, y: card.y + if bottom { card.h } else { 0 }, right, bottom }
    }

    /// Where a card of this size is, moved as little as it takes to be inside `area`.
    pub fn card(self, (w, h): (i32, i32), area: Rect) -> Rect {
        let within = |at: i32, len: i32, from: i32, room: i32| at.min(from + room - len).max(from);
        Rect {
            x: within(self.x - if self.right { w } else { 0 }, w, area.x, area.w),
            y: within(self.y - if self.bottom { h } else { 0 }, h, area.y, area.h),
            w,
            h,
        }
    }
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Self { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
}

fn hwnd(handle: isize) -> HWND {
    HWND(handle as *mut _)
}

pub fn pointer() -> (i32, i32) {
    let mut p = POINT::default();
    // SAFETY: the point outlives the call; when it fails the point stays at zero.
    let _ = unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

/// The part of the nearest screen that the taskbar leaves free.
pub fn area(x: i32, y: i32) -> Rect {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the struct is complete and outlives the call.
    let known = unsafe { GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut info) };
    if known.as_bool() { info.rcWork.into() } else { Rect { x: 0, y: 0, w: 1920, h: 1040 } }
}

/// The free part of the screen another window is on, also when that window is hidden.
pub fn area_of(handle: isize) -> Rect {
    let mut r = RECT::default();
    // SAFETY: a stale handle only makes this fail, and the main screen is used.
    let _ = unsafe { GetWindowRect(hwnd(handle), &mut r) };
    area((r.left + r.right) / 2, (r.top + r.bottom) / 2)
}

/// Takes away the frame Windows gives every window, and with it the shadow that would be drawn around the
/// transparent edge rather than around the card.
pub fn bare(handle: isize) {
    let same = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
    // SAFETY: the handle belongs to a window of this thread that is not shown yet.
    unsafe {
        SetWindowLongPtrW(hwnd(handle), GWL_STYLE, WS_POPUP.0 as isize);
        let _ = SetWindowPos(hwnd(handle), None, 0, 0, 0, 0, same);
    }
}

pub fn put(handle: isize, r: Rect) {
    // SAFETY: as above; a stale handle only makes this fail.
    let _ = unsafe { SetWindowPos(hwnd(handle), None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Shows the window above all others and leaves the keyboard where it is.
pub fn show(handle: isize) {
    // SAFETY: as above.
    unsafe {
        let _ = ShowWindow(hwnd(handle), SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd(handle), Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect { x: 0, y: 0, w: 1920, h: 1040 };

    #[test]
    fn a_card_grows_away_from_the_nearest_corner() {
        let card = Rect { x: 1584, y: 892, w: 320, h: 132 };
        let spot = Spot::of(card, SCREEN);
        assert_eq!(spot, Spot { x: 1904, y: 1024, right: true, bottom: true });
        assert_eq!(spot.card((320, 132), SCREEN), card);
        assert_eq!(spot.card((360, 480), SCREEN), Rect { x: 1544, y: 544, w: 360, h: 480 });
        let left = Spot::of(Rect { x: 16, y: 16, ..card }, SCREEN);
        assert_eq!(left.card((360, 480), SCREEN), Rect { x: 16, y: 16, w: 360, h: 480 });
    }

    #[test]
    fn a_card_never_leaves_the_screen() {
        let away = Spot { x: 5000, y: -300, right: true, bottom: false };
        assert_eq!(away.card((320, 132), SCREEN), Rect { x: 1600, y: 0, w: 320, h: 132 });
        // One too large for the screen keeps its top left corner in sight.
        assert_eq!(away.card((2000, 1200), SCREEN), Rect { x: 0, y: 0, w: 2000, h: 1200 });
        let second = Rect { x: -1280, y: 100, w: 1280, h: 900 };
        assert_eq!(Spot { x: 40, y: 90, right: false, bottom: false }.card((200, 48), second), Rect { x: -200, y: 100, w: 200, h: 48 });
    }
}
