//! One dock and one top bar on each screen, when the settings ask for it (`[dock] all_monitors`, `[topbar]
//! all_monitors`). The main screen's are the ones Hull always has; the others are drawn by the same code with their own
//! window, size and pointer state, and share what they show (the windows, the tray, the status).
//!
//! Also where every panel goes. A panel (the control centre, notifications, the calendar, the tray, a menu, a window
//! preview) belongs to a bar: it opens on the inner side of it, `GAP` away from what is drawn there, centred on the item it
//! came from and kept on the screen. Opened by a key, it goes to where its item is now, so a shortcut and a click put it
//! in the same place. While it is open, its bar stays.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, RECT};

use super::config::Edge;
use super::{gdi, with_app};

/// Between a bar (what is drawn of it) and anything opened from it, and between a panel and the screen's edges (DIPs).
pub const GAP: f32 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Bar,
    Dock,
}

/// Where a panel belongs: the item it opened from (screen pixels) and the bar that holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub item: RECT,
    pub edge: Edge,
    /// The bar's inner side: the y (or x, on a side edge) its picture ends at, in pixels.
    pub line: i32,
    pub screen: RECT,
    /// None: opened from no bar (there is none to show): the corner.
    pub host: Option<Host>,
}

thread_local! {
    /// The screen the last panel was asked for from (a bar or dock there was used), for a moment.
    static ASKED: Cell<Option<(RECT, std::time::Instant)>> = const { Cell::new(None) };
    /// The item a panel is being opened from now, for a moment.
    static ANCHOR: Cell<Option<(Anchor, std::time::Instant)>> = const { Cell::new(None) };
    /// The bar the panel that is open belongs to.
    static HOST: Cell<Option<Host>> = const { Cell::new(None) };
}

/// The anchor for an item (screen pixels) on a bar's or dock's window.
pub fn anchor_of(hwnd: HWND, item: RECT, on_dock: bool) -> Anchor {
    let (edge, line, screen) = if on_dock { super::taskbar::inner_line(hwnd) } else { super::topbar::inner_line(hwnd) };
    Anchor { item, edge, line, screen, host: Some(if on_dock { Host::Dock } else { Host::Bar }) }
}

/// An item of a bar (or the dock) was clicked to open a panel: the panel opens on its screen, at it.
pub fn anchor_at(hwnd: HWND, item: RECT, on_dock: bool) {
    point_at(hwnd);
    ANCHOR.with(|a| a.set(Some((anchor_of(hwnd, item, on_dock), std::time::Instant::now()))));
}

/// As `anchor_at`, for an item that is on no bar: in a panel of one's, which says where what opens goes.
pub fn anchor_given(hwnd: HWND, anchor: Anchor) {
    point_at(hwnd);
    ANCHOR.with(|a| a.set(Some((anchor, std::time::Instant::now()))));
}

/// Forgets what was last clicked: what opens next was asked for another way (a shortcut, the trackpad, the command line). A
/// click that closed a panel would else still place the next one.
pub fn forget_anchor() {
    ANCHOR.with(|a| a.set(None));
}

/// Where a panel goes now: at what was just clicked; else at the first of `items` that is on a bar or the dock; else at the
/// end of whichever bar shows; else the top right corner. Its bar is kept shown while it is open (see `host`).
pub fn panel_anchor(items: &[&str]) -> Anchor {
    let a = clicked().unwrap_or_else(|| default_anchor(items));
    HOST.with(|h| h.set(a.host));
    a
}

/// The same for what goes to one of `items` or to no bar at all: what was just clicked, else the first of them that is on a
/// bar or the dock of the screen `s`, else nothing (with no `items`, always).
pub fn icon_anchor(items: &[&str], s: &RECT) -> Option<Anchor> {
    let a = clicked().filter(|_| !items.is_empty()).or_else(|| at_item(items, s));
    HOST.with(|h| h.set(a.and_then(|a| a.host)));
    a
}

