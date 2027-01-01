//! Auto-hide for the dock and the top bar: with it on, a bar gives its strip back to other windows, slides off its edge,
//! and slides back while the mouse touches that edge or is over the bar (or a panel opened from it is open).
//!
//! A bar can hide only for windows (`hide_for_windows`): it stays out while no window lies where it is, and slides away
//! when one is moved or opened there, or fills the screen. Windows tells when to look (`look`): the window in front moved
//! (dragged, maximized, snapped by a key), another came to the front, one opened or closed. Hull's own tick looks too, once
//! a second, for a window behind that was moved by its program. While the bar is out with nothing under it, the pointer is
//! not looked at.
//!
//! A bar with nothing on it is hidden the same way, with no edge to touch: it comes out only while something is being
//! dragged, to take it. While something is dragged both bars are out, whatever the settings.
//!
//! A strip two pixels thick, invisible, lies along each hidden bar's edge: the pointer touching it wakes the polling
//! (every 40 ms; every 15 for a bar that comes and goes at once) that shows the bar and hides it again; once both bars are
//! hidden and still, the polling stops, so an auto-hidden bar costs nothing while the pointer is elsewhere. Opening the
//! launcher or a panel by key wakes it too.
//!
//! Other programs have windows above all others too, and one that lies over a strip has the touch instead: Explorer's in a
//! corner of the screen, at times. Once a second, with Hull's tick, a strip that is covered goes above it again (`tick`).

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{Curve, Tween};
use super::config::Edge;
use super::screens::Host;
use super::{App, gdi, with_app};

pub const TIMER_AUTOHIDE: usize = 41;
/// Set when Windows tells of a window that moved: a moment later it is looked whether one lies where a bar is. A window being
/// dragged says so many times a second.
pub const TIMER_WINDOWS: usize = 43;
const WINDOWS_MS: u32 = 60;

/// What a strip has as its user data: whose it is.
const DOCK: isize = 1;
const BAR: isize = 2;

pub struct Reveal {
    pub enabled: bool,
    pub t: Tween,
    out_since: Option<Instant>,
}

impl Reveal {
    pub fn new() -> Reveal {
        Reveal { enabled: false, t: Tween::new(1.0), out_since: None }
    }

    /// 1 shown, 0 hidden.
    pub fn value(&self) -> f32 {
        if self.enabled { self.t.value() } else { 1.0 }
    }

    pub fn moving(&self) -> bool {
        self.enabled && !self.t.done()
    }

    /// Slid away and still: `n` as it is. Pictures of Hull are taken of what is hidden, too.
    pub fn away(&self, n: usize) -> Option<usize> {
        (self.enabled && self.t.target() < 0.5 && self.t.done() && !super::shots::active() && !super::film::on()).then_some(n)
    }

    /// Where the window of a bar goes whose strip is `rest`: there, or past its edge while it is slid away (`far`: how many
    /// pixels take it off the screen).
    pub fn spot(&self, rest: RECT, edge: Edge, far: i32) -> (i32, i32) {
        super::topbar::slid(rest, edge, if self.away(1).is_some() { far } else { 0 })
    }

    /// `instant`: at once, with no slide and no wait.
    fn want(&mut self, show: bool, linger_ms: u32, instant: bool) -> bool {
        if show {
            self.out_since = None;
            if self.t.target() < 0.5 {
                if instant { self.t.set(1.0) } else { self.t.to(1.0, 280, Curve::Drawer) }
                return true;
            }
            return false;
        }
        let since = *self.out_since.get_or_insert_with(Instant::now);
        if self.t.target() > 0.5 && (instant || since.elapsed() >= Duration::from_millis(linger_ms as u64)) {
            if instant { self.t.set(0.0) } else { self.t.to(0.0, 160, Curve::Out) }
            return true;
        }
        false
    }
}

impl Default for Reveal {
    fn default() -> Self {
        Reveal::new()
    }
}

