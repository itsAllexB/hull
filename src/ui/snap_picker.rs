//! Snap layouts (Win+Z): six layouts as small diagrams; clicking a zone places the window that was in front there.
//! Keys: 1..6 pick a layout's first zone, Esc closes.
//!
//! The same layouts come up while a window is dragged near the top of the screen (Windows' snap bar, which Hull turns
//! off): the zone under the pointer lights up, and letting go there places the window. The drag itself stays Windows':
//! the picker is shown without taking the keyboard, and follows the pointer as the window moves with it.

use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::draw::{self, R, Surface, theme};
use super::{App, gdi, with_app};
use crate::sys::snap::{self, LAYOUTS};
use crate::util;

const W: f32 = 420.0;
const H: f32 = 196.0;
const M: f32 = 28.0;

pub struct SnapPicker {
    pub hwnd: HWND,
    pub open: bool,
    target: HWND,
    zones: Vec<(R, usize, usize)>,
    hover: Option<(usize, usize)>,
    surf: Surface,
    origin: (i32, i32),
    /// A window being dragged: (window, its size when the drag began). Its picker opens near the top.
    drag: Option<(HWND, (i32, i32))>,
    /// Hears that window move, which it does with the pointer.
    moves: HWINEVENTHOOK,
    /// When the pointer was last looked at, and whether the timer is to look again soon.
    looked: Instant,
    soon: bool,
}

const TIMER_DRAG: usize = 1;
/// The pointer is looked at as the window moves, at most this often (ms); so long after a move that came too soon for that;
/// and this often besides, as a move can be missed.
const AT_MOST: u64 = 12;
const SOON: u32 = 30;
const BESIDES: u32 = 200;

impl SnapPicker {
    pub fn create() -> SnapPicker {
        let class = gdi::register_class("HullSnap", Some(proc_));
        let hwnd = draw::layered_popup(class, WS_EX_TOPMOST);
        SnapPicker { hwnd, open: false, target: HWND::default(), zones: Vec::new(), hover: None, surf: Surface::new(hwnd), origin: (0, 0), drag: None, moves: HWINEVENTHOOK::default(), looked: Instant::now(), soon: false }
    }
}

/// Only real windows: not the desktop, and of Hull's own only Settings.
fn takes(target: HWND) -> bool {
    !target.is_invalid() && (util::window_pid(target) != std::process::id() || util::class_name(target) == "HullSettings") && crate::sys::tasks::is_task(target)
}

pub fn open(target: HWND) {
    if !takes(target) {
        return;
    }
    let Some(hwnd) = with_app(|a| {
        a.snap.target = target;
        a.snap.hwnd
    }) else {
        return;
    };
    super::close_popups_except(hwnd);
    let mut wr = RECT::default();
    unsafe {
        let _ = GetWindowRect(target, &mut wr);
    }
    with_app(|a| {
        let sp = &mut a.snap;
        let (w, h) = (sp.surf.px(W + M * 2.0), sp.surf.px(H + M * 2.0));
        let s = gdi::screen();
        let x = ((wr.left + wr.right) / 2 - w / 2).clamp(0, s.right - w);
        let y = (wr.top + sp.surf.px(8.0) - sp.surf.px(M)).clamp(super::screens::free_top(s, sp.surf.scale) + sp.surf.px(8.0) - sp.surf.px(M), s.bottom - h);
        sp.origin = (x, y);
        sp.open = true;
        sp.hover = None;
        render(a);
    });
    draw::show(hwnd, true, true);
    crate::sys::tasks::activate(hwnd);
}

fn size_of(h: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    (r.right - r.left, r.bottom - r.top)
}

/// A window began to move or be resized (EVENT_SYSTEM_MOVESIZESTART).
pub fn drag_start(target: HWND) {
    if !takes(target) {
        return;
    }
    let size = size_of(target);
    // With "Show window contents while dragging" off only an outline moves until the window is let go of.
    let mut whole = windows::core::BOOL(1);
    with_app(|a| {
        let sp = &mut a.snap;
        sp.forget_drag();
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETDRAGFULLWINDOWS, 0, Some(&mut whole as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            if whole.as_bool() {
                let mut pid = 0;
                let thread = GetWindowThreadProcessId(target, Some(&mut pid));
                sp.moves = SetWinEventHook(EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, None, Some(on_move), pid, thread, WINEVENT_OUTOFCONTEXT);
            }
            sp.drag = Some((target, size));
            sp.soon = sp.moves.is_invalid();
            let _ = SetTimer(Some(sp.hwnd), TIMER_DRAG, if sp.soon { SOON } else { BESIDES }, None);
        }
    });
}