/// The item that was clicked just now, once.
fn clicked() -> Option<Anchor> {
    ANCHOR.with(|a| a.take()).filter(|(_, t)| t.elapsed().as_millis() < 1500).map(|(a, _)| a)
}

fn at_item(items: &[&str], s: &RECT) -> Option<Anchor> {
    items.iter().find_map(|item| {
        let bar = super::topbar::item_rect(item, s).map(|(h, r)| anchor_of(h, r, false));
        bar.or_else(|| super::taskbar::item_rect(item, s).map(|(h, r)| anchor_of(h, r, true)))
    })
}

fn default_anchor(items: &[&str]) -> Anchor {
    let s = panel_screen();
    if let Some(a) = at_item(items, &s) {
        return a;
    }
    let (dock_empty, bar_empty) = super::config::empty();
    let c = super::config::get();
    // The far end of the bar (or the dock), where such items usually sit.
    let end = |edge: Edge, line: i32, host: Host| {
        let item = if edge.vertical() { RECT { left: line, top: s.bottom - 1, right: line, bottom: s.bottom } } else { RECT { left: s.right - 1, top: line, right: s.right, bottom: line } };
        Anchor { item, edge, line, screen: s, host: Some(host) }
    };
    if !bar_empty {
        if let Some((_, line, _)) = super::topbar::main_line() {
            return end(c.bar_edge, line, Host::Bar);
        }
    }
    if !dock_empty {
        if let Some((_, line, _)) = super::taskbar::main_line() {
            return end(c.dock_edge, line, Host::Dock);
        }
    }
    Anchor { item: RECT { left: s.right - 1, top: s.top, right: s.right, bottom: s.top }, edge: Edge::Top, line: s.top, screen: s, host: None }
}

impl Anchor {
    /// Where a panel `w`×`h` pixels goes (its top-left, without the shadow margin), `gap` pixels from the bar: centred on
    /// the item and kept on the screen. Pure.
    pub fn place(&self, w: i32, h: i32, gap: i32) -> (i32, i32) {
        let s = self.screen;
        let fit = |v: i32, lo: i32, hi: i32| v.clamp(lo, hi.max(lo));
        let x = fit((self.item.left + self.item.right) / 2 - w / 2, s.left + gap, s.right - gap - w);
        let y = fit((self.item.top + self.item.bottom) / 2 - h / 2, s.top + gap, s.bottom - gap - h);
        match self.edge {
            Edge::Top => (x, self.line + gap),
            Edge::Bottom => (x, (self.line - gap - h).max(s.top + gap)),
            Edge::Left => (self.line + gap, y),
            Edge::Right => ((self.line - gap - w).max(s.left + gap), y),
        }
    }

    /// The same anchor, keeping clear of a bar or the dock at the top and the bottom of its screen, shown or hidden, `scale`
    /// pixels to a DIP: a tall panel then ends before it.
    pub fn clear(mut self, scale: f32) -> Anchor {
        let c = super::config::get();
        let main = self.screen == gdi::screen();
        for e in [Edge::Top, Edge::Bottom] {
            if e == self.edge {
                continue;
            }
            // One bar per screen, or this one's.
            let bar = if c.bar_edge == e && !super::config::empty().1 && (main || c.bar_all_monitors) { super::topbar::visible_thickness() } else { 0.0 };
            let dock = if c.dock_edge == e && !super::config::empty().0 && (main || c.dock_all_monitors) { super::taskbar::visible_thickness() } else { 0.0 };
            let d = (bar.max(dock) * scale).round() as i32;
            if e == Edge::Top { self.screen.top += d } else { self.screen.bottom -= d }
        }
        self
    }

    /// Whether two panels this wide fit beside each other. Pure.
    pub fn fits_two(&self, w: i32, w2: i32, gap: i32) -> bool {
        let s = self.screen;
        let taken = match self.edge {
            Edge::Left => self.line - s.left,
            Edge::Right => s.right - self.line,
            _ => 0,
        };
        w + w2 + gap * 3 <= s.right - s.left - taken
    }

