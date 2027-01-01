//! Right clicks on the empty part of Explorer's desktop, for Hull's own menu there (`ui::desk_menu`). Only while its setting
//! is on: a low-level mouse hook (`WH_MOUSE_LL`) on a thread of its own, and another thread that asks Explorer where the icons
//! are. Nothing is put into Explorer, and Windows takes the hook away by itself when Hull ends, however it ends.
//!
//! - The hook does nothing slow: Explorer is never asked there. While the pointer moves it looks some times a second which
//!   window is under it, and once that is the desktop has the other thread read the icons' places. A right click is Hull's only
//!   when those are there, read since the pointer came, and none is under it. Any other passes untouched: on an icon, before the
//!   icons were read, with a key or another button held, or sent by another program.
//! - Explorer tells nobody when icons move (`docs/RESEARCH.md`). So they are read again after each press of a button on the
//!   desktop, and once a second while the pointer moves there. Before the menu opens Explorer is asked about that one point too:
//!   should an icon be there after all, the click is handed on to it.
//! - Press and release are both taken or both passed: Explorer waits for the release of a press it has seen.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PCWSTR, w};

/// How often the hook looks what is under the moving pointer, and how old the icons' places may get while it moves (ms).
const LOOK: u32 = 50;
const OLD: u32 = 1000;
/// How long Explorer has to do what a button asked of it, before the icons are read again (ms).
const AFTER: u32 = 150;
/// Room around an icon that is still its own (pixels).
const ROOM: i32 = 4;

/// Explorer's desktop: the window it is in, the view, and the list of icons in that. 0: not found.
static DESK: [AtomicIsize; 3] = [const { AtomicIsize::new(0) }; 3];
/// Where the icons are, on the screen (none while Windows hides them). Good only while `KNOWN`.
static ICONS: RwLock<Vec<RECT>> = RwLock::new(Vec::new());
static KNOWN: AtomicBool = AtomicBool::new(false);

fn windows() -> Option<[HWND; 3]> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        let view = unsafe { FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }.unwrap_or_default();
        if view.is_invalid() || !["Progman", "WorkerW"].contains(&crate::util::class_name(h).as_str()) {
            return BOOL(1);
        }
        unsafe { *(l.0 as *mut [HWND; 2]) = [h, view] };
        BOOL(0)
    }
    let mut found = [HWND::default(); 2];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize));
        if found[1].is_invalid() {
            return None;
        }
        let list = FindWindowExW(Some(found[1]), None, w!("SysListView32"), PCWSTR::null()).ok()?;
        Some([found[0], found[1], list])
    }
}

/// Explorer's list of icons, as programs that read the screen out ask it. Every question waits for Explorer.
pub struct Icons {
    list: HWND,
    told: IAccessible,
}

impl Icons {
    /// COM has to be ready on this thread.
    pub fn find() -> Option<Icons> {
        let desk = windows()?;
        let mut p = std::ptr::null_mut();
        let told = unsafe {
            AccessibleObjectFromWindow(desk[2], OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut p).ok()?;
            (!p.is_null()).then(|| IAccessible::from_raw(p))?
        };
        for (slot, h) in DESK.iter().zip(desk) {
            slot.store(h.0 as isize, Ordering::Relaxed);
        }
        Some(Icons { list: desk[2], told })
    }

    /// Whether Windows shows the icons ("Show desktop icons" in its menu).
    pub fn shown(&self) -> bool {
        unsafe { IsWindowVisible(self.list).as_bool() }
    }

    /// Where they are, their names included. None when Explorer does not say.
    pub fn places(&self) -> Option<Vec<RECT>> {
        if !self.shown() {
            return unsafe { IsWindow(Some(self.list)).as_bool() }.then(Vec::new);
        }
        let n = unsafe { self.told.accChildCount() }.ok()?;
        let mut out = Vec::new();
        for i in 1..=n {
            let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
            // One of them went meanwhile: they are not what was counted.
            unsafe { self.told.accLocation(&mut x, &mut y, &mut w, &mut h, &VARIANT::from(i)) }.ok()?;
            out.push(RECT { left: x, top: y, right: x + w, bottom: y + h });
        }
        Some(out)
    }

    /// Whether one is at this point. None when Explorer does not say.
    pub fn at(&self, (x, y): (i32, i32)) -> Option<bool> {
        if !self.shown() {
            return Some(false);
        }
        // 0 is the list itself.
        let v = unsafe { self.told.accHitTest(x, y) }.ok()?;
        Some(i32::try_from(&v).map_or(true, |i| i != 0))
    }
}

