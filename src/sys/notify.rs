//! Other programs' notifications (the toasts in Windows' list), read with WinRT `UserNotificationListener`.
//!
//! From RustyFiles' `toasts/mod.rs` (measured on build 26300, unpackaged program): `GetAccessStatus()` and
//! `GetNotificationsAsync(Toast)` work; the `NotificationChanged` event needs package identity and throws. Windows keeps a
//! count of the list for its own shell, though, and tells whoever asks when that changes ([`follow`]): the list is read then
//! (`ui::notif::start_watcher`), and when Windows' own banner shows. Access is the user's choice in Settings > Privacy >
//! Notifications: Hull only reads it and never calls `RequestAccessAsync` (which shows a prompt).
//!
//! Privacy: notification texts are the user's. They are never logged or written anywhere.

use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds};

#[derive(Clone, Debug, PartialEq)]
pub struct Toast {
    pub id: u32,
    pub app: String,
    pub title: String,
    pub body: String,
    /// When it arrived, as Windows' 100-ns ticks since 1601.
    pub when: i64,
    /// The app's logo, when Windows has one for it.
    pub logo: Option<std::sync::Arc<super::image::Image>>,
    /// The app's ID (AppUserModelID), to find its tile on the dock.
    pub app_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Allowed,
    Denied,
    Unspecified,
    /// The API itself failed (older Windows, policy).
    Unavailable,
}

pub fn access() -> Access {
    let Ok(l) = UserNotificationListener::Current() else { return Access::Unavailable };
    match l.GetAccessStatus() {
        Ok(s) if s == UserNotificationListenerAccessStatus::Allowed => Access::Allowed,
        Ok(s) if s == UserNotificationListenerAccessStatus::Denied => Access::Denied,
        Ok(_) => Access::Unspecified,
        Err(_) => Access::Unavailable,
    }
}

/// The state in which Windows' shell keeps how many notifications there are (WNF_SHEL_NOTIFICATIONS). It is stamped anew with
/// each one that comes or goes (build 26300).
const COUNT: u64 = 0x0d83_063e_a3bc_1035;

/// `told` runs, on a thread of Windows', whenever a notification came or went. Returns whether Windows took that.
pub fn follow(told: fn()) -> bool {
    use core::ffi::c_void;
    type Heard = unsafe extern "system" fn(name: u64, stamp: u32, kind: *const c_void, context: *const c_void, data: *const c_void, len: u32) -> i32;
    windows::core::link!("ntdll.dll" "system" fn RtlSubscribeWnfStateChangeNotification(subscription: *mut *mut c_void, name: u64, stamp: u32, heard: Heard, context: *const c_void, kind: *const c_void, group: u32, flags: u32) -> i32);
    unsafe extern "system" fn heard(_: u64, _: u32, _: *const c_void, context: *const c_void, _: *const c_void, _: u32) -> i32 {
        // What was given below.
        let told = unsafe { std::mem::transmute::<*const c_void, fn()>(context) };
        told();
        0
    }
    let mut subscription = std::ptr::null_mut();
    // Only what changes from now on.
    let Some(now) = stamp() else { return false };
    unsafe { RtlSubscribeWnfStateChangeNotification(&mut subscription, COUNT, now, heard, told as *const c_void, std::ptr::null(), 0, 0) >= 0 }
}

/// Another number each time a notification came or went; asking costs next to nothing. None: this Windows does not keep it.
pub fn stamp() -> Option<u32> {
    use core::ffi::c_void;
    windows::core::link!("ntdll.dll" "system" fn NtQueryWnfStateData(name: *const u64, kind: *const c_void, scope: *const c_void, stamp: *mut u32, data: *mut c_void, len: *mut u32) -> i32);
    let (mut stamp, mut data, mut len) = (0u32, [0u64; 512], size_of::<[u64; 512]>() as u32);
    let ok = unsafe { NtQueryWnfStateData(&COUNT, std::ptr::null(), std::ptr::null(), &mut stamp, data.as_mut_ptr() as *mut c_void, &mut len) } >= 0;
    // 0: nobody ever wrote it.
    (ok && stamp > 0).then_some(stamp)
}

/// Which notifications there are, and when each arrived, in no order: a twentieth of the work of [`list`].
pub fn ids() -> windows::core::Result<Vec<(u32, i64)>> {
    let items = UserNotificationListener::Current()?.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    Ok(items.into_iter().map(|n| (n.Id().unwrap_or(0), n.CreationTime().map(|t| t.ticks()).unwrap_or(0))).collect())
}