unsafe extern "system" fn on_move(_: HWINEVENTHOOK, _: u32, hwnd: HWND, id_object: i32, _: i32, _: u32, _: u32) {
    if id_object != OBJID_WINDOW.0 {
        return;
    }
    let now = with_app(|a| {
        let sp = &mut a.snap;
        if sp.drag.is_none_or(|d| d.0 != hwnd) {
            return false;
        }
        let due = sp.looked.elapsed().as_millis() as u64 >= AT_MOST;
        if !due && !sp.soon {
            sp.soon = true;
            unsafe {
                let _ = SetTimer(Some(sp.hwnd), TIMER_DRAG, SOON, None);
            }
        }
        due
    });
    if now == Some(true) {
        drag_tick();
    }
}

impl SnapPicker {
    /// No window is being dragged any more.
    fn forget_drag(&mut self) -> Option<(HWND, (i32, i32))> {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_DRAG);
            if !self.moves.is_invalid() {
                let _ = UnhookWinEvent(std::mem::take(&mut self.moves));
            }
        }
        self.drag.take()
    }
}

/// The move or resize ended. True when the window was dropped on a zone (and placed there).
pub fn drag_end(target: HWND) -> bool {
    let Some((drag, open, origin)) = with_app(|a| (a.snap.forget_drag(), a.snap.open, a.snap.origin)) else { return false };
    // Where it is let go of, not where the pointer was when it was last looked at.
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    let hover = zone_at(pt.x - origin.0, pt.y - origin.1);
    let Some((dragged, _)) = drag else { return false };
    if !open {
        return false;
    }
    close();
    if dragged != target {
        return false;
    }
    let Some((l, z)) = hover else { return false };
    if let Some(zone) = LAYOUTS.get(l).and_then(|x| x.zones.get(z)) {
        snap::snap(target, *zone);
        return true;
    }
    false
}

/// Pointer over the work area's top, while dragging: open the picker there, light the zone under the pointer.
fn drag_tick() {
    let Some(Some((target, size))) = with_app(|a| a.snap.drag) else { return };
    let mut pt = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    with_app(|a| a.snap.looked = Instant::now());
    // A resize is not a drag: the size changed.
    if size_of(target) != size {
        with_app(|a| _ = a.snap.forget_drag());
        close();
        return;
    }
    let mon = monitor_at(pt.x, pt.y);
    let Some(hwnd) = with_app(|a| a.snap.hwnd) else { return };
    let near_top = pt.y <= mon.top + gdi::px(hwnd, 48);
    let open = with_app(|a| a.snap.open).unwrap_or(false);
    if !open {
        if near_top {
            with_app(|a| {
                let sp = &mut a.snap;
                let (w, _) = (sp.surf.px(W + M * 2.0), sp.surf.px(H + M * 2.0));
                sp.target = target;
                sp.origin = ((mon.left + mon.right) / 2 - w / 2, super::screens::free_top(mon, sp.surf.scale) + gdi::px(hwnd, 10) - sp.surf.px(M));
                sp.open = true;
                sp.hover = None;
                render(a);
            });
            draw::show(hwnd, true, false);
        }
        return;
    }
    // Open: follow the pointer; far below it, the picker goes away (the drag goes on).
    let (ox, oy, bottom) = with_app(|a| (a.snap.origin.0, a.snap.origin.1, a.snap.origin.1 + a.snap.surf.px(H + M * 2.0))).unwrap_or_default();
    if pt.y > bottom + gdi::px(hwnd, 60) {
        close();
        return;
    }
    let h = zone_at(pt.x - ox, pt.y - oy);
    let changed = with_app(|a| {
        let c = h != a.snap.hover;
        a.snap.hover = h;
        c
    });
    if changed == Some(true) {
        with_app(render);
    }
}

