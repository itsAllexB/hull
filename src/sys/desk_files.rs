//! What Hull's menu on the desktop does with files: a new folder there, and pasting.

use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, IDataObject};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard};
use windows::Win32::System::Ole::{CF_HDROP, OleGetClipboard};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::*;
use windows::core::{BSTR, HSTRING, w};

use super::files;

/// The user's desktop folder, wherever it is (OneDrive takes it along).
fn folder() -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
        let s = crate::util::pwstr_to_string(p);
        CoTaskMemFree(Some(p.0 as *const _));
        (!s.is_empty()).then(|| s.into())
    }
}

/// What Windows calls a new folder, in its language.
fn new_name() -> String {
    let mut buf = [0u16; 128];
    let said = unsafe { SHLoadIndirectString(w!("@shell32.dll,-30396"), &mut buf, None) };
    Some(crate::util::from_wide(&buf)).filter(|s| said.is_ok() && !s.is_empty() && !s.contains(['\\', '/', '@'])).unwrap_or_else(|| "New folder".into())
}

/// Makes a folder of this name in `dir`, or the first of "name (2)", "name (3)" that is free. What it is called.
fn make_in(dir: &Path, name: &str) -> std::io::Result<String> {
    for i in 1..1000 {
        let one = if i == 1 { name.to_string() } else { format!("{name} ({i})") };
        match std::fs::create_dir(dir.join(&one)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            r => return r.map(|_| one),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Makes a new folder on the desktop, and has Explorer ask for its name as its own menu does. What it is called until then, and
/// whether Explorer asks. Waits, and COM has to be ready: a thread of its own.
pub fn new_folder() -> Result<(String, bool), String> {
    let dir = folder().ok_or("Windows does not say where the desktop is")?;
    let name = make_in(&dir, &new_name()).map_err(|e| e.to_string())?;
    unsafe {
        SHChangeNotify(SHCNE_MKDIR, SHCNF_PATHW | SHCNF_FLUSH, Some(HSTRING::from(dir.join(&name).as_path()).as_ptr() as *const _), None);
    }
    // Explorer lists it a moment later. With the icons hidden there is nothing to type a name into.
    let asks = super::desk_click::icons_shown() && crate::aside::explorers_desktop().is_ok_and(|view| {
        (0..15).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            rename(&view, &name).is_ok_and(|there| there)
        })
    });
    Ok((name, asks))
}

/// Has Explorer select an item of its desktop alone and open its name for typing. Whether it is there yet.
fn rename(view: &IShellFolderViewDual, name: &str) -> windows::core::Result<bool> {
    unsafe {
        let item = view.Folder()?.ParseName(&BSTR::from(name))?;
        let flags = SVSI_EDIT.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_FOCUSED.0;
        view.SelectItem(&VARIANT::from(windows::core::Interface::cast::<windows::Win32::System::Com::IDispatch>(&item)?), flags as i32)?;
        Ok(view.SelectedItems()?.Count()? > 0)
    }
}

/// Whether files are on the clipboard. Opens nothing.
pub fn can_paste() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_ok()
}

/// Pastes the files on the clipboard onto the desktop, with Windows' own questions and progress. Waits until that is done: a
/// thread of its own, with OLE ready.
pub fn paste() -> Result<(), String> {
    let dir = folder().ok_or("Windows does not say where the desktop is")?;
    let before = unsafe { GetClipboardSequenceNumber() };
    let d = unsafe { OleGetClipboard() }.map_err(|e| e.message())?;
    let moved = paste_into(&d, &dir, FILEOPERATION_FLAGS(0)).map_err(|e| e.message())?;
    drop(d);
    // Cut files are pasted once, as in Explorer.
    unsafe {
        if moved && GetClipboardSequenceNumber() == before && OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
    Ok(())
}

/// Copies the files of a data object into a folder, or moves them when they were cut. Whether they were moved.
fn paste_into(d: &IDataObject, dir: &Path, more: FILEOPERATION_FLAGS) -> windows::core::Result<bool> {
    let cut = files::is_cut(d);
    let to: IShellItem = unsafe { SHCreateItemFromParsingName(&HSTRING::from(dir), None)? };
    // As the shell writes it, which is how the files are written: `dir` may be in its short form or in another case.
    let dir = unsafe {
        let p = to.GetDisplayName(SIGDN_FILESYSPATH)?;
        let s = crate::util::pwstr_to_string(p);
        CoTaskMemFree(Some(p.0 as *const _));
        PathBuf::from(s)
    };
    let here = files::files_of(d).iter().any(|p| Path::new(p).parent().is_some_and(|p| p == dir));
    if cut && here {
        // They are there already.
        return Ok(false);
    }
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        // A copy beside the first gets a name of its own; over another file of that name Windows asks.
        let beside = if here { FOF_RENAMEONCOLLISION } else { FILEOPERATION_FLAGS(0) };
        op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | beside | more)?;
        if cut { op.MoveItems(d, &to)? } else { op.CopyItems(d, &to)? }
        op.PerformOperations()?;
        Ok(cut && !op.GetAnyOperationsAborted()?.as_bool())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hull-desk-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_new_folder_takes_a_free_name() {
        let d = place("new");
        assert_eq!(make_in(&d, "New folder").unwrap(), "New folder");
        std::fs::write(d.join("New folder (2)"), "a file").unwrap();
        assert_eq!(make_in(&d, "New folder").unwrap(), "New folder (3)");
        assert!(make_in(&d.join("missing"), "x").is_err());
        assert!(!new_name().is_empty());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn files_are_copied_and_cut_ones_moved() {
        use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
        use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
        use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
        let quiet = FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI;
        std::thread::spawn(move || unsafe {
            windows::Win32::System::Ole::OleInitialize(None).unwrap();
            let (from, to) = (place("from"), place("to"));
            let file = from.join("one.txt");
            std::fs::write(&file, "1").unwrap();
            let object = || files::object_of(&[file.to_string_lossy().into_owned()]).unwrap();
            let d = object();
            assert!(!files::is_cut(&d));
            assert!(!paste_into(&d, &to, quiet).unwrap());
            assert!(file.exists() && std::fs::read_to_string(to.join("one.txt")).unwrap() == "1");
            // Beside itself: another name, and the first one stays.
            assert!(!paste_into(&d, &from, quiet).unwrap());
            assert_eq!(std::fs::read_dir(&from).unwrap().count(), 2);
            // Also where the folder is written in another way than the shell writes it.
            assert!(!paste_into(&d, Path::new(&from.to_string_lossy().to_uppercase()), quiet).unwrap());
            assert_eq!(std::fs::read_dir(&from).unwrap().count(), 3);
            // Cut.
            std::fs::remove_file(to.join("one.txt")).unwrap();
            let d = object();
            let g = GlobalAlloc(GMEM_MOVEABLE, 4).unwrap();
            *(GlobalLock(g) as *mut u32) = 2;
            let _ = GlobalUnlock(g);
            let f = FORMATETC { cfFormat: RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
            d.SetData(&f, &STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: g }, ..Default::default() }, true).unwrap();
            assert!(files::is_cut(&d));
            assert!(!paste_into(&d, &from, quiet).unwrap() && file.exists(), "where it is already");
            assert!(paste_into(&d, &to, quiet).unwrap());
            assert!(!file.exists() && to.join("one.txt").exists());
            for p in [from, to] {
                std::fs::remove_dir_all(p).unwrap();
            }
        })
        .join()
        .unwrap();
    }
}
