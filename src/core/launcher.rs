//! Starting a Desktop window. If one with the same data folder is already open, Desktop's
//! own single-instance lock just brings that window to the front.
use std::os::windows::process::CommandExt;
use std::path::Path;

use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{AO_NONE, ApplicationActivationManager, IApplicationActivationManager};
use windows::core::HSTRING;

use super::desktop_locator::DesktopInstall;

/// The --user-data-dir argument. A quote or a trailing backslash would end the quoted
/// value early and turn the rest of the path into further arguments, so both are refused.
pub fn data_dir_arg(dir: &Path) -> Result<String, String> {
    let s = dir.to_str().ok_or("Klasör yolu okunamıyor.")?;
    if !dir.is_absolute() || s.ends_with('\\') || s.chars().any(|c| c == '"' || c.is_control()) {
        return Err(format!("Bu klasörle pencere açılamaz: {s}"));
    }
    Ok(format!("--user-data-dir=\"{s}\""))
}

/// `data_dir`: None = the main Desktop. `link`: a checked claude:// link for that window. Call on a thread where COM is initialised.
pub fn launch_desktop(app: &DesktopInstall, data_dir: Option<&Path>, link: Option<&str>) -> Result<(), String> {
    let mut args = data_dir.map(data_dir_arg).transpose()?.unwrap_or_default();
    if let Some(link) = link {
        // The way Claude's own registration passes it: nothing after "--" is read as a switch.
        args += &format!(" -- \"{link}\"");
    }
    match app {
        // A Store app takes command-line arguments only through IApplicationActivationManager.
        // SAFETY: COM calls on an interface we just created; the strings outlive the call.
        DesktopInstall::Store { aumid } => unsafe {
            CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                .and_then(|m| m.ActivateApplication(&HSTRING::from(aumid), &HSTRING::from(args), AO_NONE))
                .map(|_| ())
                .map_err(|e| format!("Claude Desktop başlatılamadı: {}", e.message()))
        },
        DesktopInstall::Classic { exe } => std::process::Command::new(exe)
            .raw_arg(args)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Claude Desktop başlatılamadı: {e}")),
    }
}