    /// Where a panel goes (as in `place`) and a second one that belongs to it, given as (width, height). Beside it, where there
    /// is more room: away from a bar at a side, else the emptier side, the first giving way when it is short. Their ends at the
    /// bar line up. On a screen too narrow for both, past the first as seen from the bar. Pure.
    pub fn place_two(&self, a: (i32, i32), b: (i32, i32), gap: i32) -> ((i32, i32), (i32, i32)) {
        let s = self.screen;
        let (mut x, mut y) = self.place(a.0, a.1, gap);
        let (lo, hi) = (s.left + gap, s.right - gap);
        let (top, bottom) = (s.top + gap, s.bottom - gap);
        if self.fits_two(a.0, b.0, gap) {
            let before = match self.edge {
                Edge::Left => false,
                Edge::Right => true,
                _ => x - lo >= hi - (x + a.0),
            };
            let mut x2 = if before { x - gap - b.0 } else { x + a.0 + gap };
            let by = (lo - x2).max(0) - (x2 + b.0 - hi).max(0);
            (x, x2) = (x + by, x2 + by);
            let low = match self.edge {
                Edge::Top => false,
                Edge::Bottom => true,
                _ => y + a.1 / 2 > (s.top + s.bottom) / 2,
            };
            let y2 = if low { y + a.1 - b.1 } else { y };
            return ((x, y), (x2, y2.clamp(top, (bottom - b.1).max(top))));
        }
        if self.edge == Edge::Bottom {
            return ((x, y), (x, (y - gap - b.1).max(top)));
        }
        if self.edge.vertical() {
            y = y.clamp(top, (bottom - a.1 - gap - b.1).max(top));
        }
        ((x, y), (x, y + a.1 + gap))
    }

    /// How high a panel can be without lying over the bar it is at or leaving the screen, `gap` pixels free at both ends. Pure.
    pub fn room(&self, gap: i32) -> i32 {
        let (top, bottom) = match self.edge {
            Edge::Top => (self.line, self.screen.bottom),
            Edge::Bottom => (self.screen.top, self.line),
            _ => (self.screen.top, self.screen.bottom),
        };
        bottom - top - gap * 2
    }

    /// Where in a panel `w`×`h` (DIPs, at `m` from its window's corner) it grows from: the side facing the bar. Pure.
    pub fn origin(&self, w: f32, h: f32, m: f32) -> (f32, f32) {
        match self.edge {
            Edge::Top => (m + w / 2.0, m),
            Edge::Bottom => (m + w / 2.0, m + h),
            Edge::Left => (m, m + h / 2.0),
            Edge::Right => (m + w, m + h / 2.0),
        }
    }

    /// A step of `d` away from the panel's resting place toward the bar, which it slides from. Pure.
    pub fn toward(&self, d: f32) -> (f32, f32) {
        match self.edge {
            Edge::Top => (0.0, -d),
            Edge::Bottom => (0.0, d),
            Edge::Left => (-d, 0.0),
            Edge::Right => (d, 0.0),
        }
    }
}

impl Default for Anchor {
    fn default() -> Self {
        Anchor { item: RECT::default(), edge: Edge::Top, line: 0, screen: RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, host: None }
    }
}

/// A panel opens at this anchor without a click on a bar's item having asked for it: its bar is kept shown all the same.
pub fn hosted(a: Anchor) -> Anchor {
    HOST.with(|h| h.set(a.host));
    a
}

/// The bar the open panel belongs to (kept shown while it is open).
pub fn host() -> Option<Host> {
    HOST.with(|h| h.get())
}

