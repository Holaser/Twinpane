//! Windows that a Claude update closed. The installer closes every Desktop window but
//! brings back only the main one.
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use super::profile_service::Snapshot;

/// An update has long finished by then: the main window is back after about 2 s.
const FIRST_MS: i64 = 20_000;
/// Doubling from the first try, this allows six of them.
const GIVE_UP_MS: i64 = 11 * 60_000;
const TAIL: u64 = 64 * 1024;

/// Whether the last thing this window did was to be closed by an installer. Shutting the
/// computer down leaves another reason, and quitting it leaves none.
pub fn closed_by_update(data_dir: &Path) -> bool {
    let mut tail = Vec::new();
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = std::fs::File::open(data_dir.join("logs").join("main.log"))?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        f.take(TAIL).read_to_end(&mut tail)?;
        Ok(tail)
    };
    let Ok(tail) = read() else { return false };
    let text = String::from_utf8_lossy(&tail);
    let last = text.lines().rev().find(|l| l.contains("[info] Starting app") || l.contains("[info] Windows session ending ("));
    last.is_some_and(|l| l.contains("[info] Windows session ending (close-app)"))
}

struct Waiting {
    since: i64,
    wait: i64,
}

/// Watches for profile windows that an update closes while this app runs.
#[derive(Default)]
pub struct ReopenWatch {
    running: HashSet<String>,
    waiting: HashMap<String, Waiting>,
}

impl ReopenWatch {
    /// Profiles to open now. One is offered again, ever later, until it is seen running.
    pub fn tick(&mut self, s: &Snapshot, now_ms: i64) -> Vec<String> {
        if s.unreadable {
            return Vec::new(); // "not running" means nothing now
        }
        let profiles = || s.profiles.iter().filter(|p| !p.is_main);
        for p in profiles() {
            if p.running {
                self.waiting.remove(&p.id);
            } else if self.running.contains(&p.id) && closed_by_update(&p.data_dir) {
                self.waiting.insert(p.id.clone(), Waiting { since: now_ms, wait: FIRST_MS });
            }
        }
        self.running = profiles().filter(|p| p.running).map(|p| p.id.clone()).collect();
        self.waiting.retain(|id, w| w.wait < GIVE_UP_MS && profiles().any(|p| p.id == *id));
        let mut due = Vec::new();
        for (id, w) in &mut self.waiting {
            if now_ms - w.since >= w.wait {
                w.wait *= 2;
                due.push(id.clone());
            }
        }
        due
    }

    pub fn forget(&mut self) {
        self.waiting.clear();
    }
}
