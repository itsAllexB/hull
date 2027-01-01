//! Hull's own menu on the empty desktop, when Settings > System has it on. Windows' full one is its last row, and Shift with the
//! click opens that at once. Files and folders there keep Windows' menu.

use super::config::Config;
use super::draw::icon;
use super::menu::{self, At, Entry, Mark};
use super::with_app;
use crate::sys::{self, desk_click, desk_files, mode::Mode};

const NEW_FOLDER: u32 = 1;
const PASTE: u32 = 2;
const DISPLAY: u32 = 3;
const PERSONALISE: u32 = 4;
const HULL: u32 = 5;
const MORE: u32 = 6;

/// Listens for the right click, or stops, as the settings say. Only the Hull that is used: not one that takes pictures or
/// drives a test beside it.
pub fn follow(c: &Config) {
    let used = with_app(|a| a.mode == Mode::Beside && a.opts.use_config && a.opts.quit_after.is_none()).unwrap_or(false);
    listen(c.desktop_menu && used && !super::film::on() && !std::env::args().any(|a| a == "--shots"));
}

pub fn listen(on: bool) {
    if on {
        desk_click::start(|at| super::ui_call(move || open(at)));
    } else {
        desk_click::stop();
    }
}

fn entries(paste: bool) -> Vec<Entry> {
    let mut v = vec![Entry::item(NEW_FOLDER, icon::FOLDER, "New folder")];
    if paste {
        v.push(Entry::item(PASTE, icon::CLIPBOARD, "Paste"));
    }
    v.extend([
        Entry::Sep,
        Entry::item(DISPLAY, icon::DESKTOP, "Display settings"),
        Entry::item(PERSONALISE, icon::PENCIL, "Personalise"),
        Entry::item(HULL, icon::SLIDERS, "Hull settings"),
        Entry::Sep,
        Entry::item(MORE, icon::WINDOWS, "Show more options"),
    ]);
    v
}

fn open(at: (i32, i32)) {
    let Some(hwnd) = with_app(|a| a.menu.hwnd) else { return };
    super::close_popups_except(hwnd);
    menu::open(("Desktop".into(), String::new(), Some(Mark::Icon(icon::DESKTOP))), entries(desk_files::can_paste()), At::Point(at.0, at.1), move |pick| run(pick, at), || {});
}

fn run(pick: u32, at: (i32, i32)) {
    match pick {
        NEW_FOLDER => {
            // The name is typed into Explorer's desktop: it gets the keyboard while Hull has it to give.
            sys::tasks::activate(sys::desk_click::window());
            super::spawn("hull-new-folder", || {
                let r = desk_files::new_folder();
                super::ui_call(move || match r {
                    Ok((_, true)) => {}
                    // Nobody would see it: the icons are hidden, or Explorer does not answer.
                    Ok((name, false)) => super::island::hint(icon::FOLDER, format!("\u{201c}{name}\u{201d} is on the desktop")),
                    Err(e) => failed("No new folder", &e),
                });
            });
        }
        PASTE => {
            let _ = std::thread::Builder::new().name("hull-paste".into()).spawn(|| unsafe {
                // Windows' window for it wants a thread of this kind.
                let _ = windows::Win32::System::Ole::OleInitialize(None);
                if let Err(e) = desk_files::paste() {
                    super::ui_call(move || failed("Not pasted", &e));
                }
                windows::Win32::System::Ole::OleUninitialize();
            });
        }
        DISPLAY => super::opening::uri("ms-settings:display"),
        PERSONALISE => super::opening::uri("ms-settings:personalization"),
        HULL => super::settings::open(),
        MORE => {
            super::spawn("hull-windows-menu", move || {
                if !desk_click::windows_menu(at) {
                    crate::log!("desktop menu: something covers the desktop there now");
                }
            });
        }
        _ => {}
    }
}

fn failed(what: &str, why: &str) {
    crate::log!("desktop menu: {what}: {why}");
    super::island::hint(icon::WARN, format!("{what}: {why}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_menu_is_always_within_reach() {
        for paste in [false, true] {
            let v = entries(paste);
            assert!(matches!(v.last(), Some(Entry::Item { id: MORE, .. })));
            assert_eq!(v.iter().any(|e| matches!(e, Entry::Item { id: PASTE, .. })), paste);
        }
    }
}
