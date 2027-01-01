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

/// `v` device-independent pixels at the scaling of screen `s`: for a window that may not be on it yet.
pub fn px_on(s: &RECT, v: i32) -> i32 {
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (0u32, 0u32);
    unsafe {
        let m = MonitorFromRect(s, MONITOR_DEFAULTTONEAREST);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    v * if x == 0 { 96 } else { x as i32 } / 96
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

/// The primary monitor's work area (what maximized windows fill). Asked of the monitor: `SPI_GETWORKAREA` says the same and
/// takes forty times as long.
pub fn work_area() -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(MonitorFromPoint(Default::default(), MONITOR_DEFAULTTOPRIMARY), &mut mi).as_bool() {
            return mi.rcWork;
        }
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut rc as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    rc
}

pub fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

thread_local! {
    /// Hidden windows whose picture Windows still has, and since when.
    static HIDDEN: std::cell::RefCell<Vec<(isize, std::time::Instant)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// How long a panel stays closed before its picture goes: one that is opened again and again opens a little sooner with it.
const KEEP: std::time::Duration = std::time::Duration::from_secs(30);

/// A layered window was hidden: Windows keeps the picture it was handed, in Hull's memory and as large as the window, until
/// `forget_pictures`.
pub fn forget_soon(hwnd: HWND) {
    HIDDEN.with(|h| {
        let mut h = h.borrow_mut();
        let id = hwnd.0 as isize;
        // Some say so with every drawing of nothing.
        if !h.iter().any(|x| x.0 == id) {
            h.push((id, std::time::Instant::now()));
        }
    });
}

/// It is shown, or about to be.
pub fn needed(hwnd: HWND) {
    HIDDEN.with(|h| h.borrow_mut().retain(|x| x.0 != hwnd.0 as isize));
}

/// Takes their pictures from the windows that have been hidden for a while, or from all hidden ones `now`. A picture goes with
/// the layered style, which is put back at once: the next picture finds the window as it was, where it was.
pub fn forget_pictures(now: bool) {
    let due: Vec<isize> = HIDDEN.with(|h| {
        let mut h = h.borrow_mut();
        let due = h.iter().filter(|x| now || x.1.elapsed() >= KEEP).map(|x| x.0).collect();
        h.retain(|x| !now && x.1.elapsed() < KEEP);
        due
    });
    for h in due {
        let hwnd = HWND(h as *mut _);
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if !visible(hwnd) && style & WS_EX_LAYERED.0 as isize != 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED.0 as isize));
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
            }
        }
    }
}

pub fn visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() }
}