/// The window Explorer's desktop is in.
pub fn window() -> HWND {
    HWND(DESK[0].load(Ordering::Relaxed) as *mut _)
}

/// Whether Windows shows the icons on its desktop now.
pub fn icons_shown() -> bool {
    unsafe { IsWindowVisible(HWND(DESK[2].load(Ordering::Relaxed) as *mut _)).as_bool() }
}

/// Whether a point is clear of all icons. Pure.
pub fn clear(icons: &[RECT], (x, y): (i32, i32)) -> bool {
    !icons.iter().any(|r| r.right > r.left && x >= r.left - ROOM && x < r.right + ROOM && y >= r.top - ROOM && y < r.bottom + ROOM)
}

/// Whether the desktop itself is at this point, with no window over it.
pub fn is_desktop((x, y): (i32, i32)) -> bool {
    let h = unsafe { WindowFromPoint(POINT { x, y }) }.0 as isize;
    h != 0 && DESK.iter().any(|d| d.load(Ordering::Relaxed) == h)
}

/// A right button that goes down (`ours`: on the empty desktop) or comes up. `held`: where Hull took the press. Whether this one
/// is taken too, and where the menu opens. Pure.
fn right(held: Option<(i32, i32)>, down: bool, ours: bool, at: (i32, i32)) -> (Option<(i32, i32)>, bool, Option<(i32, i32)>) {
    match (down, held) {
        (true, _) => (ours.then_some(at), ours, None),
        (false, Some(p)) => (None, true, Some(p)),
        (false, None) => (None, false, None),
    }
}

// --- The hook ----------------------------------------------------------------------------------------------------------

/// To the thread that asks Explorer: read the icons again (after so many ms); a right click at this point is Hull's.
const WM_READ: u32 = WM_APP + 1;
const WM_CLICK: u32 = WM_APP + 2;

/// The two threads, 0 while there are none.
static HOOK: AtomicU32 = AtomicU32::new(0);
static ASKS: AtomicU32 = AtomicU32::new(0);
static JOIN: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

thread_local! {
    /// Only the hook's thread touches these: where a press was taken, when it last looked under the pointer, whether that was the
    /// desktop, and when it last had the icons read (the hook's own clock, in ms).
    static HELD: Cell<Option<(i32, i32)>> = const { Cell::new(None) };
    static LOOKED: Cell<u32> = const { Cell::new(0) };
    static THERE: Cell<bool> = const { Cell::new(false) };
    static READ: Cell<u32> = const { Cell::new(0) };
}

fn tell(msg: u32, w: usize, l: isize) {
    unsafe {
        let _ = PostThreadMessageW(ASKS.load(Ordering::Relaxed), msg, WPARAM(w), LPARAM(l));
    }
}

fn pack((x, y): (i32, i32)) -> isize {
    (x as u32 as u64 | (y as u32 as u64) << 32) as isize
}

fn unpack(v: isize) -> (i32, i32) {
    (v as u64 as u32 as i32, (v as u64 >> 32) as u32 as i32)
}

/// The pointer moves.
fn moved(at: (i32, i32), now: u32) {
    if now.wrapping_sub(LOOKED.get()) < LOOK {
        return;
    }
    LOOKED.set(now);
    let there = is_desktop(at);
    let came = there && !THERE.get();
    THERE.set(there);
    if came || !there {
        KNOWN.store(false, Ordering::Relaxed);
    }
    // Without a desktop (Explorer started again, or is not there yet) it is looked for as often.
    let lost = !there && !unsafe { IsWindow(Some(HWND(DESK[1].load(Ordering::Relaxed) as *mut _))) }.as_bool();
    if came || (there || lost) && now.wrapping_sub(READ.get()) > OLD {
        READ.set(now);
        tell(WM_READ, 0, 0);
    }
}