thread_local! {
    /// The edge strips, made as needed and kept: one for each auto-hidden dock and bar, on its screen's edge.
    static EDGES: std::cell::RefCell<Vec<HWND>> = const { std::cell::RefCell::new(Vec::new()) };
    static POLLING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Where the pointer was last, and for how many looks in a row.
    static STILL: std::cell::Cell<((i32, i32), u32)> = const { std::cell::Cell::new(((0, 0), 0)) };
    /// It is looked at seldom now: it rests on a bar that is out.
    static SLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The screen a full-screen app covers: no strips there.
    static FULL: std::cell::Cell<Option<RECT>> = const { std::cell::Cell::new(None) };
    /// Whether a window lay where the dock is, and where the bar is, when it was last looked (`look`). Only for a bar that
    /// hides for windows; false for the other.
    static UNDER: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    /// Hears moves of the windows of one thread, the one in front's: every program's would wake Hull for each move of the mouse.
    static MOVES: std::cell::Cell<Option<(HWINEVENTHOOK, u32)>> = const { std::cell::Cell::new(None) };
    /// A look is on its way (`TIMER_WINDOWS`).
    static SOON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether two rectangles share a point. Pure.
fn meet(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Whether one of `windows` lies in `strip`: one that shows on this desktop and is not minimized.
fn window_in(strip: &RECT, windows: &[HWND]) -> bool {
    use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    windows.iter().any(|h| unsafe {
        if !IsWindowVisible(*h).as_bool() || IsIconic(*h).as_bool() {
            return false;
        }
        // Its outline first, which has an unseen border around it to be resized by: most windows are nowhere near.
        let mut r = RECT::default();
        if GetWindowRect(*h, &mut r).is_err() || !meet(&r, strip) || crate::sys::tasks::is_cloaked(*h) {
            return false;
        }
        // Then what is seen of it.
        let mut seen = RECT::default();
        if DwmGetWindowAttribute(*h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut seen as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            seen = r;
        }
        meet(&seen, strip)
    })
}

/// Whether the dock and the bar hide for windows only.
fn for_windows(c: &super::config::Config) -> (bool, bool) {
    (c.dock_auto_hide && c.dock_hide_for_windows, c.bar_auto_hide && c.bar_hide_for_windows)
}

/// Whether a window lies where the dock is, and where the bar is: asked only of one that hides for windows. With a dock or
/// bar on every screen they come and go together, so the one on the pointer's screen is the one that counts.
fn under(a: &App, c: &super::config::Config) -> (bool, bool) {
    let (dock, bar) = for_windows(c);
    if !dock && !bar {
        return (false, false);
    }
    let windows: Vec<HWND> = a.taskbar.tasks.iter().map(|t| t.hwnd).collect();
    let here = gdi::pointer_monitor();
    let main = gdi::screen();
    (
        dock && window_in(&super::taskbar::rest_on(a, if c.dock_all_monitors { &here } else { &main }), &windows),
        bar && window_in(&super::topbar::rest_on(a, if c.bar_all_monitors { &here } else { &main }), &windows),
    )
}

unsafe extern "system" fn on_moved(_: HWINEVENTHOOK, _: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    // Not the caret or the pointer, which say the same.
    if id_object == OBJID_WINDOW.0 && id_child == 0 && !hwnd.is_invalid() {
        look_soon();
    }
}

fn look_soon() {
    if SOON.with(|s| s.replace(true)) {
        return;
    }
    let set = with_app(|a| unsafe { SetTimer(Some(a.taskbar.hwnd), TIMER_WINDOWS, WINDOWS_MS, None) } != 0);
    // Hull was in the middle of something: the next move tries again.
    if set != Some(true) {
        SOON.with(|s| s.set(false));
    }
}

/// Another window is in front: its moves are followed from now on, while a bar hides for windows.
pub fn front_changed() {
    let (dock, bar) = for_windows(&super::config::get());
    follow_front(dock || bar);
    if dock || bar {
        look_soon();
    }
}

fn follow_front(on: bool) {
    let mut pid = 0;
    let thread = if on { unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) } } else { 0 };
    if MOVES.with(|m| m.get().map_or(0, |(_, t)| t)) == thread {
        return;
    }
    unsafe {
        if let Some((h, _)) = MOVES.with(|m| m.take()) {
            let _ = UnhookWinEvent(h);
        }
        if thread != 0 {
            let h = SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_moved), pid, thread, WINEVENT_OUTOFCONTEXT);
            if !h.is_invalid() {
                MOVES.with(|m| m.set(Some((h, thread))));
            }
        }
    }
}

