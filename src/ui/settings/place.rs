//! Settings in a place it is given: a half or a quarter of the screen, a zone of a layout, all of it. Windows does that with
//! any window that can be resized (dragged to an edge, Win+arrows), and Hull's layouts do. There it fills the place to its
//! corners, without the room for a shadow around it. Its own size and place are kept, and it has them again when it is dragged
//! away by its header.

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::DragDetect;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{M, SMALLEST, Settings, State, pointer, view};
use crate::sys::snap;
use crate::ui::{gdi, with_app};

/// The least Windows may make of it (of `SMALLEST`): what is in it is drawn that much smaller then.
const LEAST: f32 = 0.6;

fn wide(r: &RECT) -> i32 {
    r.right - r.left
}

fn high(r: &RECT) -> i32 {
    r.bottom - r.top
}

/// What is drawn in a place of `w`×`h` pixels, at `k` pixels to a DIP: how large it is in DIPs, and the zoom. Where there is
/// less room than the pages need, all of it is smaller. Pure.
pub fn filled(w: i32, h: i32, k: f32) -> ((f32, f32), f32) {
    let (w, h) = (w.max(1) as f32 / k, h.max(1) as f32 / k);
    let zoom = (w / SMALLEST.0).min(h / SMALLEST.1).min(1.0);
    ((w / zoom, h / zoom), zoom)
}

/// The window's own size with its margin, in pixels, at `k` pixels to a DIP (as `Surface::draw` makes it).
fn outer(size: (f32, f32), k: f32) -> (i32, i32) {
    let one = |v: f32| ((v + M * 2.0) * k - 0.01).ceil() as i32;
    (one(size.0), one(size.1))
}

/// Whether a window of this size is as large as one of `own` (its size on this screen, and on the one it was on), give or
/// take what rounding does. Pure.
fn floats(size: (i32, i32), own: [(i32, i32); 2]) -> bool {
    own.iter().any(|o| (o.0 - size.0).abs() <= 4 && (o.1 - size.1).abs() <= 4)
}

/// Where the window goes (its corner, with the margin of `m` pixels) when it is dragged out of `place`: pressed at `from`, the
/// pointer is at `to` now. As far along its header as it was, so the pointer still has it. Pure.
fn taken(place: RECT, from: (i32, i32), to: (i32, i32), outer: (i32, i32), m: i32) -> (i32, i32) {
    let along = (from.0 - place.left) as f32 / wide(&place).max(1) as f32;
    (to.0 - m - (along.clamp(0.0, 1.0) * (outer.0 - m * 2) as f32).round() as i32, to.1 - m - (from.1 - place.top))
}

/// Which part of the window's frame an edge is to Windows, which resizes it by that.
pub fn frame_part(edges: (i32, i32)) -> Option<u32> {
    Some(match edges {
        (0, 0) => return None,
        (-1, -1) => HTTOPLEFT,
        (1, -1) => HTTOPRIGHT,
        (-1, 1) => HTBOTTOMLEFT,
        (1, 1) => HTBOTTOMRIGHT,
        (-1, _) => HTLEFT,
        (1, _) => HTRIGHT,
        (_, -1) => HTTOP,
        _ => HTBOTTOM,
    })
}

impl Settings {
    /// Pixels from the window's corner to where that is in what is drawn (DIPs): the margin is not there in a given place.
    pub(super) fn spot(&self, x: i32, y: i32) -> (f32, f32) {
        let (x, y) = self.surf.dip(x, y);
        let cut = self.s.cut();
        (x + cut, y + cut)
    }

    /// The window's corner on the screen.
    pub(super) fn corner(&self) -> (i32, i32) {
        self.s.given.map_or(self.s.origin, |r| (r.left, r.top))
    }
}

impl State {
    /// How much of the margin is not there.
    pub(super) fn cut(&self) -> f32 {
        if self.given.is_some() { M } else { 0.0 }
    }
}

fn scale(hwnd: HWND) -> f32 {
    gdi::dpi(hwnd) as f32 / 96.0
}

