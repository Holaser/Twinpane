//! claude:// links: offering Twinpane as the program that opens them, and passing them on.
//! Only the user can choose it, in Windows' settings; see `core::signin` for why.
use std::path::{Path, PathBuf};

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::UI::Shell::{ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, AssocQueryStringW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows::core::{HSTRING, PWSTR, w};

use super::shell;
use crate::core::desktop_locator::{account_of, find_install};
use crate::core::launcher::launch_desktop;
use crate::core::log;
use crate::core::paths::{env_dir, same_path, wide};
use crate::core::process_monitor::{WindowDir, list_desktop_processes};
use crate::core::signin::{Window, is_google_answer, is_link, window_for_google};

/// Argument Windows starts this exe with for a link: "--baglanti <link>".
pub const LINK_ARG: &str = "--baglanti";
const PROG_ID: &str = "Twinpane.claude";

/// Whether the user chose Twinpane for claude:// links.
pub fn is_default() -> bool {
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    // SAFETY: the buffer outlives the call and `n` is its length.
    let r = unsafe { AssocQueryStringW(ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, w!("claude"), None, Some(PWSTR(buf.as_mut_ptr())), &mut n) };
    r.is_ok() && String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1).min(buf.len())]) == PROG_ID
}

fn set(key: &str, name: &str, value: &str) -> Result<(), String> {
    let data = wide(value);
    // SAFETY: `data` is null-terminated UTF-16 and its size is given in bytes.
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), REG_SZ.0, Some(data.as_ptr().cast()), (data.len() * 2) as u32) }
        .ok()
        .map_err(|e| e.message())
}

/// Lists Twinpane among the programs that can open claude:// links; changes no choice.
pub fn register(exe: &Path) -> Result<(), String> {
    let exe = exe.to_str().ok_or("Programın yolu okunamıyor.")?;
    let class = format!(r"Software\Classes\{PROG_ID}");
    set(&class, "", "Claude bağlantısı")?;
    set(&class, "URL Protocol", "")?;
    set(&format!(r"{class}\DefaultIcon"), "", &format!("\"{exe}\",0"))?;
    set(&format!(r"{class}\shell\open\command"), "", &format!("\"{exe}\" {LINK_ARG} \"%1\""))?;
    let about = r"Software\ClaudeProfiller\Capabilities";
    set(about, "ApplicationName", "Twinpane")?;
    set(about, "ApplicationDescription", "Claude bağlantılarını ait oldukları pencereye iletir.")?;
    set(&format!(r"{about}\URLAssociations"), "claude", PROG_ID)?;
    set(r"Software\RegisteredApplications", "Twinpane", about)?;
    // SAFETY: a plain notification.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}

/// Opens Windows' page where the user makes the choice.
pub fn choose(exe: &Path) -> Result<(), String> {
    // A preview or test that shares this code must not offer itself.
    if !shell::is_own_process() {
        return Err("Bu yalnızca Twinpane'in kendisinde çalışır.".into());
    }
    register(exe)?;
    shell::open_uri("ms-settings:defaultapps?registeredAppUser=Twinpane");
    Ok(())
}

/// Which of the two places the main window logs to depends on how Desktop was installed.
fn main_logs(local: &Path) -> PathBuf {
    let places = [Some(local.to_path_buf()), env_dir("APPDATA")].into_iter().flatten().map(|d| d.join("Claude").join("logs"));
    let written = |d: &PathBuf| std::fs::metadata(d.join("main.log")).and_then(|m| m.modified()).ok();
    places.max_by_key(written).unwrap_or_default()
}

fn open_windows() -> Vec<Window> {
    let Some(local) = env_dir("LOCALAPPDATA") else { return Vec::new() };
    let mut out: Vec<Window> = Vec::new();
    for p in list_desktop_processes().unwrap_or_default() {
        let dir = match p.dir {
            WindowDir::Main => None,
            WindowDir::Dir(d) => Some(d),
            WindowDir::Unknown => continue,
        };
        let known = |w: &Window| match (&w.data_dir, &dir) {
            (Some(a), Some(b)) => same_path(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if out.iter().any(known) {
            continue;
        }
        out.push(match dir {
            // Whether someone is signed in there doesn't matter: links go there anyway.
            None => Window { data_dir: None, logs: main_logs(&local), signed_in: true },
            Some(d) => Window { logs: d.join("logs"), signed_in: !account_of(&d).is_empty(), data_dir: Some(d) },
        });
    }
    out
}

/// Gives a link to the window it belongs to: the answer to a Google sign-in to the one that
/// began it, everything else to the main window, as Windows would without Twinpane.
pub fn pass_on(url: &str) {
    if !is_link(url) {
        log::error("Geçersiz bir Claude bağlantısı geldi; iletilmedi.");
        return;
    }
    let windows = if is_google_answer(url) { open_windows() } else { Vec::new() };
    let dir = window_for_google(&windows);
    let r = find_install().ok_or("Claude Desktop bulunamadı.".to_string()).and_then(|app| launch_desktop(&app, dir, Some(url)));
    match r {
        Ok(()) if is_google_answer(url) => log::info(format!("Google girişi iletildi: {}", if dir.is_some() { "profil penceresi" } else { "ana pencere" })),
        Ok(()) => {}
        Err(e) => {
            log::error(format!("Claude bağlantısı iletilemedi: {e}"));
            shell::message(&format!("Claude bağlantısı açılamadı. {e}"), true);
        }
    }
}
