//! Calls on screen: somebody calling, and the call that is going on, in small windows of their own that
//! stay in front, so that one can go on doing something else.

use gpui::{App, Window};

/// Watches the hub and opens and closes the windows. `window` is the main one.
pub fn install(_window: &mut Window, _cx: &mut App) {}