/// The current list, newest first. Blocks for a few milliseconds: a worker thread.
pub fn list() -> windows::core::Result<Vec<Toast>> {
    let l = UserNotificationListener::Current()?;
    let items = l.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    let mut out = Vec::new();
    for n in items {
        let id = n.Id().unwrap_or(0);
        let when = n.CreationTime().map(|t| t.ticks()).unwrap_or(0);
        let Sender { app, logo, app_id } = SENT_BY.with(|m| m.borrow().get(&(id, when)).cloned()).unwrap_or_else(|| {
            let info = n.AppInfo().ok();
            Sender {
                app: info.as_ref().and_then(|a| a.DisplayInfo().ok()).and_then(|d| d.DisplayName().ok()).map(|s| s.to_string_lossy()).unwrap_or_default(),
                logo: info.as_ref().and_then(logo_of),
                app_id: info.as_ref().and_then(|a| a.AppUserModelId().ok()).map(|s| s.to_string_lossy()).unwrap_or_default(),
            }
        });
        let mut texts: Vec<String> = Vec::new();
        if let Ok(visual) = n.Notification().and_then(|t| t.Visual()) {
            if let Ok(binding) = visual.GetBinding(&KnownNotificationBindings::ToastGeneric()?) {
                if let Ok(elems) = binding.GetTextElements() {
                    for e in elems {
                        if let Ok(t) = e.Text() {
                            texts.push(t.to_string_lossy());
                        }
                    }
                }
            }
        }
        let title = texts.first().cloned().unwrap_or_default();
        let body = texts.iter().skip(1).cloned().collect::<Vec<_>>().join("\n");
        out.push(Toast { id, app, title, body, when, logo, app_id });
    }
    out.sort_by(|a, b| b.when.cmp(&a.when));
    SENT_BY.with(|m| *m.borrow_mut() = out.iter().map(|t| ((t.id, t.when), Sender { app: t.app.clone(), logo: t.logo.clone(), app_id: t.app_id.clone() })).collect());
    Ok(out)
}

/// The app a notification is from.
#[derive(Clone)]
struct Sender {
    app: String,
    logo: Option<std::sync::Arc<super::image::Image>>,
    app_id: String,
}

thread_local! {
    /// Who sent each notification of the last list, by its id and time: asking that is most of the work of reading one, and it
    /// never changes, as its text may.
    static SENT_BY: std::cell::RefCell<std::collections::HashMap<(u32, i64), Sender>> = Default::default();
    /// Logos by app ID, read once per app (the watcher thread asks again and again).
    static LOGOS: std::cell::RefCell<std::collections::HashMap<String, Option<std::sync::Arc<super::image::Image>>>> = Default::default();
}

fn logo_of(info: &windows::ApplicationModel::AppInfo) -> Option<std::sync::Arc<super::image::Image>> {
    let key = info.AppUserModelId().map(|s| s.to_string_lossy()).unwrap_or_default();
    if let Some(l) = LOGOS.with(|m| m.borrow().get(&key).cloned()) {
        return l;
    }
    // The logo a Store app gives for itself has wide empty margins (Snipping Tool's fills a third of its picture), so it
    // is only for the apps that have none by their ID.
    let l = logo_by_id(&key).or_else(|| {
        info.DisplayInfo()
            .ok()
            .and_then(|d| d.GetLogo(windows::Foundation::Size { Width: 64.0, Height: 64.0 }).ok())
            .and_then(|r| super::image::read_stream(&r.into()))
            .and_then(|b| super::image::decode(&b, 64))
            .map(super::image::tidy)
    });
    LOGOS.with(|m| m.borrow_mut().insert(key, l.clone()));
    l
}

/// The logo of an app ID: the icon Windows shows in its app list, as on the dock; else the one registered for the ID's
/// notifications, which is all that Windows Security, Spotify and the parts of Windows itself have.
pub fn logo_by_id(id: &str) -> Option<std::sync::Arc<super::image::Image>> {
    if id.is_empty() {
        return None;
    }
    super::image::shell_item(&format!("shell:AppsFolder\\{id}"), 96).or_else(|| super::image::from_file(&registered_icon(id)?, 96).map(super::image::tidy))
}