/// Whether a right click here is Hull's.
fn is_ours(at: (i32, i32)) -> bool {
    let down = |vk: VIRTUAL_KEY| unsafe { GetAsyncKeyState(vk.0 as i32) } < 0;
    // With Shift it asks for Windows' full menu, and a click while something is dragged is none.
    KNOWN.load(Ordering::Relaxed)
        && is_desktop(at)
        && ![VK_SHIFT, VK_CONTROL, VK_MENU, VK_LBUTTON, VK_MBUTTON].into_iter().any(down)
        && ICONS.try_read().is_ok_and(|i| clear(&i, at))
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let at = (m.pt.x, m.pt.y);
        let sent = m.flags & LLMHF_INJECTED != 0 && !super::keys::is_test_input(m.dwExtraInfo);
        match wparam.0 as u32 {
            WM_MOUSEMOVE => moved(at, m.time),
            msg @ (WM_RBUTTONDOWN | WM_RBUTTONUP) if !sent => {
                let down = msg == WM_RBUTTONDOWN;
                let (held, taken, open) = right(HELD.get(), down, down && is_ours(at), at);
                HELD.set(held);
                if let Some(p) = open {
                    tell(WM_CLICK, 0, pack(p));
                }
                if taken {
                    return LRESULT(1);
                }
                again(at, m.time);
            }
            WM_LBUTTONUP | WM_MOUSEWHEEL | WM_RBUTTONUP => again(at, m.time),
            _ => {}
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Something was done on the desktop that may move icons.
fn again(at: (i32, i32), now: u32) {
    if is_desktop(at) {
        KNOWN.store(false, Ordering::Relaxed);
        THERE.set(true);
        READ.set(now);
        tell(WM_READ, AFTER as usize, 0);
    }
}

/// Whether the hook is there.
pub fn running() -> bool {
    HOOK.load(Ordering::SeqCst) != 0
}

/// Begins to listen. `open` is called (on another thread) with the place of each right click on the empty desktop.
pub fn start(open: fn((i32, i32))) {
    if running() {
        return;
    }
    let mut join = JOIN.lock().unwrap_or_else(|e| e.into_inner());
    let (tx, rx) = std::sync::mpsc::channel();
    let asks = std::thread::Builder::new().name("hull-desk".into()).spawn({
        let tx = tx.clone();
        move || crate::util::with_mta(|| ask(open, tx))
    });
    let Ok(asks) = asks else { return };
    ASKS.store(rx.recv().unwrap_or(0), Ordering::SeqCst);
    join.push(asks);
    let hook = std::thread::Builder::new().name("hull-desk-hook".into()).spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let h = match SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), None, 0) {
            Ok(h) => h,
            Err(e) => {
                crate::log!("desktop menu: no hook ({e})");
                let _ = tx.send(0);
                return;
            }
        };
        let _ = tx.send(GetCurrentThreadId());
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
        let _ = UnhookWindowsHookEx(h);
    });
    if let Ok(hook) = hook {
        HOOK.store(rx.recv().unwrap_or(0), Ordering::SeqCst);
        join.push(hook);
    }
    drop(join);
    if running() {
        crate::log!("desktop menu: hook installed");
    } else {
        stop();
    }
}

