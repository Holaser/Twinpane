//! Taskbar jump list, .lnk shortcuts, folder picker, message box. All need an STA thread
//! (see `on_shell_thread`), except the message box.
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HWND, PROPERTYKEY};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile};
use windows::Win32::UI::Shell::Common::{COMDLG_FILTERSPEC, IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    DestinationList, EnumerableObjectCollection, FOLDERID_Desktop, FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog,
    GetCurrentProcessExplicitAppUserModelID, ICustomDestinationList, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SIGDN_FILESYSPATH, ShellExecuteW,
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONWARNING, MB_SETFOREGROUND, MessageBoxW, SW_SHOWNORMAL};
use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

pub const APP_ID: &str = "ClaudeProfiller.App";
const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xF29F85E0_4FF9_1068_AB91_08002B27B3D9), pid: 2 };

pub fn message(text: &str, error: bool) {
    let icon = if error { MB_ICONERROR } else { MB_ICONWARNING };
    // SAFETY: both strings outlive the call.
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Twinpane"), icon | MB_SETFOREGROUND) };
}

fn take_string(p: PWSTR) -> Option<String> {
    // SAFETY: `p` is a null-terminated string allocated by the shell; copied, then freed once.
    unsafe {
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s
    }
}

fn link(exe: &Path, args: &str, description: &str) -> Result<IShellLinkW> {
    let exe = HSTRING::from(exe);
    // SAFETY: COM calls on an interface owned here; the strings outlive their calls.
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&exe)?;
        l.SetArguments(&HSTRING::from(args))?;
        l.SetIconLocation(&exe, 0)?;
        l.SetDescription(&HSTRING::from(description))?;
        Ok(l)
    }
}

/// The program itself, not a preview or test that shares this code.
pub fn is_own_process() -> bool {
    // SAFETY: the returned string is freed by take_string.
    unsafe { GetCurrentProcessExplicitAppUserModelID() }.ok().and_then(take_string).as_deref() == Some(APP_ID)
}

/// Opens a settings page.
pub fn open_uri(uri: &'static str) {
    // SAFETY: the string outlives the call.
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(uri), None, None, SW_SHOWNORMAL) };
}

/// Replaces the "Tasks" section of the taskbar jump list with (title, arguments) pairs.
pub fn update_jump_list(exe: &Path, tasks: &[(String, String)]) -> Result<()> {
    if !is_own_process() {
        return Ok(());
    }
    // SAFETY: COM calls on interfaces owned here; every argument outlives its call.
    unsafe {
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        list.SetAppID(&HSTRING::from(APP_ID))?;
        let mut slots = 0;
        let _removed: IObjectArray = list.BeginList(&mut slots)?;
        let items: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
        for (title, args) in tasks {
            let l = link(exe, args, title)?;
            let props: IPropertyStore = l.cast()?;
            props.SetValue(&PKEY_TITLE, &PROPVARIANT::from(title.as_str()))?;
            props.Commit()?;
            items.AddObject(&l)?;
        }
        list.AddUserTasks(&items.cast::<IObjectArray>()?)?;
        list.CommitList()
    }
}

/// Creates "Claude - <name>.lnk" on the desktop; returns its file name.
pub fn create_desktop_shortcut(exe: &Path, args: &str, name: &str) -> Result<String> {
    // SAFETY: the returned string is freed by take_string.
    let desktop = take_string(unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) }?).unwrap_or_default();
    let safe: String = name.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) || c.is_control() { '-' } else { c }).collect();
    let file = format!("Claude - {}.lnk", safe.trim());
    let l = link(exe, args, &format!("Claude Desktop: {name}"))?;
    // SAFETY: as in `link`.
    unsafe {
        if let Some(dir) = exe.parent() {
            l.SetWorkingDirectory(&HSTRING::from(dir))?;
        }
        l.cast::<IPersistFile>()?.Save(&HSTRING::from(Path::new(&desktop).join(&file).as_path()), true)?;
    }
    Ok(file)
}

/// A folder chosen by the user; None if cancelled. `owner`: the app's window handle.
pub fn pick_folder(owner: isize, title: &str) -> Option<PathBuf> {
    // SAFETY: COM calls on interfaces owned here; an owner handle gone stale is just refused.
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dlg.SetOptions(dlg.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dlg.SetTitle(&HSTRING::from(title)).ok()?;
        dlg.Show(Some(HWND(owner as *mut _))).ok()?;
        take_string(dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?).map(PathBuf::from)
    }
}

/// A conversation file (`.ext`) to open, or with `save_as` where to save one of that name.
pub fn pick_file(owner: isize, ext: &str, save_as: Option<&str>) -> Option<PathBuf> {
    let (pattern, ext) = (HSTRING::from(format!("*.{ext}")), HSTRING::from(ext));
    let filter = [COMDLG_FILTERSPEC { pszName: w!("Twinpane oturumu"), pszSpec: PCWSTR(pattern.as_ptr()) }];
    // SAFETY: as in pick_folder; the filter and its strings outlive the dialog.
    unsafe {
        let dlg: IFileDialog = if let Some(name) = save_as {
            let d: IFileDialog = CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()?;
            let safe: String = name.chars().map(|c| if r#"\/:*?"<>|."#.contains(c) || c.is_control() { '-' } else { c }).take(80).collect();
            d.SetFileName(&HSTRING::from(safe.trim())).ok()?;
            d.SetOptions(d.GetOptions().ok()? | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT).ok()?;
            d
        } else {
            let d: IFileDialog = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?.cast().ok()?;
            d.SetOptions(d.GetOptions().ok()? | FOS_FORCEFILESYSTEM).ok()?;
            d
        };
        dlg.SetFileTypes(&filter).ok()?;
        dlg.SetDefaultExtension(&ext).ok()?;
        dlg.Show(Some(HWND(owner as *mut _))).ok()?;
        take_string(dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?).map(PathBuf::from)
    }
}

/// Moves files and folders to the Recycle Bin; Windows asks first if one can't go there.
pub fn recycle(paths: &[PathBuf]) -> std::result::Result<(), String> {
    let mut from: Vec<u16> = Vec::new();
    for p in paths {
        from.extend(p.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let work = move || {
        let _com = super::Com::sta();
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT | FOF_NOERRORUI).0 as u16,
            ..Default::default()
        };
        // SAFETY: `from` ends with two nulls and outlives the call.
        (unsafe { SHFileOperationW(&mut op) }, op.fAnyOperationsAborted.as_bool())
    };
    match std::thread::spawn(work).join() {
        Ok((0, false)) => Ok(()),
        Ok((0, true)) => Err("bazı dosyalar taşınmadı.".into()),
        Ok((code, _)) => Err(format!("Windows dosyaları Geri Dönüşüm Kutusu'na taşıyamadı (hata {code}).")),
        Err(_) => Err("beklenmeyen bir hata oldu.".into()),
    }
}

pub fn open_recycle_bin() {
    // SAFETY: constant strings.
    unsafe { ShellExecuteW(None, w!("open"), w!("shell:RecycleBinFolder"), None, None, SW_SHOWNORMAL) };
}

/// Shows a folder in Explorer.
pub fn open_folder(dir: &Path) {
    if dir.is_dir() {
        // SAFETY: the strings outlive the call.
        unsafe { ShellExecuteW(None, w!("explore"), &HSTRING::from(dir), None, None, SW_SHOWNORMAL) };
    }
}
