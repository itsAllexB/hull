//! The apps the top bar has no room for. Where the apps are among the bar's items (`taskbar::smalls`), the bar shows as
//! many of their tiles as the other items leave room for; the rest are here, behind the button that counts them: the same
//! tiles in the same order, larger and with their names. A tile does here what it does on the bar: a click brings its app
//! forward, minimizes it or starts it, a right click opens its menu, resting on it shows its windows. It is dragged to a
//! new place among the apps, also between the bar and here: held over the button, a tile opens this panel for itself.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::anim::{self, Presence};
use super::config::Edge;
use super::draw::{self, R, Surface, Text, round, theme};
use super::screens::Anchor;
use super::taskbar::{self, Hit};
use super::{App, gdi, with_app};
use crate::util;

/// A tile with its name, and the picture in it.
const CELL: (f32, f32) = (78.0, 82.0);
const ICON: f32 = 32.0;
const PAD: f32 = 8.0;
/// The room around the panel for its shadow.
const M: f32 = 24.0;
/// A dragged tile rests this long on the button before the panel opens for it.
const OPEN_MS: u32 = 350;
const TIMER_OPEN: usize = 1;
/// A tile's menu is open: the panel waits for it.
const TIMER_MENU: usize = 2;

/// How many tiles are in a row, of `n`. Pure.
fn per_row(n: usize) -> usize {
    if n > 12 { 6 } else { 4 }
}

/// The panel's size in DIPs for `n` tiles. Pure.
fn size(n: usize) -> (f32, f32) {
    let per = per_row(n);
    (PAD * 2.0 + n.clamp(1, per) as f32 * CELL.0, PAD * 2.0 + n.max(1).div_ceil(per) as f32 * CELL.1)
}

/// Where the `j`th of `n` tiles is in the panel's picture. Pure.
fn cell(j: usize, n: usize) -> R {
    let per = per_row(n);
    R::new(M + PAD + (j % per) as f32 * CELL.0, M + PAD + (j / per) as f32 * CELL.1, CELL.0, CELL.1)
}

pub struct MoreApps {
    pub hwnd: HWND,
    surf: Surface,
    pub pres: Presence,
    /// The bar it opened from.
    bar: HWND,
    anchor: Anchor,
    hits: Vec<(R, Hit)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    /// The panel on the screen, in pixels.
    panel: RECT,
    /// It opened for a tile that is dragged, and closes when that is let go.
    for_drag: bool,
    /// The button a dragged tile rests on, until the panel opens for it.
    resting: Option<RECT>,
}

impl MoreApps {
    pub fn create() -> MoreApps {
        let class = gdi::register_class("HullMoreApps", Some(proc_));
        let hwnd = draw::layered_popup(class, WS_EX_TOPMOST);
        MoreApps { hwnd, surf: Surface::new(hwnd), pres: Presence::new(), bar: HWND::default(), anchor: Anchor::default(), hits: Vec::new(), hover: None, pressed: None, panel: RECT::default(), for_drag: false, resting: None }
    }
}

/// The button for the rest was clicked on `bar`: the panel opens at it, or closes.
pub fn toggle(bar: HWND) {
    if with_app(|a| a.more_apps.pres.open).unwrap_or(false) {
        return close();
    }
    open(bar, super::screens::panel_anchor(&[]), false);
}

fn open(bar: HWND, anchor: Anchor, for_drag: bool) {
    let Some(hwnd) = with_app(|a| a.more_apps.hwnd) else { return };
    super::close_popups_except(hwnd);
    with_app(|a| {
        let m = &mut a.more_apps;
        (m.bar, m.anchor, m.for_drag) = (bar, anchor, for_drag);
        (m.hover, m.pressed, m.resting) = (None, None, None);
        m.pres.show(true);
        gdi::invalidate(m.hwnd);
        gdi::invalidate(bar);
    });
    // Only a place to drop a tile: the keyboard stays where it is.
    draw::show(hwnd, true, !for_drag);
    if !for_drag {
        crate::sys::tasks::activate(hwnd);
    }
}

pub fn close() {
    with_app(|a| {
        let m = &mut a.more_apps;
        unsafe {
            let _ = KillTimer(Some(m.hwnd), TIMER_OPEN);
            let _ = KillTimer(Some(m.hwnd), TIMER_MENU);
        }
        (m.for_drag, m.resting) = (false, None);
        if m.pres.open {
            m.pres.hide(true);
            gdi::invalidate(m.hwnd);
            gdi::invalidate(m.bar);
        }
    });
}

