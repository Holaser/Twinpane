//! Leaving an MSIX container.
//!
//! A process started from inside Claude Desktop (e.g. by a Claude Code session) inherits
//! Desktop's package file-system redirection: new folders under %LOCALAPPDATA% silently land
//! in Desktop's private package folder. The fix is to restart through Explorer, which runs
//! outside any container.
use std::path::Path;

use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, IDispatch, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{
    CSIDL_DESKTOP, IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND,
    SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BSTR, Interface};

use crate::core::fs_link::{final_path, random_hex};
use crate::core::paths::same_path;

/// True if new folders under `base` are redirected (probed with a throwaway folder; an
/// existing one can't tell, since reads of real files aren't redirected).
pub fn is_redirected(base: &Path) -> bool {
    let probe = base.join(format!("ClaudeProfiller-yoklama-{}", random_hex(8)));
    if std::fs::create_dir(&probe).is_err() {
        return false;
    }
    let real = final_path(&probe);
    let _ = std::fs::remove_dir(&probe);
    // `base` may itself lie behind a link (a user folder moved to another drive).
    let meant = final_path(base).zip(probe.file_name()).map(|(b, name)| b.join(name));
    real.zip(meant).is_some_and(|(r, m)| !same_path(&r, &m))
}

/// Starts `exe args` through the desktop shell (Explorer's process). Requires COM.
pub fn start_via_explorer(exe: &Path, args: &str) -> windows::core::Result<()> {
    // SAFETY: COM calls on interfaces owned here; every argument outlives its call.
    unsafe {
        // Desktop window → its shell view → Shell.Application of Explorer's own process.
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let mut hwnd = 0;
        let desktop: IDispatch =
            windows.FindWindowSW(&VARIANT::from(CSIDL_DESKTOP as i32), &VARIANT::default(), SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        let background: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
        let shell: IShellDispatch2 = background.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
        shell.ShellExecute(
            &BSTR::from(exe.to_string_lossy().as_ref()),
            &VARIANT::from(args),
            &VARIANT::default(),
            &VARIANT::default(),
            &VARIANT::from(SW_SHOWNORMAL.0),
        )
    }
}