/// `TIMER_WINDOWS`: once for each time it is set.
pub fn on_timer() {
    SOON.with(|s| s.set(false));
    with_app(|a| unsafe {
        let _ = KillTimer(Some(a.taskbar.hwnd), TIMER_WINDOWS);
    });
    look();
}

/// Looks whether a window lies where a bar is that hides for windows; when that changed, the bar goes or comes.
pub fn look() {
    let c = super::config::get();
    if for_windows(&c) == (false, false) {
        return;
    }
    let changed = with_app(|a| {
        let now = under(a, &c);
        UNDER.with(|u| u.replace(now)) != now
    });
    if changed == Some(true) {
        wake();
        poll();
    }
}

/// A full-screen app came to the front of a screen (or went).
pub fn set_fullscreen(on: Option<RECT>) {
    FULL.with(|f| f.set(on));
}

/// The screens with a dock (`bottom`) or a top bar: the main one, and the others when the settings ask.
fn screens_with(bottom: bool) -> Vec<RECT> {
    let c = super::config::get();
    if (bottom && c.dock_all_monitors) || (!bottom && c.bar_all_monitors) { gdi::monitors() } else { vec![gdi::screen()] }
}

/// Whether the bar a strip belongs to is out. The strip lies above it, and the edge of the screen is the bar's then: what is on
/// it can be clicked there.
fn bar_is_out(strip: HWND) -> bool {
    let dock = unsafe { GetWindowLongPtrW(strip, GWLP_USERDATA) } == DOCK;
    with_app(|a| {
        let t = if dock { &a.dock_reveal.t } else { &a.bar_reveal.t };
        t.target() > 0.5 && t.done()
    }) == Some(true)
}