/// It is drawn again, where it shows: the apps changed, or a tile is dragged over it.
pub fn redraw() {
    with_app(|a| {
        if !a.more_apps.pres.gone() {
            gdi::invalidate(a.more_apps.hwnd);
        }
    });
}

/// Whether the pointer is over the open panel.
pub fn has_pointer() -> bool {
    let p = gdi::pointer();
    with_app(|a| {
        let (m, r) = (&a.more_apps, a.more_apps.panel);
        m.pres.open && p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom
    })
    .unwrap_or(false)
}

/// A tile's place in the panel's picture, on the screen.
fn on_screen(m: &MoreApps, r: R) -> RECT {
    let px = |v: f32| ((v - M) * m.surf.scale) as i32;
    gdi::rect(m.panel.left + px(r.x), m.panel.top + px(r.y), m.panel.left + px(r.right()), m.panel.top + px(r.bottom()))
}

/// Where the pointer is over the open panel: its tiles on the screen, how many tiles of the apps' order come before them
/// (the bar's), and how many are in a row here.
pub fn under_pointer() -> Option<(Vec<RECT>, usize, usize)> {
    let p = gdi::pointer();
    with_app(|a| {
        let m = &a.more_apps;
        let r = m.panel;
        if !m.pres.open || p.0 < r.left || p.0 >= r.right || p.1 < r.top || p.1 >= r.bottom {
            return None;
        }
        let rects: Vec<RECT> = m.hits.iter().map(|h| on_screen(m, h.0)).collect();
        let n = rects.len();
        let bar = m.bar;
        Some((rects, super::topbar::apps_cut_of(&mut a.topbar, bar).0, per_row(n)))
    })
    .flatten()
}

/// A tile dragged on `bar` is over its button for the rest (where that is on the screen), or not: held there for a moment,
/// it opens the panel for itself.
pub fn dragged_over(bar: HWND, button: Option<RECT>) {
    with_app(|a| {
        let m = &mut a.more_apps;
        match button {
            Some(r) if !m.pres.open => {
                if m.resting.is_none() {
                    unsafe {
                        let _ = SetTimer(Some(m.hwnd), TIMER_OPEN, OPEN_MS, None);
                    }
                }
                (m.resting, m.bar) = (Some(r), bar);
            }
            Some(_) => {}
            None => {
                if m.resting.take().is_some() {
                    unsafe {
                        let _ = KillTimer(Some(m.hwnd), TIMER_OPEN);
                    }
                }
            }
        }
    });
}

/// The tile that was dragged is let go: a panel that opened for it closes.
pub fn drag_ended() {
    let mine = with_app(|a| {
        let m = &mut a.more_apps;
        if m.resting.take().is_some() {
            unsafe {
                let _ = KillTimer(Some(m.hwnd), TIMER_OPEN);
            }
        }
        m.for_drag
    })
    .unwrap_or(false);
    if mine {
        close();
    } else {
        redraw();
    }
}

/// Where what a tile opens goes (its menu; its windows): on the panel's far side from the bar, at the tile; the menu at the
/// tile itself.
fn anchor_for(m: &MoreApps, tile: RECT, past_panel: bool) -> Anchor {
    let of = if past_panel { m.panel } else { tile };
    let line = match m.anchor.edge {
        Edge::Top => of.bottom,
        Edge::Bottom => of.top,
        Edge::Left => of.right,
        Edge::Right => of.left,
    };
    Anchor { item: tile, line, ..m.anchor }
}