/// Takes the hook away: every right click is Explorer's again when this returns.
pub fn stop() {
    let threads = [HOOK.swap(0, Ordering::SeqCst), ASKS.swap(0, Ordering::SeqCst)];
    let join = std::mem::take(&mut *JOIN.lock().unwrap_or_else(|e| e.into_inner()));
    if join.is_empty() {
        return;
    }
    for t in threads.into_iter().filter(|t| *t != 0) {
        unsafe {
            let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
    // The thread that asks Explorer may wait for it, and holds nobody up; the hook's never does.
    for j in join.into_iter().skip(1) {
        let _ = j.join();
    }
    KNOWN.store(false, Ordering::SeqCst);
    crate::log!("desktop menu: hook removed");
}

/// The thread that asks Explorer.
fn ask(open: fn((i32, i32)), ready: std::sync::mpsc::Sender<u32>) {
    let mut m = MSG::default();
    unsafe {
        // Makes the queue, before anybody posts to it.
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
    }
    let mut icons = Icons::find();
    let mut timer = 0;
    while unsafe { GetMessageW(&mut m, None, 0, 0) }.as_bool() {
        match m.message {
            WM_READ if m.wParam.0 > 0 => {
                // A reading from before may just have ended.
                KNOWN.store(false, Ordering::Relaxed);
                timer = unsafe { SetTimer(None, timer, m.wParam.0 as u32, None) };
            }
            WM_READ | WM_TIMER if m.hwnd.is_invalid() => {
                if m.message == WM_TIMER {
                    unsafe {
                        let _ = KillTimer(None, timer);
                    }
                    timer = 0;
                }
                let mut places = icons.as_ref().and_then(Icons::places);
                if places.is_none() {
                    // Explorer was started again, or they changed while they were read.
                    icons = Icons::find();
                    places = icons.as_ref().and_then(Icons::places);
                }
                // Another reading is waited for: what is known until then is not enough.
                let sure = places.is_some() && timer == 0;
                if let Some(p) = places {
                    *ICONS.write().unwrap_or_else(|e| e.into_inner()) = p;
                }
                KNOWN.store(sure, Ordering::Relaxed);
            }
            WM_CLICK => {
                let at = unpack(m.lParam.0);
                if icons.as_ref().and_then(|i| i.at(at)) == Some(false) {
                    open(at);
                } else {
                    crate::log!("desktop menu: an icon is there after all, the click goes on to it");
                    KNOWN.store(false, Ordering::Relaxed);
                    click(at, false);
                }
            }
            _ => unsafe {
                DispatchMessageW(&m);
            },
        }
    }
}

/// Windows' own full menu for the desktop, at this place: the right click again, with Shift, which has Windows 11 show the long
/// one at once. Nothing is clicked when something else has come over the desktop there. Waits: not for the UI thread.
pub fn windows_menu(at: (i32, i32)) -> bool {
    // Hull's own menu is on its way out.
    let end = Instant::now() + Duration::from_millis(800);
    while !is_desktop(at) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    click(at, true);
    true
}

/// A right click sent to Windows. The hook passes it on, as all that is sent.
fn click((x, y): (i32, i32), shift: bool) {
    let button = |flags| INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, ..Default::default() } } };
    let key = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_LSHIFT, dwFlags: flags, ..Default::default() } } };
    let send = |i: &[INPUT]| unsafe { SendInput(i, std::mem::size_of::<INPUT>() as i32) };
    unsafe {
        let _ = SetCursorPos(x, y);
        // What is sent is of the buttons as they are on the mouse: with them swapped the left one is the right click.
        let (down, up) = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) } else { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) };
        if !shift {
            send(&[button(down), button(up)]);
            return;
        }
        send(&[key(KEYBD_EVENT_FLAGS(0)), button(down), button(up)]);
        // Held until Explorer has looked at it.
        std::thread::sleep(Duration::from_millis(100));
        send(&[key(KEYEVENTF_KEYUP)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_near_an_icon_is_explorers() {
        let icons = [RECT { left: 0, top: 5, right: 150, bottom: 140 }, RECT::default()];
        assert!(!clear(&icons, (75, 60)) && !clear(&icons, (152, 60)), "on it, and beside it");
        assert!(clear(&icons, (160, 60)) && clear(&icons, (75, 160)));
        assert!(clear(&icons, (2, 2)) || !clear(&icons[..1], (2, 2)), "one without a place is nowhere");
        assert!(clear(&[], (75, 60)), "icons hidden");
    }

    #[test]
    fn press_and_release_are_both_taken_or_both_passed() {
        let (p, q) = ((10, 20), (300, 400));
        // On the empty desktop: the menu opens where it was pressed, wherever it is let go of.
        let (held, taken, open) = right(None, true, true, p);
        assert_eq!((held, taken, open), (Some(p), true, None));
        assert_eq!(right(held, false, false, q), (None, true, Some(p)));
        // On an icon.
        let (held, taken, open) = right(None, true, false, p);
        assert_eq!((held, taken, open), (None, false, None));
        assert_eq!(right(held, false, false, p), (None, false, None));
        // The release was not heard (the PC was locked): the next click is a new one.
        assert_eq!(right(Some(p), true, false, q), (None, false, None));
    }

    #[test]
    fn places_left_of_the_main_screen_arrive() {
        for p in [(0, 0), (-1920, 540), (3000, -200), (i32::MIN, i32::MAX)] {
            assert_eq!(unpack(pack(p)), p);
        }
    }

    /// The hook looks which window is under the pointer: one whose program hangs must not hold it, and the pointer, up.
    #[test]
    fn a_window_that_hangs_holds_nobody_up() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let hangs = std::thread::spawn(move || unsafe {
            // One pixel nobody sees, of a thread that hears nothing.
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let h = CreateWindowExW(ex, w!("STATIC"), PCWSTR::null(), WS_POPUP, 300, 300, 1, 1, None, None, None, None).unwrap();
            let _ = SetLayeredWindowAttributes(h, Default::default(), 1, LWA_ALPHA);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            tx.send(h.0 as isize).unwrap();
            let _ = ended.recv();
            let _ = DestroyWindow(h);
        });
        let h = rx.recv().unwrap();
        let t = Instant::now();
        let hit = unsafe { WindowFromPoint(POINT { x: 300, y: 300 }) }.0 as isize;
        assert!(!is_desktop((300, 300)) || hit != h);
        let took = t.elapsed();
        end.send(()).unwrap();
        hangs.join().unwrap();
        println!("the window was the one under the point: {}, {took:?}", hit == h);
        assert!(took < Duration::from_millis(100), "{took:?}");
    }

    /// Nothing is swallowed before Explorer's icons are known.
    #[test]
    fn unknown_is_explorers() {
        assert!(!KNOWN.load(Ordering::SeqCst) && !is_ours((500, 500)) && !running());
        stop();
    }
}