unsafe extern "system" fn edge_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST if bar_is_out(hwnd) => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEMOVE => {
            // Looked at now, not at the next turn of the polling: the bar starts to move as the pointer arrives.
            wake();
            poll();
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Something is being dragged along an edge strip: at the dock's edge, the dock comes out. Not the top bar, which has nowhere
/// to drop it and would be in the way of what is there.
pub fn dragged_to(x: i32, y: i32) {
    let c = super::config::get();
    let s = if c.dock_all_monitors { gdi::monitor_at(x, y) } else { gdi::screen() };
    let b = if c.bar_all_monitors { gdi::monitor_at(x, y) } else { gdi::screen() };
    if c.dock_auto_hide && at_edge(&s, c.dock_edge, &POINT { x, y }, 2) || c.bar_auto_hide && super::shelf::on_bar() && at_edge(&b, c.bar_edge, &POINT { x, y }, 2) {
        wake();
        poll();
    }
}

fn edge_window() -> HWND {
    let class = gdi::register_class("HullEdge", Some(edge_proc));
    let h = super::draw::layered_popup(class, WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW);
    // Nearly clear: unseen, but the pointer still finds it.
    unsafe {
        let _ = SetLayeredWindowAttributes(h, windows::Win32::Foundation::COLORREF(0), 1, LWA_ALPHA);
    }
    super::drop::register_strip(h);
    h
}

/// Puts a strip along each auto-hidden bar's edge, on every screen it is on (none where a full-screen app is, none for a
/// bar with nothing on it).
fn place_edges() {
    let c = super::config::get();
    let (dock_empty, bar_empty) = super::config::empty();
    let (dock, bar) = (c.dock_auto_hide && !dock_empty, c.bar_auto_hide && !bar_empty);
    let full = FULL.with(|f| f.get());
    let not_full = |m: &RECT| !full.is_some_and(|f| f.left == m.left && f.top == m.top && f.right == m.right && f.bottom == m.bottom);
    let mut want: Vec<(RECT, isize)> = Vec::new();
    if dock {
        want.extend(screens_with(true).into_iter().filter(not_full).map(|m| (crate::sys::appbar::strip(m, c.dock_edge, 2), DOCK)));
    }
    if bar {
        want.extend(screens_with(false).into_iter().filter(not_full).map(|m| (crate::sys::appbar::strip(m, c.bar_edge, 2), BAR)));
    }
    EDGES.with(|e| {
        let mut e = e.borrow_mut();
        while e.len() < want.len() {
            e.push(edge_window());
        }
        for (i, h) in e.iter().enumerate() {
            unsafe {
                match want.get(i) {
                    Some((r, whose)) => {
                        SetWindowLongPtrW(*h, GWLP_USERDATA, *whose);
                        let _ = SetWindowPos(*h, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    }
                    None => {
                        let _ = ShowWindow(*h, SW_HIDE);
                    }
                }
            }
        }
    });
}

/// Three points of a strip on the outermost row of the screen `s`: its ends and its middle. Pure.
fn points_of(strip: &RECT, s: &RECT) -> [POINT; 3] {
    // The far edges are a pixel past the last row.
    let x = if strip.right == s.right { s.right - 1 } else { strip.left };
    let y = if strip.bottom == s.bottom { s.bottom - 1 } else { strip.top };
    if strip.right - strip.left > strip.bottom - strip.top {
        [strip.left, (strip.left + strip.right) / 2, strip.right - 1].map(|x| POINT { x, y })
    } else {
        [strip.top, (strip.top + strip.bottom) / 2, strip.bottom - 1].map(|y| POINT { x, y })
    }
}

/// Once a second: a strip that another program's window lies over goes above it again, and a pointer that is at the edge
/// already is seen, which the strip was not told of.
pub fn tick() {
    let strips: Vec<HWND> = EDGES.with(|e| e.borrow().iter().copied().filter(|h| gdi::visible(*h)).collect());
    if strips.is_empty() {
        return;
    }
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let mut touched = false;
    for h in strips {
        let r = gdi::window_rect(h);
        touched |= pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
        let covered = points_of(&r, &gdi::monitor_of(h)).into_iter().any(|p| {
            let over = unsafe { WindowFromPoint(p) };
            !over.is_invalid() && over != h && crate::util::window_pid(over) != std::process::id()
        });
        // Not while its bar is out: it lets what is below it have the edge then.
        if covered && !bar_is_out(h) {
            unsafe {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
    if touched && !POLLING.with(|p| p.get()) {
        wake();
        poll();
    }
}

/// Whether the pointer is looked at now, for the self-test.
pub fn polling() -> bool {
    POLLING.with(|p| p.get())
}

/// How often the pointer is looked at while a hidden bar is out, in ms: every frame for one that goes at once.
fn pace() -> u32 {
    let c = super::config::get();
    if (c.dock_auto_hide && c.dock_instant) || (c.bar_auto_hide && c.bar_instant) { 15 } else { 40 }
}

/// Looks in a row that find the pointer where it was before it is looked at less often, and how often then (ms).
const RESTS: u32 = 25;
const SLOWLY: u32 = 400;

/// The pointer moved over the dock or the bar: it may be about to leave, so it is looked at as often as before.
pub fn stirred() {
    if SLOW.with(|s| s.replace(false)) {
        STILL.with(|s| s.set((s.get().0, 0)));
        with_app(|a| unsafe {
            let _ = SetTimer(Some(a.taskbar.hwnd), TIMER_AUTOHIDE, pace(), None);
        });
    }
}

/// Starts the polling (the pointer reached an edge, or a key opened something a hidden bar belongs to).
pub fn wake() {
    if POLLING.with(|p| p.replace(true)) {
        return;
    }
    let on = with_app(|a| {
        let on = a.dock_reveal.enabled || a.bar_reveal.enabled;
        on && unsafe { SetTimer(Some(a.taskbar.hwnd), TIMER_AUTOHIDE, pace(), None) } != 0
    });
    SLOW.with(|s| s.set(false));
    STILL.with(|s| s.set(((0, 0), 0)));
    // Not started (nothing hides, or Hull was in the middle of something): the next touch of the edge tries again.
    if on != Some(true) {
        POLLING.with(|p| p.set(false));
    }
}

fn sleep_(a: &App) {
    POLLING.with(|p| p.set(false));
    unsafe {
        let _ = KillTimer(Some(a.taskbar.hwnd), TIMER_AUTOHIDE);
    }
}

/// Turns hiding on or off for each bar (auto-hide, or nothing on it), and starts or stops the polling.
pub fn configure(a: &mut App) {
    let c = super::config::get();
    let (dock_empty, bar_empty) = super::config::empty();
    let (dock, bar) = (c.dock_auto_hide || dock_empty, c.bar_auto_hide || bar_empty);
    // One that hides for windows only stays where it is while there is none.
    let lies = under(a, &c);
    UNDER.with(|u| u.set(lies));
    let smart = for_windows(&c);
    let stays = (smart.0 && !lies.0 && !dock_empty, smart.1 && !lies.1 && !bar_empty);
    for (r, on, stays) in [(&mut a.dock_reveal, dock, stays.0), (&mut a.bar_reveal, bar, stays.1)] {
        if r.enabled != on {
            r.enabled = on;
            r.out_since = None;
            if on && !stays {
                r.t.to(0.0, 160, Curve::Out);
            } else {
                r.t.set(1.0);
            }
        }
    }
    place_edges();
    POLLING.with(|p| p.set(false));
    SLOW.with(|s| s.set(false));
    unsafe {
        if dock || bar {
            POLLING.with(|p| p.set(true));
            let _ = SetTimer(Some(a.taskbar.hwnd), TIMER_AUTOHIDE, pace(), None);
        } else {
            let _ = KillTimer(Some(a.taskbar.hwnd), TIMER_AUTOHIDE);
        }
    }
    follow_front(smart.0 || smart.1);
}

/// The screen changed size: the strips follow.
pub fn screen_changed() {
    place_edges();
}

/// Whether `pt` is at an edge of `s` (within `d` pixels of it). Pure.
fn at_edge(s: &RECT, edge: Edge, pt: &POINT, d: i32) -> bool {
    let r = crate::sys::appbar::strip(*s, edge, d);
    // The pointer stops a pixel short of the far edges: count those, and the pixel past them.
    pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom
}

/// A menu another program opened (a tray icon's) is showing.
fn foreign_menu() -> bool {
    unsafe { FindWindowW(windows::core::w!("#32768"), None).is_ok_and(|h| IsWindowVisible(h).as_bool()) }
}

pub fn poll() {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let cfg = super::config::get();
    let (dock_empty, bar_empty) = super::config::empty();
    let dragging = super::itemdrag::moving().is_some();
    // The screen the pointer is on, when it has a dock or bar of its own; else the main screen.
    let here = gdi::monitor_at(pt.x, pt.y);
    let ds = if cfg.dock_all_monitors { here } else { gdi::screen() };
    let bs = if cfg.bar_all_monitors { here } else { gdi::screen() };
    let menu = super::trayhold::showing() || foreign_menu();
    // A bar that hides for windows only is out while none lies where it is.
    let (smart, lies) = (for_windows(&cfg), UNDER.with(|u| u.get()));
    let (dock_clear, bar_clear) = (smart.0 && !lies.0 && !dock_empty, smart.1 && !lies.1 && !bar_empty);
    with_app(|a| {
        let dragging = dragging || a.topbar.dragging();
        // The bar an open panel belongs to stays as long as the panel.
        let panel = a.quick.pres.open || a.notif.pres.open || a.calendar.open || a.topbar.flyout_open() || a.menu.open || a.power.open || a.shelf.open || a.launcher.open || a.more_apps.pres.open;
        let host = super::screens::host().filter(|_| panel);
        let mut held = false;
        if a.dock_reveal.enabled {
            let t = gdi::px_on(&ds, super::taskbar::thickness() as i32);
            let shown = a.dock_reveal.t.target() > 0.5;
            let over = at_edge(&ds, cfg.dock_edge, &pt, 2) || (shown && at_edge(&ds, cfg.dock_edge, &pt, t));
            let keep = a.launcher.open || a.peek.showing() || host == Some(Host::Dock) || (shown && menu);
            held |= dragging || (!dock_empty && keep);
            if a.dock_reveal.want(dragging || (!dock_empty && (over || keep || dock_clear)), cfg.dock_hide_delay, cfg.dock_instant) {
                gdi::invalidate(a.taskbar.hwnd);
            }
        }
        if a.bar_reveal.enabled {
            let t = gdi::px_on(&bs, super::topbar::thickness() as i32);
            let shown = a.bar_reveal.t.target() > 0.5;
            let over = at_edge(&bs, cfg.bar_edge, &pt, 2) || (shown && at_edge(&bs, cfg.bar_edge, &pt, t));
            let keep = host == Some(Host::Bar) || (shown && menu);
            held |= dragging || (!bar_empty && keep);
            if a.bar_reveal.want(dragging || (!bar_empty && (over || keep || bar_clear)), cfg.bar_hide_delay, cfg.bar_instant) {
                gdi::invalidate(a.topbar.hwnd);
                gdi::invalidate(a.island.hwnd);
            }
        }
        // Both hidden and still, the pointer away and nothing open that needs them: sleep until an edge is touched. One
        // that is out because no window lies there is as still: `look` wakes this when one does.
        let still = |r: &Reveal, clear: bool| !r.enabled || (r.t.done() && (r.t.target() < 0.5 || clear));
        if still(&a.dock_reveal, dock_clear) && still(&a.bar_reveal, bar_clear) && !held {
            sleep_(a);
            return;
        }
        // Out, and going nowhere as long as the pointer rests there.
        let settled = |r: &Reveal| !r.enabled || r.t.done() && (r.t.target() < 0.5 || r.out_since.is_none());
        let rests = STILL.with(|s| {
            let (was, n) = s.get();
            let n = if was == (pt.x, pt.y) { n.saturating_add(1) } else { 0 };
            s.set(((pt.x, pt.y), n));
            n >= RESTS
        });
        let slow = rests && settled(&a.dock_reveal) && settled(&a.bar_reveal);
        if SLOW.with(|s| s.replace(slow)) != slow {
            unsafe {
                let _ = SetTimer(Some(a.taskbar.hwnd), TIMER_AUTOHIDE, if slow { SLOWLY } else { pace() }, None);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_once_or_after_a_while() {
        let mut r = Reveal { enabled: true, ..Reveal::new() };
        assert!(!r.want(false, 60_000, false), "it stays for a while");
        assert!(r.want(false, 60_000, true) && r.value() == 0.0 && !r.moving(), "gone, with nothing in between");
        assert!(r.want(true, 60_000, true) && r.value() == 1.0 && !r.moving());
    }

    #[test]
    fn a_hidden_bar_is_put_where_it_hides() {
        let rest = RECT { left: 0, top: 0, right: 100, bottom: 40 };
        let mut r = Reveal { enabled: true, ..Reveal::new() };
        assert_eq!(r.spot(rest, Edge::Top, 44), (0, 0));
        r.want(false, 0, true);
        assert_eq!(r.spot(rest, Edge::Top, 44), (0, -44), "a new screen size does not bring it back");
        r.enabled = false;
        assert_eq!(r.spot(rest, Edge::Top, 44), (0, 0));
    }

    #[test]
    fn a_window_lies_where_a_bar_is_or_does_not() {
        let dock = RECT { left: 0, top: 540, right: 1000, bottom: 600 };
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        assert!(meet(&r(0, 0, 1000, 600), &dock), "a maximized window, with no strip kept for the dock");
        assert!(meet(&r(100, 300, 500, 541), &dock), "one row of it is enough");
        assert!(!meet(&r(100, 300, 500, 540), &dock), "ending where the dock begins, it is not in its way");
        assert!(!meet(&r(100, 100, 500, 400), &dock));
        assert!(!meet(&r(1000, 500, 1400, 700), &dock), "on the screen beside this one");
    }

    #[test]
    fn a_strip_is_looked_at_from_corner_to_corner() {
        let s = RECT { left: 0, top: 0, right: 100, bottom: 50 };
        let at = |e| points_of(&crate::sys::appbar::strip(s, e, 2), &s).map(|p| (p.x, p.y));
        assert_eq!(at(Edge::Bottom), [(0, 49), (50, 49), (99, 49)]);
        assert_eq!(at(Edge::Top), [(0, 0), (50, 0), (99, 0)]);
        assert_eq!(at(Edge::Left), [(0, 0), (0, 25), (0, 49)]);
        assert_eq!(at(Edge::Right), [(99, 0), (99, 25), (99, 49)]);
    }

    #[test]
    fn edges() {
        let s = RECT { left: 0, top: 0, right: 100, bottom: 50 };
        let p = |x, y| POINT { x, y };
        assert!(at_edge(&s, Edge::Top, &p(50, 0), 1));
        assert!(!at_edge(&s, Edge::Top, &p(50, 10), 1));
        assert!(at_edge(&s, Edge::Bottom, &p(50, 49), 1), "the last row the pointer reaches");
        assert!(at_edge(&s, Edge::Right, &p(99, 20), 1));
        assert!(at_edge(&s, Edge::Left, &p(30, 20), 34));
        assert!(!at_edge(&s, Edge::Left, &p(50, 20), 34));
    }
}