fn monitor_at(x: i32, y: i32) -> RECT {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    unsafe {
        let m = MonitorFromPoint(windows::Win32::Foundation::POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() { mi.rcMonitor } else { gdi::screen() }
    }
}

pub fn close() {
    with_app(|a| {
        if a.snap.open {
            a.snap.open = false;
            gdi::hide(a.snap.hwnd);
            a.snap.surf.rest();
        }
    });
}

fn render(a: &mut App) {
    let sp = &mut a.snap;
    let hover = sp.hover;
    let mut zones = Vec::new();
    sp.surf.draw(W + M * 2.0, H + M * 2.0, |c| {
        c.panel(M, M, W, H, draw::round::PANEL);
        let pad = 14.0;
        let cols = 3;
        let cw = (W - pad * (cols as f32 + 1.0)) / cols as f32;
        let ch = (H - pad * 3.0) / 2.0;
        for (li, l) in LAYOUTS.iter().enumerate() {
            let cell = R::new(M + pad + (li % cols) as f32 * (cw + pad), M + pad + (li / cols) as f32 * (ch + pad), cw, ch);
            c.rrect(cell.x, cell.y, cell.w, cell.h, draw::round::ROW, theme::fill());
            let cr = gdi::rect(0, 0, 10_000, 10_000);
            for (zi, z) in l.zones.iter().enumerate() {
                let zr = snap::zone_rect(cr, *z);
                let g = 3.0;
                let r = R::new(
                    cell.x + g + (cell.w - g * 2.0) * zr.left as f32 / 10_000.0 + g / 2.0,
                    cell.y + g + (cell.h - g * 2.0) * zr.top as f32 / 10_000.0 + g / 2.0,
                    (cell.w - g * 2.0) * (zr.right - zr.left) as f32 / 10_000.0 - g,
                    (cell.h - g * 2.0) * (zr.bottom - zr.top) as f32 / 10_000.0 - g,
                );
                let on = hover == Some((li, zi));
                c.rrect(r.x, r.y, r.w, r.h, 6.0, if on { theme::accent() } else { theme::fill_hover() });
                zones.push((r, li, zi));
            }
        }
    });
    sp.zones = zones;
    sp.surf.present(sp.origin.0, sp.origin.1, 1.0);
}

fn pick(layout: usize, zone: usize) {
    let Some(target) = with_app(|a| a.snap.target) else { return };
    close();
    if let Some(z) = LAYOUTS.get(layout).and_then(|l| l.zones.get(zone)) {
        snap::snap(target, *z);
        crate::sys::tasks::activate(target);
    }
}

/// The middle of a layout's zone on the screen, while the picker is open (`selftest settings`).
pub fn zone_middle(layout: usize, zone: usize) -> Option<(i32, i32)> {
    with_app(|a| {
        let sp = &a.snap;
        sp.zones.iter().find(|(_, l, z)| sp.open && (*l, *z) == (layout, zone)).map(|(r, _, _)| (sp.origin.0 + sp.surf.px(r.cx()), sp.origin.1 + sp.surf.px(r.cy())))
    })
    .flatten()
}

fn zone_at(x: i32, y: i32) -> Option<(usize, usize)> {
    with_app(|a| {
        let (dx, dy) = a.snap.surf.dip(x, y);
        a.snap.zones.iter().find(|(r, _, _)| r.contains(dx, dy)).map(|(_, l, z)| (*l, *z))
    })
    .flatten()
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_DRAG => {
            // Moves tell again from here on.
            with_app(|a| {
                if a.snap.soon && !a.snap.moves.is_invalid() {
                    a.snap.soon = false;
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_DRAG, BESIDES, None);
                    }
                }
            });
            drag_tick();
            LRESULT(0)
        }
        WM_MOUSEACTIVATE if with_app(|a| a.snap.drag.is_some()).unwrap_or(false) => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            let h = zone_at(x, y);
            let changed = with_app(|a| {
                let c = h != a.snap.hover;
                a.snap.hover = h;
                c
            });
            if changed == Some(true) {
                gdi::invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = util::lparam_point(lparam);
            if let Some((l, z)) = zone_at(x, y) {
                pick(l, z);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            match wparam.0 {
                0x1B => close(),
                k @ 0x31..=0x36 => pick(k - 0x31, 0),
                _ => {}
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if util::loword(wparam.0) as u32 == WA_INACTIVE {
                close();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            super::request_quit();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