fn render(a: &mut App) {
    if a.more_apps.pres.gone() {
        let m = &mut a.more_apps;
        unsafe {
            let _ = ShowWindow(m.hwnd, SW_HIDE);
        }
        if m.surf.w > 0 {
            m.surf.rest();
        }
        m.hits.clear();
        return;
    }
    let cfg = super::config::get();
    let bar = a.more_apps.bar;
    let (shown, _) = super::topbar::apps_cut_of(&mut a.topbar, bar);
    let row = taskbar::smalls(a, &cfg);
    let tiles: Vec<&taskbar::Small> = row.tiles.iter().skip(shown).collect();
    let names: Vec<String> = tiles.iter().map(|t| taskbar::small_name(a, t.hit)).collect();
    let dragging = taskbar::small_held();
    let m = &mut a.more_apps;
    // All of them have room on the bar again: there is nothing to show.
    if tiles.is_empty() && m.pres.open && !dragging {
        m.pres.hide(true);
    }
    let n = tiles.len();
    let (w, h) = size(n);
    let k = m.pres.t.value();
    let (hover, pressed) = (m.hover, m.pressed);
    let drop = row.drop.filter(|_| row.drop_in_panel);
    let mut hits = Vec::new();
    let (ox, oy) = m.anchor.origin(w, h, M);
    let (tx, ty) = m.anchor.toward(anim::SLIDE * (1.0 - k));
    m.surf.draw(w + M * 2.0, h + M * 2.0, |c| {
        c.with_transform(anim::grow(k), ox, oy, tx, ty, |c| {
            c.panel(M, M, w, h, round::SMALL);
            // Where a dragged tile would land: in front of this one.
            let lands = |c: &mut draw::Canvas, r: R, after: bool| c.rrect(if after { r.right() - 1.0 } else { r.x - 1.0 }, r.y + 8.0, 2.0, ICON, 1.0, theme::accent());
            for (j, t) in tiles.iter().enumerate() {
                let r = cell(j, n);
                if drop == Some(Some(t.hit)) {
                    lands(c, r, false);
                }
                let b = R::new(r.x + 2.0, r.y + 2.0, r.w - 4.0, r.h - 4.0);
                if t.asks {
                    // It wants to be looked at: lit in amber until it is.
                    c.rrect(b.x, b.y, b.w, b.h, round::ROW, theme::low().alpha(0.3));
                } else if hover == Some(t.hit) || t.active || t.lit {
                    c.rrect(b.x, b.y, b.w, b.h, round::ROW, theme::fill_hover());
                }
                let at = R::new(r.cx() - ICON / 2.0, r.y + 8.0, ICON, ICON);
                let fade = if t.dragged { 0.3 } else if t.minimized { 0.55 } else { 1.0 };
                let s = if pressed == Some(t.hit) && !t.dragged { 0.93 } else { 1.0 };
                c.with_transform(s, at.cx(), at.cy(), 0.0, 0.0, |c| {
                    match &t.pic {
                        _ if t.hull => c.keel(at, theme::icon()),
                        Some(p) => c.picture(p, at.x, at.y, ICON, fade),
                        None if t.coming => {}
                        None => c.letter_tile(&t.name, at, ICON * 0.22),
                    }
                    if t.badge {
                        let (bx, by) = (at.right() - 2.0, at.y + 2.0);
                        c.circle(bx, by, 6.0, theme::solid());
                        c.circle(bx, by, 4.5, theme::accent());
                    }
                });
                // What tells that it is running, under its picture, as on the bar.
                let (u, y) = (r.cx(), at.bottom() + 4.0);
                let line = |c: &mut draw::Canvas, u: f32, col: draw::Color| c.rrect(u - 6.0, y - 1.0, 12.0, 2.0, 1.0, col);
                let dot = |c: &mut draw::Canvas, u: f32| c.circle(u, y, 1.0, if t.minimized { theme::dim() } else { theme::muted() });
                if t.dragged {
                } else if t.asks {
                    line(c, u, theme::low());
                } else if t.active {
                    line(c, u - if t.several { 3.0 } else { 0.0 }, theme::accent());
                    if t.several {
                        dot(c, u + 7.5);
                    }
                } else if t.several {
                    dot(c, u - 3.0);
                    dot(c, u + 3.0);
                } else if t.running {
                    dot(c, u);
                }
                // Two lines of its name; a longer one ends there.
                let col = if t.dragged { theme::faint() } else if hover == Some(t.hit) || t.active { theme::text() } else { theme::muted() };
                c.text(&names[j], r.x + 4.0, at.bottom() + 9.0, r.w - 8.0, 30.0, &Text::new(11.0, col).center().wrap());
                hits.push((r, t.hit));
            }
            // After the last of them.
            if drop == Some(None) && n > 0 {
                lands(c, cell(n - 1, n), true);
            }
        });
    });
    m.hits = hits;
    let (x, y) = m.anchor.place(m.surf.px(w), m.surf.px(h), m.surf.px(super::screens::GAP));
    m.panel = gdi::rect(x, y, x + m.surf.px(w), y + m.surf.px(h));
    m.surf.present(x - m.surf.px(M), y - m.surf.px(M), k);
    if m.pres.moving() {
        anim::frame(m.hwnd);
    }
}

fn hit_at(x: i32, y: i32) -> Option<(Hit, RECT)> {
    with_app(|a| {
        let m = &a.more_apps;
        let (dx, dy) = m.surf.dip(x, y);
        m.hits.iter().find(|(r, _)| r.contains(dx, dy)).map(|(r, h)| (*h, on_screen(m, *r)))
    })
    .flatten()
}