/// The picture file in `IconUri` under `Software\Classes\AppUserModelId\<id>`, the user's own or the PC's.
fn registered_icon(id: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
    use windows::Win32::UI::Shell::SHLoadIndirectString;
    use windows::core::{HSTRING, w};
    let mut buf = [0u16; 1024];
    let mut n = size_of_val(&buf) as u32;
    let key = HSTRING::from(format!("AppUserModelId\\{id}"));
    unsafe { RegGetValueW(HKEY_CLASSES_ROOT, &key, w!("IconUri"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut n)) }.ok().ok()?;
    let uri = crate::util::from_wide(&buf);
    let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path = match indirect(&uri, &windows) {
        Some(s) => {
            let mut out = [0u16; 1024];
            unsafe { SHLoadIndirectString(&HSTRING::from(s), &mut out, None) }.ok()?;
            crate::util::from_wide(&out)
        }
        None => uri,
    };
    on_a_drive(&path).map(str::to_string)
}

/// How `SHLoadIndirectString` wants an icon that is kept in a resource index (`ms-resource://<name>/...`, the index of a
/// part of Windows): with the file of that index before it. None: not such an icon. Pure.
fn indirect(uri: &str, windows: &str) -> Option<String> {
    if uri.starts_with("@{") {
        return Some(uri.into());
    }
    let name = uri.strip_prefix("ms-resource://")?.split('/').next().filter(|n| !n.is_empty())?;
    Some(format!("@{{{windows}\\SystemResources\\{name}\\{name}.pri?{uri}}}"))
}

/// The path, when it is one on a drive of this PC: never something to fetch from a network. Pure.
fn on_a_drive(path: &str) -> Option<&str> {
    let p = path.strip_prefix("file:///").unwrap_or(path);
    let b = p.as_bytes();
    (b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/')).then_some(p)
}

/// The ids in `now` that were not in `before`: what to show a banner for. Pure.
pub fn new_since(before: &[u32], now: &[Toast]) -> Vec<Toast> {
    now.iter().filter(|t| !before.contains(&t.id)).cloned().collect()
}

/// Removes every notification from Windows' list. `ClearNotifications` fails for a program without package identity
/// ("Element not found", 11 Dec 2026), so each one is removed by id when it does. Returns how many were removed.
pub fn clear_all(ids: &[u32]) -> windows::core::Result<usize> {
    let l = UserNotificationListener::Current()?;
    if l.ClearNotifications().is_ok() {
        return Ok(ids.len());
    }
    let mut n = 0;
    let mut last = Ok(());
    for id in ids {
        match l.RemoveNotification(*id) {
            Ok(()) => n += 1,
            Err(e) => last = Err(e),
        }
    }
    if n == 0 { last.map(|_| 0) } else { Ok(n) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_new_ones() {
        let t = |id| Toast { id, app: String::new(), title: String::new(), body: String::new(), when: 0, logo: None, app_id: String::new() };
        let now = vec![t(3), t(2), t(1)];
        let new = new_since(&[1, 2], &now);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].id, 3);
    }

    #[test]
    fn windows_counts_them() {
        // Not on every PC (a server has no such list): where it is, being told of it works too.
        if stamp().is_some() {
            assert!(follow(|| ()));
        }
    }

    #[test]
    fn icons_in_a_resource_index() {
        let uri = "ms-resource://Windows.UI.ShellCommon/Files/Images/NearShare.png";
        assert_eq!(indirect(uri, r"C:\Windows").unwrap(), format!(r"@{{C:\Windows\SystemResources\Windows.UI.ShellCommon\Windows.UI.ShellCommon.pri?{uri}}}"));
        let whole = "@{C:\\a.pri?ms-resource://b/c.png}";
        assert_eq!(indirect(whole, r"C:\Windows").as_deref(), Some(whole));
        // A file whose name starts with @ is only a file.
        assert_eq!(indirect(r"C:\WINDOWS\system32\@VpnToastIcon.png", r"C:\Windows"), None);
        assert_eq!(indirect("ms-resource:///x.png", r"C:\Windows"), None);
    }

    #[test]
    fn icons_only_from_a_drive() {
        assert_eq!(on_a_drive(r"C:\a\@b.png"), Some(r"C:\a\@b.png"));
        assert_eq!(on_a_drive("file:///C:/a.png"), Some("C:/a.png"));
        for no in ["", r"\\server\share\a.png", "https://example.com/a.png", "file://server/a.png", "a.png"] {
            assert_eq!(on_a_drive(no), None, "{no}");
        }
    }
}
