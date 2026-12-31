//! Window helpers (what is in the windows is drawn by `draw`).

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

pub fn dpi(hwnd: HWND) -> i32 {
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 { 96 } else { d as i32 }
}

/// `v` device-independent pixels at this window's DPI.
pub fn px(hwnd: HWND, v: i32) -> i32 {
    v * dpi(hwnd) / 96
}

/// A window's rectangle on screen (pixels).
pub fn window_rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetWindowRect(h, &mut r);
    }
    r
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

/// Double-buffered paint: `draw` paints into an off-screen bitmap of the client area, which is then copied in one step.
pub fn register_class(name: &str, proc_: WNDPROC) -> PCWSTR {
    let n = Box::leak(crate::util::wide(name).into_boxed_slice());
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: proc_,
            hInstance: hinst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(n.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
    PCWSTR(n.as_ptr())
}

/// A borderless pop-up of ours: no taskbar button, not in Alt+Tab.
pub fn popup(class: PCWSTR, ex: WINDOW_EX_STYLE) -> HWND {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        CreateWindowExW(
            WS_EX_TOOLWINDOW | ex,
            class,
            PCWSTR::null(),
            WS_POPUP | WS_CLIPCHILDREN,
            0, 0, 10, 10,
            None, None, Some(hinst.into()), None,
        )
        .unwrap_or_default()
    }
}

thread_local! {
    static PENDING: std::cell::RefCell<std::collections::HashSet<isize>> = std::cell::RefCell::new(std::collections::HashSet::new());
}