/// The bar the panel belongs to is drawn again too: it shows where a tile dragged here would land, and which is lit.
fn both(hwnd: HWND) {
    gdi::invalidate(hwnd);
    if let Some(bar) = with_app(|a| a.more_apps.bar) {
        gdi::invalidate(bar);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        super::WM_HULL_REDRAW => {
            gdi::redraw_taken(hwnd);
            with_app(render);
            LRESULT(0)
        }
        WM_NCHITTEST => draw::panel_hit(hwnd, lparam, M),
        WM_LBUTTONDOWN => {
            super::tips::close();
            let (x, y) = util::lparam_point(lparam);
            if let Some((h, _)) = hit_at(x, y) {
                with_app(|a| a.more_apps.pressed = Some(h));
                // It can be dragged to a new place among the apps, here or on the bar.
                taskbar::small_press(h);
                unsafe {
                    SetCapture(hwnd);
                }
                gdi::invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE if taskbar::small_held() && with_app(|a| a.more_apps.bar).is_some_and(super::topbar::small_dragged) => {
            super::peek::close();
            with_app(|a| (a.more_apps.hover, a.more_apps.pressed) = (None, None));
            both(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = util::lparam_point(lparam);
            let at = hit_at(x, y);
            let h = at.map(|(h, _)| h);
            let changed = with_app(|a| std::mem::replace(&mut a.more_apps.hover, h) != h).unwrap_or(false);
            if changed {
                gdi::invalidate(hwnd);
                super::tips::track_leave(hwnd);
                // An open app's tile shows its windows, past the panel.
                taskbar::small_peek(at.and_then(|(h, r)| with_app(|a| (h, anchor_for(&a.more_apps, r, true)))));
            }
            LRESULT(0)
        }
        // The pointer left.
        0x02A3 => {
            with_app(|a| a.more_apps.hover = None);
            taskbar::small_peek(None);
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let (x, y) = util::lparam_point(lparam);
            let pressed = with_app(|a| a.more_apps.pressed.take()).flatten();
            if msg == WM_LBUTTONUP {
                unsafe {
                    let _ = ReleaseCapture();
                }
                // It was dragged: it has its new place, and that was no click.
                if taskbar::small_release() {
                    drag_ended();
                    both(hwnd);
                    return LRESULT(0);
                }
            }
            match hit_at(x, y) {
                Some((h, r)) if msg == WM_RBUTTONUP => {
                    if let Some(at) = with_app(|a| anchor_for(&a.more_apps, r, false)) {
                        taskbar::small_menu(hwnd, h, at);
                    }
                }
                Some((h, r)) if pressed == Some(h) => {
                    taskbar::small_click(hwnd, h, r, false, false);
                    close();
                }
                _ => {}
            }
            gdi::invalidate(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if util::loword(wparam.0) as u32 == WA_INACTIVE {
                // A tile's menu has the keyboard now: the panel stays until that closes.
                let menu = with_app(|a| a.menu.hwnd).unwrap_or_default();
                if HWND(lparam.0 as *mut _) == menu && !menu.is_invalid() {
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_MENU, 90, None);
                    }
                } else {
                    close();
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_MENU => {
            let menu = with_app(|a| a.menu.hwnd).unwrap_or_default();
            let front = unsafe { GetForegroundWindow() };
            if front != menu {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_MENU);
                }
                if front != hwnd {
                    close();
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_OPEN => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_OPEN);
            }
            // The dragged tile still rests on the button.
            let on = with_app(|a| a.more_apps.resting.take().map(|r| (a.more_apps.bar, r))).flatten();
            if let Some((bar, r)) = on.filter(|_| taskbar::small_dragging()) {
                open(bar, super::screens::hosted(super::screens::anchor_of(bar, r, false)), true);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == 0x1B => {
            close();
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_is_as_large_as_its_tiles() {
        // Up to four in a row; many of them six.
        assert_eq!(size(2), (PAD * 2.0 + 2.0 * CELL.0, PAD * 2.0 + CELL.1));
        assert_eq!(size(5), (PAD * 2.0 + 4.0 * CELL.0, PAD * 2.0 + 2.0 * CELL.1));
        assert_eq!(size(13), (PAD * 2.0 + 6.0 * CELL.0, PAD * 2.0 + 3.0 * CELL.1));
        let (first, fifth) = (cell(0, 5), cell(4, 5));
        assert_eq!((first.x, first.y), (M + PAD, M + PAD));
        assert_eq!((fifth.x, fifth.y), (M + PAD, M + PAD + CELL.1));
    }
}