/// How far in from a screen edge the main screen's bar (or dock) there reaches when it is out, whether it is now or not, in
/// DIPs (0: none): for what keeps its place while they come and go.
pub fn inset_at_rest(edge: Edge) -> f32 {
    let c = super::config::get();
    let (dock_empty, bar_empty) = super::config::empty();
    let bar = if c.bar_edge == edge && !bar_empty { super::topbar::visible_thickness() } else { 0.0 };
    let dock = if c.dock_edge == edge && !dock_empty { super::taskbar::visible_thickness() } else { 0.0 };
    bar.max(dock)
}

/// Where the free part of screen `s` begins at its top, in pixels: below a bar or dock there, shown or hidden, whether windows
/// keep out of it or not.
pub fn free_top(s: RECT, scale: f32) -> i32 {
    let a = Anchor { screen: s, edge: Edge::Left, ..Default::default() }.clear(scale);
    if s == gdi::screen() { a.screen.top.max(gdi::work_area().top) } else { a.screen.top }
}

/// Screens came or went, or the settings changed: one dock and bar on each screen that should have them.
pub fn sync() {
    // Slid away, the island is not drawn; but beside another screen it waits in another place.
    with_app(|a| {
        a.island.away = false;
        gdi::invalidate(a.island.hwnd);
    });
    super::taskbar::sync_screens();
    super::topbar::sync_screens();
    if let Some(m) = super::covered() {
        super::taskbar::stay_covered(&m);
        super::topbar::stay_covered(&m);
    }
    super::autohide::screen_changed();
}

/// What is seen of a window that slid past an edge of its own screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kept {
    /// Where the window goes: never on another screen.
    pub window: RECT,
    /// The corner of its picture that is seen there, in pixels.
    pub from: (i32, i32),
    /// False: nothing is left of it. The window waits at the edge, one pixel large.
    pub seen: bool,
}

/// A window at `frame` cut off at the edges of screen `s`, which it belongs to. Another screen can begin right there, and what
/// slides past the edge would be seen on it; its scaling can be another one, which would be the window's from then on. Pure.
pub fn keep_on(frame: RECT, s: RECT) -> Kept {
    let r = RECT { left: frame.left.max(s.left), top: frame.top.max(s.top), right: frame.right.min(s.right), bottom: frame.bottom.min(s.bottom) };
    if r.left < r.right && r.top < r.bottom {
        return Kept { window: r, from: (r.left - frame.left, r.top - frame.top), seen: true };
    }
    let (x, y) = (frame.left.clamp(s.left, s.right - 1), frame.top.clamp(s.top, s.bottom - 1));
    Kept { window: RECT { left: x, top: y, right: x + 1, bottom: y + 1 }, from: (0, 0), seen: false }
}

/// `selftest fullscreen`: bars that hide are cut off at the screen's edge also where it is the only screen.
pub static TRYING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The screen a bar or dock on `s` must not leave when it slides `off` pixels past its edge. None: it is out, or there is no
/// other screen it could be seen on.
pub fn bounds(s: RECT, off: i32) -> Option<RECT> {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};
    let several = || unsafe { GetSystemMetrics(SM_CMONITORS) } > 1 && !super::film::on() || TRYING.load(std::sync::atomic::Ordering::Relaxed);
    (off > 0 && several()).then_some(s)
}

/// Where the window of a bar on screen `s` goes whose strip is `rest`, with its corner at `at` (see `autohide::Reveal::spot`).
pub fn put_at(rest: RECT, at: (i32, i32), s: RECT) -> RECT {
    let frame = RECT { left: at.0, top: at.1, right: at.0 + rest.right - rest.left, bottom: at.1 + rest.bottom - rest.top };
    let off = (at.0 - rest.left).abs() + (at.1 - rest.top).abs();
    bounds(s, off).map_or(frame, |s| keep_on(frame, s).window)
}

/// A bar or dock window was used: a panel it opens goes to its screen.
pub fn point_at(hwnd: HWND) {
    ASKED.with(|a| a.set(Some((gdi::monitor_of(hwnd), std::time::Instant::now()))));
}

