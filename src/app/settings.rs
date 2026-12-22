//! Per-user UI preferences (ui.json): remembered tab, account pair, toggles.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::core::fs_link::write_file_atomic;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// 0 profiles, 1 transfer, 2 sync status, 3 lost conversations
    pub tab: usize,
    /// Transfer pair.
    pub from: String,
    pub to: String,
    /// Side ("btw") sessions in transfer lists.
    pub show_side: bool,
    /// Closing the window keeps the app in the tray.
    pub close_to_tray: bool,
    pub tray_hint_shown: bool,
    /// Open profile windows again that a Claude update closed.
    pub reopen_after_update: bool,
    /// Tell when a limit is close or full.
    pub usage_alerts: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { tab: 0, from: String::new(), to: String::new(), show_side: false, close_to_tray: true, tray_hint_shown: false, reopen_after_update: true, usage_alerts: true }
    }
}

/// Shared by the window and the tray menu.
#[derive(Clone)]
pub struct SharedSettings {
    file: Arc<PathBuf>,
    inner: Arc<Mutex<Settings>>,
}

impl SharedSettings {
    pub fn load(file: &Path) -> Self {
        let mut s: Settings = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        s.tab = s.tab.min(3);
        SharedSettings { file: Arc::new(file.into()), inner: Arc::new(Mutex::new(s)) }
    }
    fn lock(&self) -> MutexGuard<'_, Settings> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn get(&self) -> Settings {
        self.lock().clone()
    }
    /// Changes and saves (best effort).
    pub fn update(&self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.lock();
        let before = s.clone();
        f(&mut s);
        if *s != before
            && let Ok(text) = serde_json::to_vec_pretty(&*s)
        {
            let _ = write_file_atomic(&self.file, &text);
        }
    }
}