/// Windows, or a layout, moved or resized the window (what Hull does itself does not come here: its state is in use then).
/// With its own size it floats; with any other it was given a place.
pub fn placed(hwnd: HWND, sized: bool) {
    let r = gdi::window_rect(hwnd);
    let zoomed = unsafe {
        if IsIconic(hwnd).as_bool() {
            return;
        }
        IsZoomed(hwnd).as_bool()
    };
    // Whatever Windows makes of the largest size on this screen.
    let given = if zoomed { snap::work_area(hwnd) } else { r };
    let k = scale(hwnd);
    with_app(|a| {
        let s = &mut a.settings.s;
        if !s.pres.open || s.sizing.is_some() {
            return;
        }
        let was = s.given;
        if !zoomed && floats((wide(&r), high(&r)), [s.outer, outer(s.size, k)]) {
            (s.given, s.origin) = (None, (r.left, r.top));
        } else {
            s.given = Some(given);
        }
        if sized || s.given != was {
            gdi::invalidate(hwnd);
        }
    });
}

/// Pressed on its header at `at` while it has a given place: dragged on, it comes out of there with its own size, under the
/// pointer. Returns where the pointer is then; None when it was only a click.
pub fn take_away(hwnd: HWND, at: POINT) -> Option<(i32, i32)> {
    if !unsafe { DragDetect(hwnd, at) }.as_bool() {
        return None;
    }
    let to = pointer();
    bring_out(hwnd, (at.x, at.y), to)?;
    Some(to)
}

/// Out of its given place, held by its header: pressed at `from`, the pointer at `to` now.
fn bring_out(hwnd: HWND, from: (i32, i32), to: (i32, i32)) -> Option<()> {
    let k = scale(hwnd);
    let (size, origin) = with_app(|a| {
        let s = &mut a.settings.s;
        let size = outer(s.size, k);
        let origin = taken(s.given?, from, to, size, (M * k).round() as i32);
        Some((size, origin))
    })
    .flatten()?;
    unsafe {
        if IsZoomed(hwnd).as_bool() {
            // Not maximized any more, and there at once. Counted from the corner of the work area.
            let (work, screen) = (snap::work_area(hwnd), gdi::monitor_of(hwnd));
            let (x, y) = (origin.0 - (work.left - screen.left), origin.1 - (work.top - screen.top));
            let p = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, showCmd: SW_SHOWNORMAL.0 as u32, rcNormalPosition: gdi::rect(x, y, x + size.0, y + size.1), ..Default::default() };
            let _ = SetWindowPlacement(hwnd, &p);
        }
    }
    with_app(|a| {
        (a.settings.s.given, a.settings.s.origin) = (None, origin);
        view::render(a);
    })
}

/// How large the window may be: maximized it fills the work area, no more (Windows would put a frame past the edges of the
/// screen, and this window has none).
pub fn limits(hwnd: HWND, m: &mut MINMAXINFO) {
    let (work, screen) = (snap::work_area(hwnd), gdi::monitor_of(hwnd));
    let k = scale(hwnd) * LEAST;
    m.ptMaxPosition = POINT { x: work.left - screen.left, y: work.top - screen.top };
    m.ptMaxSize = POINT { x: wide(&work), y: high(&work) };
    m.ptMinTrackSize = POINT { x: (SMALLEST.0 * k) as i32, y: (SMALLEST.1 * k) as i32 };
}

/// The scaling is another one: a screen's was changed, or it came to another screen. `r` is where Windows would have it.
pub fn scaled(hwnd: HWND, r: RECT) {
    with_app(|a| {
        let s = &mut a.settings.s;
        if s.pres.open && s.given.is_none() && s.sizing.is_none() {
            s.origin = (r.left, r.top);
            view::render(a);
        }
    });
    // In a given place, or moved there by Hull's own drawing: Windows says next how large it is.
    gdi::invalidate(hwnd);
}