/// Where a panel opens: the screen a bar or dock was just used on, else (one bar or dock per screen) the screen under the
/// pointer, else the main screen.
pub fn panel_screen() -> RECT {
    let c = super::config::get();
    let asked = ASKED.with(|a| a.take()).filter(|(_, t)| t.elapsed().as_millis() < 1500).map(|(r, _)| r);
    match asked {
        Some(r) => r,
        None if c.bar_all_monitors || c.dock_all_monitors => gdi::pointer_monitor(),
        None => gdi::screen(),
    }
}

#[cfg(test)]
mod place_tests {
    use super::*;

    #[test]
    fn a_hidden_bar_is_never_on_another_screen() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        let on = |a: &RECT, b: &RECT| a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
        // The main screen with others below, above, on its left and right (at other sizes, as another scaling has them); one of
        // them with its neighbours; and one that begins left of and above the main one.
        let main = r(0, 0, 1920, 1080);
        let around = [r(0, 1080, 2560, 2520), r(-200, -1440, 2360, 0), r(-1080, -300, 0, 1620), r(1920, -500, 5760, 1660)];
        for (own, others) in [(main, &around[..]), (r(-1080, -300, 0, 1620), &[main, r(-3000, 0, -1080, 1080)][..]), (r(-200, -1440, 2360, 0), &[main][..])] {
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                // 60 DIPs at 100, 150 and 200%.
                for t in [60, 90, 120] {
                    let rest = crate::sys::appbar::strip(own, edge, t);
                    let far = t + t / 15;
                    for off in 0..=far {
                        let (x, y) = super::super::topbar::slid(rest, edge, off);
                        let frame = r(x, y, x + rest.right - rest.left, y + rest.bottom - rest.top);
                        let k = keep_on(frame, own);
                        let what = format!("{edge:?} of {own:?}, {off} of {far}: {k:?}");
                        assert!(others.iter().all(|o| !on(&k.window, o)), "{what}");
                        assert!(on(&k.window, &own) && crate::ui::gdi::rect(k.window.left.max(own.left), k.window.top.max(own.top), k.window.right.min(own.right), k.window.bottom.min(own.bottom)) == k.window, "{what}");
                        // What shows is where it would have been, and it is gone once it is all the way out.
                        assert_eq!(k.seen, off < t, "{what}");
                        if k.seen {
                            assert_eq!((k.window.left - k.from.0, k.window.top - k.from.1), (x, y), "{what}");
                        }
                    }
                }
            }
        }
        assert_eq!(keep_on(crate::sys::appbar::strip(main, Edge::Bottom, 60), main).window, crate::sys::appbar::strip(main, Edge::Bottom, 60), "out, it is whole");
    }

    const S: RECT = RECT { left: 0, top: 0, right: 1800, bottom: 1000 };

    fn at(l: i32, t: i32, edge: Edge, line: i32) -> Anchor {
        Anchor { item: RECT { left: l, top: t, right: l + 30, bottom: t + 30 }, edge, line, screen: S, host: None }
    }

    #[test]
    fn panels_open_beside_their_bar() {
        // Under the top bar: centred on the item; at the corner, kept on the screen.
        assert_eq!(at(885, 2, Edge::Top, 30).place(400, 500, 10), (700, 40));
        assert_eq!(at(1750, 2, Edge::Top, 30).place(400, 500, 10), (1390, 40));
        assert_eq!(at(4, 2, Edge::Top, 30).place(400, 500, 10), (10, 40));
        // Above the dock, the same distance away.
        assert_eq!(at(885, 950, Edge::Bottom, 942).place(400, 500, 10), (700, 432));
        // Beside a side bar.
        assert_eq!(at(4, 480, Edge::Left, 52).place(400, 300, 10), (62, 345));
        assert_eq!(at(1760, 980, Edge::Right, 1748).place(400, 300, 10), (1338, 690));
        // Two that belong together: the second on the emptier side, their ends at the bar in line.
        let (a, b) = ((300, 500), (300, 200));
        assert_eq!(at(1750, 950, Edge::Bottom, 942).place_two(a, b, 10), ((1490, 432), (1180, 732)));
        assert_eq!(at(1750, 2, Edge::Top, 30).place_two(a, b, 10), ((1490, 40), (1180, 40)));
        assert_eq!(at(4, 2, Edge::Top, 30).place_two(a, b, 10), ((10, 40), (320, 40)));
        assert_eq!(at(885, 2, Edge::Top, 30).place_two(a, b, 10), ((750, 40), (440, 40)));
        // Away from a bar at a side, and never off the screen.
        assert_eq!(at(4, 900, Edge::Left, 52).place_two(a, b, 10), ((62, 490), (372, 790)));
        assert_eq!(at(1760, 2, Edge::Right, 1748).place_two(a, b, 10), ((1438, 10), (1128, 10)));
        // Too little room on either side: the first moves over. None at all: past it.
        let small = |edge, line, w| Anchor { item: RECT { left: w / 2, top: 0, right: w / 2, bottom: 0 }, edge, line, screen: RECT { right: w, ..S }, host: None };
        assert_eq!(small(Edge::Top, 30, 700).place_two(a, b, 10), ((320, 40), (10, 40)));
        assert_eq!(small(Edge::Top, 30, 500).place_two(a, b, 10), ((100, 40), (100, 550)));
        assert_eq!(small(Edge::Bottom, 942, 500).place_two(a, b, 10), ((100, 432), (100, 222)));
        // Taller than the room above the dock: kept on the screen.
        assert_eq!(at(885, 950, Edge::Bottom, 942).place(400, 2000, 10).1, 10);
    }

    /// With real windows, on a desktop of the test's own that nobody sees.
    #[test]
    fn a_hidden_bar_lets_the_pointer_through() {
        use crate::ui::draw::{self, Surface};
        use windows::Win32::Foundation::{COLORREF, LPARAM, LRESULT, POINT, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::{PCWSTR, w};
        windows::core::link!("user32.dll" "system" fn CreateDesktopW(name: PCWSTR, device: PCWSTR, mode: *const u8, flags: u32, access: u32, security: *const u8) -> *mut u8);
        windows::core::link!("user32.dll" "system" fn SetThreadDesktop(desktop: *mut u8) -> i32);
        unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        // A thread that has no window yet, nor COM, which makes one.
        let seen = std::thread::spawn(|| unsafe {
            let desktop = CreateDesktopW(w!("hull-test-bars"), PCWSTR::null(), std::ptr::null(), 0, 0x1FF, std::ptr::null());
            assert!(!desktop.is_null() && SetThreadDesktop(desktop) != 0);
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
            let class = gdi::register_class("HullTestBar", Some(plain));
            let strip = draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_NOACTIVATE);
            let _ = SetLayeredWindowAttributes(strip, COLORREF(0), 1, LWA_ALPHA);
            let _ = SetWindowPos(strip, Some(HWND_TOPMOST), 0, 0, 400, 2, SWP_SHOWWINDOW | SWP_NOACTIVATE);
            let bar = draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_NOACTIVATE);
            let mut s = Surface::new(bar);
            s.draw(300.0, 60.0, |c| c.rect(0.0, 0.0, 300.0, 60.0, draw::theme::accent()));
            s.keep_on(Some(gdi::screen()));
            [0, 20, 1000, 0].map(|off| {
                s.present(0, -off, 1.0);
                let _ = ShowWindow(bar, SW_SHOWNOACTIVATE);
                let r = gdi::window_rect(bar);
                (r.top, r.bottom == s.h - off || r.bottom == 1, WindowFromPoint(POINT::default()) == bar, s.spot(0, 0).1 == s.dip(0, off).1 || off == 1000)
            })
        });
        assert_eq!(seen.join().unwrap(), [(0, true, true, true), (0, true, true, true), (0, true, false, true), (0, true, true, true)]);
    }
}
