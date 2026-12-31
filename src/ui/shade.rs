//! The part of a floating dock's shadow that reaches past the dock's own window. That window ends a little above the dock,
//! where the room for other windows begins, and its shadow was cut there. The rest of the shadow is drawn here, in a
//! window of its own that the pointer goes through, so a click on it reaches what is under it. It shows only while no
//! window lies where it falls: over a maximized window, or one moved against the dock, it fades away, and the dock's
//! shadow ends where that window begins, as it did.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{Curve, Tween};
use super::draw::{self, R, Surface};
use super::gdi;

/// How long it takes to come and to go.
const FADE_MS: u32 = 180;
/// How often the windows are looked at while there is a shadow to show, in milliseconds.
pub const LOOK_MS: u32 = 250;

pub struct Shade {
    /// Its window and picture, made when they are first needed.
    win: Option<Surface>,
    up: bool,
    /// How much of it shows, 0 to 1.
    t: Tween,
    /// A window lies where it falls. Taken to be so until the windows were looked at, so that it never flashes over one.
    covered: bool,
    /// Where each island's shadow falls past the dock's window while the dock is out, in screen pixels. Empty: nowhere.
    falls: Vec<RECT>,
}

/// Whether two rectangles share a point. Pure.
fn meet(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Where the shadows of `islands` fall above a dock's window: `band` pixels high, as wide as each island and its shadow.
/// `islands`: in DIPs from the window's corner, which is at `corner` (pixels) on the screen. Pure.
fn falls(islands: &[(R, f32)], corner: (i32, i32), band: i32, scale: f32, reach: f32) -> Vec<RECT> {
    let px = |v: f32| (v * scale).round() as i32;
    islands.iter().map(|(r, _)| RECT { left: corner.0 + px(r.x - reach), top: corner.1 - band, right: corner.0 + px(r.right() + reach), bottom: corner.1 }).collect()
}

/// Whether the window `w` is seen and lies in one of these places.
fn in_the_way(w: HWND, places: &[RECT]) -> bool {
    unsafe {
        if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() || crate::sys::tasks::is_cloaked(w) {
            return false;
        }
        // What is seen of it: a window's own rectangle has a border nobody sees.
        let mut r = RECT::default();
        if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(w, &mut r);
        }
        places.iter().any(|p| meet(&r, p))
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

impl Shade {
    pub fn new() -> Shade {
        Shade { win: None, up: false, t: Tween::new(0.0), covered: true, falls: Vec::new() }
    }

    /// There is a shadow to show: the windows are worth looking at.
    pub fn wanted(&self) -> bool {
        !self.falls.is_empty()
    }

    fn put_away(&mut self) {
        if let (true, Some(s)) = (self.up, &self.win) {
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_HIDE);
            }
        }
        self.up = false;
    }

    /// Nothing to show: no island, no room, or the dock is away. It comes back only after the windows were looked at.
    pub fn none(&mut self) {
        self.falls.clear();
        self.covered = true;
        self.t.set(0.0);
        self.put_away();
    }

    /// Draws the shadows of `islands` (in DIPs from the corner of the dock's window, with their corners' radius, as
    /// `Canvas::panel` draws them) where they reach above that window, `band` DIPs high. `len`: how wide the dock's window
    /// is; `at`: its corner on the screen now, `rest`: while the dock is out (pixels); `veil`: how much of the dock shows.
    /// True while it is still coming or going.
    pub fn show(&mut self, dock: HWND, islands: &[(R, f32)], len: f32, band: f32, at: (i32, i32), rest: (i32, i32), scale: f32, veil: f32) -> bool {
        let high = (band * scale).round() as i32;
        if high <= 0 || islands.is_empty() || veil <= 0.0 {
            self.none();
            return false;
        }
        self.falls = falls(islands, rest, high, scale, draw::shadow_reach());
        let want = if self.covered { 0.0 } else { 1.0 };
        if (self.t.target() - want).abs() > f32::EPSILON {
            self.t.to(want, FADE_MS, Curve::Out);
        }
        let alpha = self.t.value() * veil.min(1.0);
        if alpha < 0.004 {
            self.put_away();
            return !self.t.done();
        }
        let s = self.win.get_or_insert_with(|| {
            let class = gdi::register_class("HullShade", Some(proc_));
            // The pointer goes through it (WS_EX_TRANSPARENT).
            Surface::new(draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT))
        });
        let (wide, top) = ((len * scale).round() as i32, at.1 - high);
        unsafe {
            // On the dock's screen before it is drawn: its picture is made for that screen's scale.
            let _ = SetWindowPos(s.hwnd, None, at.0, top, wide, high, SWP_NOACTIVATE | SWP_NOZORDER);
        }
        // A whole number of pixels, so that it meets the part in the dock's window.
        let down = high as f32 / scale;
        s.draw(len, down, |c| {
            for (r, k) in islands {
                c.shadow(r.x, r.y + down, r.w, r.h, *k, 1.0);
            }
        });
        s.present(at.0, top, alpha);
        if !self.up {
            self.up = true;
            unsafe {
                let _ = ShowWindow(s.hwnd, SW_SHOWNOACTIVATE);
                // Behind the dock, and so behind everything that opens over the dock.
                let _ = SetWindowPos(s.hwnd, Some(dock), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
        !self.t.done()
    }

    /// Looks whether one of these windows lies where the shadow falls. True when that changed: the dock is drawn again.
    pub fn look(&mut self, windows: &[HWND]) -> bool {
        if self.falls.is_empty() {
            return false;
        }
        let covered = windows.iter().any(|w| in_the_way(*w, &self.falls));
        std::mem::replace(&mut self.covered, covered) != covered
    }
}

impl Drop for Shade {
    fn drop(&mut self) {
        if let Some(s) = &self.win {
            unsafe {
                let _ = DestroyWindow(s.hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shadow_falls_above_each_island_as_wide_as_the_island_and_its_reach() {
        // A dock's window with its corner at (0, 2000) on a screen at 125 %: one island from 800 to 1200 DIPs along it.
        let f = falls(&[(R::new(800.0, 3.0, 400.0, 60.0), 20.0)], (0, 2000), 18, 1.25, 22.0);
        assert_eq!(f, vec![RECT { left: 973, top: 1982, right: 1528, bottom: 2000 }]);
        assert!(falls(&[], (0, 2000), 18, 1.25, 22.0).is_empty());
    }

    #[test]
    fn a_window_is_in_the_way_only_where_the_shadow_falls() {
        let fall = RECT { left: 973, top: 1982, right: 1528, bottom: 2000 };
        // Maximized: it ends where the dock's window begins.
        assert!(meet(&RECT { left: 0, top: 0, right: 3840, bottom: 2000 }, &fall));
        // A window that ends above the shadow, or lies beside it, is not.
        assert!(!meet(&RECT { left: 0, top: 0, right: 3840, bottom: 1982 }, &fall));
        assert!(!meet(&RECT { left: 0, top: 1000, right: 973, bottom: 2000 }, &fall));
        assert!(meet(&RECT { left: 0, top: 1000, right: 974, bottom: 2000 }, &fall));
    }
}
