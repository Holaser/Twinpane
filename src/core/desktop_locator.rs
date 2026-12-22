//! Finding the Claude Desktop installation and its main data folder.
//! When a Desktop update moves things around, this is the one place to fix.
use std::io::BufReader;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IgnoredAny;
use windows::Management::Deployment::PackageManager;
use windows::core::HSTRING;

use super::{log, paths};

#[derive(Clone, Debug)]
pub enum DesktopInstall {
    /// Microsoft Store / MSIX package, started by its application id.
    Store { aumid: String },
    /// Classic installer.
    Classic { exe: PathBuf },
}

/// Store package (published by Anthropic) first, then the classic installer.
pub fn find_install() -> Option<DesktopInstall> {
    match find_store() {
        Ok(Some(s)) => return Some(s),
        Ok(None) => {}
        Err(e) => log::error(format!("Store paketleri okunamadı: {}", e.message())),
    }
    let exe = paths::env_dir("LOCALAPPDATA")?.join("AnthropicClaude").join("claude.exe");
    exe.is_file().then_some(DesktopInstall::Classic { exe })
}

fn find_store() -> windows::core::Result<Option<DesktopInstall>> {
    for pkg in PackageManager::new()?.FindPackagesByUserSecurityId(&HSTRING::new())? {
        let id = pkg.Id()?;
        if id.Name()? != "Claude" || !id.Publisher()?.to_string().contains("O=\"Anthropic") && !id.Publisher()?.to_string().contains("O=Anthropic") {
            continue;
        }
        // The package holds several entry points (helpers too); the app itself ends with "!Claude".
        let mut aumid = String::new();
        if let Ok(entries) = pkg.GetAppListEntries() {
            for e in entries {
                let a = e.AppUserModelId()?.to_string();
                if aumid.is_empty() || a.ends_with("!Claude") {
                    aumid = a;
                }
            }
        }
        if aumid.is_empty() {
            aumid = format!("{}!Claude", id.FamilyName()?);
        }
        return Ok(Some(DesktopInstall::Store { aumid }));
    }
    Ok(None)
}

#[derive(Clone, Debug)]
pub struct Roots {
    pub local_app_data: PathBuf,
    pub app_data: PathBuf,
    /// Desktop came with the classic installer.
    pub classic: bool,
}

impl Roots {
    pub fn real() -> Option<Roots> {
        let classic = matches!(find_install(), Some(DesktopInstall::Classic { .. }));
        Some(Roots { local_app_data: paths::env_dir("LOCALAPPDATA")?, app_data: paths::env_dir("APPDATA")?, classic })
    }
}

fn subdirs(base: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(base)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            name.len() > prefix.len() && name.starts_with(prefix) && e.path().is_dir()
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn usable(dir: &Path) -> bool {
    dir.join("claude-code-sessions").is_dir()
        && std::fs::read_dir(dir)
            .is_ok_and(|mut it| !it.any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().starts_with(".user-data-left."))))
}

/// Main Desktop data folder, newest layout first:
///   %LOCALAPPDATA%\Claude-Data\claude_<id>                        (Desktop 4+)
///   %LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\Roaming\Claude (older Store builds)
///   %APPDATA%\Claude                                              (classic installer; first if that is what is installed)
/// A candidate must contain claude-code-sessions and must not carry Desktop's
/// ".user-data-left.*" marker (left behind when Desktop moved away from it).
pub fn find_main_data_dir(r: &Roots) -> Option<PathBuf> {
    let mut c = subdirs(&r.local_app_data.join("Claude-Data"), "claude_");
    c.extend(subdirs(&r.local_app_data.join("Packages"), "claude_").iter().map(|p| p.join("LocalCache").join("Roaming").join("Claude")));
    // A Store version removed since leaves its folders behind.
    c.insert(if r.classic { 0 } else { c.len() }, r.app_data.join("Claude"));
    c.into_iter().find(|p| usable(p)).map(|p| paths::normalize(&p))
}

/// The one field this app needs from config.json. The file also holds sign-in tokens: it is
/// streamed, every other field is skipped unread, and nothing of it is kept or logged.
#[derive(Deserialize)]
struct Config {
    #[serde(rename = "lastKnownAccountUuid", default)]
    account: Option<Id>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    Text(String),
    Other(IgnoredAny),
}

/// Signed-in account of a data folder, empty if unknown.
pub fn account_of(data_dir: &Path) -> String {
    let Ok(f) = std::fs::File::open(data_dir.join("config.json")) else { return String::new() };
    match serde_json::from_reader::<_, Config>(BufReader::new(f)) {
        Ok(Config { account: Some(Id::Text(s)) }) if !s.is_empty() && s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') => s,
        _ => String::new(),
    }
}