/// Asks a window to draw again. Layered windows (painted with `draw::Surface`) get no `WM_PAINT`: they get one
/// `WM_HULL_REDRAW`, however many times this is called before it arrives.
pub fn invalidate(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    let layered = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_LAYERED.0 != 0;
    if !layered {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }
    let first = PENDING.with(|p| p.borrow_mut().insert(hwnd.0 as isize));
    if first {
        unsafe {
            let _ = PostMessageW(Some(hwnd), super::WM_HULL_REDRAW, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
        }
    }
}

/// Call on `WM_HULL_REDRAW`, before drawing.
pub fn redraw_taken(hwnd: HWND) {
    PENDING.with(|p| p.borrow_mut().remove(&(hwnd.0 as isize)));
    // Until the drawing that follows is done (`with_app` lets it go again).
    super::anim::freeze();
}

pub fn screen() -> RECT {
    if let Some(r) = super::film::screen() {
        return r;
    }
    unsafe { rect(0, 0, GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// Every screen's rectangle in pixels, the main one first.
pub fn monitors() -> Vec<RECT> {
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    unsafe extern "system" fn cb(_: HMONITOR, _: HDC, r: *mut RECT, data: LPARAM) -> windows::core::BOOL {
        let v = unsafe { &mut *(data.0 as *mut Vec<RECT>) };
        v.push(unsafe { *r });
        windows::core::BOOL(1)
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    let main = screen();
    if super::film::on() {
        return vec![main];
    }
    v.sort_by_key(|r| !(r.left == main.left && r.top == main.top));
    if v.is_empty() {
        v.push(main);
    }
    v
}

/// The screen a window is mostly on, in pixels.
pub fn monitor_of(hwnd: HWND) -> RECT {
    if super::film::on() {
        return screen();
    }
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    unsafe {
        let m = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() { mi.rcMonitor } else { screen() }
    }
}

/// The screen a point is on, in pixels.
pub fn monitor_at(x: i32, y: i32) -> RECT {
    if super::film::on() {
        return screen();
    }
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(m, &mut mi).as_bool() { mi.rcMonitor } else { screen() }
    }
}

/// The work area and the whole of the screen a point is on, in pixels.
pub fn areas_at(x: i32, y: i32) -> (RECT, RECT) {
    use windows::Win32::Foundation::POINT;
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST), &mut mi);
    }
    (mi.rcWork, mi.rcMonitor)
}

/// Where the pointer is. A window that opens under it is told of a move that was none: a list chooses what is under the
/// pointer only when this has changed.
pub fn pointer() -> (i32, i32) {
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// The screen under the pointer, in pixels.
pub fn pointer_monitor() -> RECT {
    let (x, y) = pointer();
    monitor_at(x, y)
}

/// The primary monitor's work area (what maximized windows fill).
pub fn work_area() -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut rc as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    rc
}

pub fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

pub fn visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

/// What of a window at `at` lies on `screen`, measured from the window's corner; `None` when all of it does. Pure.
pub fn part_on(at: &RECT, screen: &RECT) -> Option<RECT> {
    let (l, t, r, b) = (at.left.max(screen.left), at.top.max(screen.top), at.right.min(screen.right), at.bottom.min(screen.bottom));
    if (l, t, r, b) == (at.left, at.top, at.right, at.bottom) {
        return None;
    }
    // Nothing of it: an empty part, at its corner.
    if r <= l || b <= t {
        return Some(rect(0, 0, 0, 0));
    }
    Some(rect(l - at.left, t - at.top, r - at.left, b - at.top))
}

thread_local! {
    /// The part each window is cut to (`keep_on`), by its handle; those shown whole are not here.
    static CUT: std::cell::RefCell<std::collections::HashMap<isize, (i32, i32, i32, i32)>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

fn cut(hwnd: HWND, part: Option<RECT>) {
    let key = part.map(|p| (p.left, p.top, p.right, p.bottom));
    let was = CUT.with(|c| {
        let mut c = c.borrow_mut();
        match key {
            Some(k) => c.insert(hwnd.0 as isize, k),
            None => c.remove(&(hwnd.0 as isize)),
        }
    });
    if was == key {
        return;
    }
    unsafe {
        // Windows owns the region from here on.
        let region = key.map(|(l, t, r, b)| CreateRectRgn(l, t, r, b));
        let _ = SetWindowRgn(hwnd, region, true);
    }
}

/// A window that is at `at` shows only on `screen`. A bar that hides is slid past its screen's edge, and where another
/// screen begins there (one above the other, or side by side) it would show on that one.
pub fn keep_on(hwnd: HWND, at: &RECT, screen: &RECT) {
    cut(hwnd, part_on(at, screen));
}

/// A window that lies right under `over` (its glass) shows as much as `over` does.
pub fn cut_like(hwnd: HWND, over: HWND) {
    let part = CUT.with(|c| c.borrow().get(&(over.0 as isize)).copied());
    cut(hwnd, part.map(|(l, t, r, b)| rect(l, t, r, b)));
}

/// A window is gone: nothing is remembered of it.
pub fn forget(hwnd: HWND) {
    CUT.with(|c| c.borrow_mut().remove(&(hwnd.0 as isize)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_past_its_screens_edge_shows_only_what_is_on_the_screen() {
        let screen = rect(0, 0, 1000, 600);
        assert_eq!(part_on(&rect(0, 0, 1000, 40), &screen), None, "all of it is on the screen");
        // A bar 40 high, 25 of it slid over the top edge: its lower 15 rows are left.
        assert_eq!(part_on(&rect(0, -25, 1000, 15), &screen), Some(rect(0, 25, 1000, 40)));
        // All of it past the edge, where another screen may be: nothing.
        assert_eq!(part_on(&rect(0, -44, 1000, -4), &screen), Some(rect(0, 0, 0, 0)));
        // A dock on the right edge, half out.
        assert_eq!(part_on(&rect(970, 100, 1030, 500), &screen), Some(rect(0, 0, 30, 400)));
        // A screen that does not begin at 0, 0 (the one above the main screen).
        let upper = rect(0, -600, 1000, 0);
        assert_eq!(part_on(&rect(0, -20, 1000, 40), &upper), Some(rect(0, 0, 1000, 20)), "a dock sliding off its lower edge");
    }
}