/// Whether the picture is as large as the window, and all that can be clicked is in it (a row can be scrolled half out of
/// the page), and the zoom (`selftest settings`).
pub fn whole() -> (bool, f32) {
    with_app(|a| {
        view::render(a);
        let st = &a.settings;
        let r = gdi::window_rect(st.hwnd);
        let (left, top) = st.spot(0, 0);
        let (right, bottom) = st.spot(wide(&r), high(&r));
        let inside = st.s.hits.iter().all(|(h, _)| h.x >= left && h.right() <= right && h.cy() > top && h.cy() < bottom);
        ((st.surf.w, st.surf.h) == (wide(&r), high(&r)) && !st.s.hits.is_empty() && inside, st.surf.scale / scale(st.hwnd))
    })
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::snap::{LAYOUTS, zone_rect};

    #[test]
    fn it_fits_every_place_it_is_given() {
        // Small and large screens, at the scalings Windows offers for them; beside others too.
        for (work, k) in [
            (gdi::rect(0, 0, 1366, 728), 1.0),
            (gdi::rect(-1920, -200, 0, 840), 1.25),
            (gdi::rect(0, 60, 2880, 1680), 2.0),
            (gdi::rect(1920, 0, 5760, 2112), 1.5),
            (gdi::rect(0, 0, 1080, 1872), 1.0),
        ] {
            let zones = LAYOUTS.iter().flat_map(|l| l.zones).map(|z| zone_rect(work, *z));
            for r in zones.chain([work]) {
                let ((w, h), zoom) = filled(wide(&r), high(&r), k);
                assert!(w >= SMALLEST.0 - 0.01 && h >= SMALLEST.1 - 0.01 && zoom <= 1.0, "{r:?} at {k}: {w}×{h}, {zoom}");
                // To the pixel, as `Surface::draw` counts them, and no smaller than it has to be.
                let px = |v: f32| (v * k * zoom - 0.01).ceil() as i32;
                assert_eq!((px(w), px(h)), (wide(&r), high(&r)), "{r:?} at {k}");
                assert!(zoom == 1.0 || (w - SMALLEST.0).abs() < 0.01 || (h - SMALLEST.1).abs() < 0.01);
            }
        }
        assert_eq!(filled(1440, 1800, 2.0), ((720.0, 900.0), 1.0));
    }

    #[test]
    fn its_own_size_floats_and_any_other_was_given() {
        let own = |k| outer((900.0, 640.0), k);
        assert_eq!(own(2.0), (1912, 1392));
        // Where it was moved to, on this screen or from one with another scaling.
        assert!(floats((1912, 1392), [own(2.0), own(2.0)]));
        assert!(floats((1434, 1044), [own(2.0), own(1.5)]) && floats((1912, 1392), [own(2.0), own(1.5)]));
        assert!(floats((1433, 1045), [own(2.0), own(1.5)]), "rounded another way");
        // Halves, quarters, all of it.
        for size in [(1440, 1800), (1440, 900), (2880, 1800), (1912, 1800), (1440, 1392)] {
            assert!(!floats(size, [own(2.0), own(1.5)]), "{size:?}");
        }
    }

    #[test]
    fn dragged_away_it_is_under_the_pointer() {
        let (m, size) = (56, (1912, 1392));
        for place in [gdi::rect(0, 0, 1440, 1800), gdi::rect(0, 0, 2880, 1800), gdi::rect(-2560, -300, -1280, 420), gdi::rect(2880, 1800, 3500, 2400)] {
            for along in [0, 25, 50, 75, 99] {
                let from = (place.left + wide(&place) * along / 100, place.top + 40);
                let to = (from.0 + 9, from.1 + 200);
                let (x, y) = taken(place, from, to, size, m);
                // The pointer is on the header, as far down it, and as far along what is seen of the window.
                assert_eq!(to.1 - (y + m), 40);
                let there = (to.0 - (x + m)) as f32 / (size.0 - m * 2) as f32;
                assert!((there - along as f32 / 100.0).abs() < 0.01, "{place:?} at {along}: {there}");
            }
        }
    }
}
