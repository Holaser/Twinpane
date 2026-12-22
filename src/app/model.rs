//! Bridge between the window and the core: commands go to one background thread, the latest
//! state and messages come back. The window only ever reads a copy, so it never waits for
//! the disk, and the core is only ever touched from one thread.
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::settings::SharedSettings;
use crate::core::desktop_locator::account_of;
use crate::core::log;
use crate::core::paths::same_path;
use crate::core::process_monitor::{list_code_sessions, running_session_ids};
use crate::core::profile_service::{OpResult, ProfileService, ServiceEnv, Snapshot, tidy};
use crate::core::profile_store::ProfileStore;
use crate::core::reopen::ReopenWatch;
use crate::core::text::clean;
use crate::core::time::now_ms;
use crate::core::transfer::carry::{Arrival, Incoming};
use crate::core::transfer::reading::Conversation;
use crate::core::transfer::contexts::{ContextStatus, Status};
use crate::core::transfer::io::{Code, Res, TransferError, err};
use crate::core::transfer::limits::{EventKind, LimitMap, LimitScanner, SightingLog, attribute_limits, session_refs};
use crate::core::transfer::locks::{account_lock, guard};
use crate::core::transfer::ops::{Mode, NO_ORG, OpSummary, Preview, Route, TransferOps, TransferPaths, is_side_session};
use crate::core::transfer::moved::{Moved, moved};
use crate::core::transfer::recover::Orphan;
use crate::core::transfer::search::Hit;
use crate::core::transfer::sessions::Record;
use crate::core::transfer::store::{TransferStore, import_legacy};
use crate::core::usage::{UsageMap, UsageReader};

#[derive(Clone, Default)]
pub struct Toast {
    pub ok: bool,
    pub text: String,
    pub hint: String,
    /// Shows "Geri al" when set.
    pub undo_id: String,
    pub serial: u64,
}

fn done(text: impl Into<String>) -> Toast {
    Toast { ok: true, text: text.into(), ..Default::default() }
}

#[derive(Clone, Default)]
pub struct TransferAccount {
    pub id: String,
    /// The user's nickname, may be empty.
    pub name: String,
    pub label: String,
    /// An open Desktop window uses this account.
    pub open: bool,
    /// Why it can't be written now; empty = free.
    pub lock: String,
    /// Can't be written until Desktop has run once with it (waiting for a window won't help).
    pub no_org: bool,
}

#[derive(Clone)]
pub struct TransferCopy {
    /// Its record's key, and the conversation that one shows.
    pub key: String,
    pub cli_id: String,
    pub account_id: String,
    pub title: String,
    pub status: Status,
    /// Messages of the newest copy this one lacks.
    pub behind: usize,
    pub last_activity: f64,
    pub archived: bool,
    /// Filed under an organisation Desktop doesn't show for this account now.
    pub other_org: bool,
}

/// Another conversation of the same context in one account (a fork), with messages of its own.
#[derive(Clone)]
pub struct TransferBranch {
    /// Its record's key.
    pub key: String,
    pub account_id: String,
    pub title: String,
    pub last_activity: f64,
    pub own_messages: usize,
    /// Accounts that have this very conversation too.
    pub also_in: Vec<String>,
}

#[derive(Clone)]
pub struct TransferContext {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub leader_account: String,
    pub last_activity: f64,
    pub side: bool,
    /// One per account: its primary copy.
    pub copies: Vec<TransferCopy>,
    pub branches: Vec<TransferBranch>,
}

impl TransferContext {
    pub fn copy_in(&self, account: &str) -> Option<&TransferCopy> {
        self.copies.iter().find(|c| c.account_id == account)
    }
    pub fn needs_sync(&self) -> bool {
        self.copies.iter().any(|c| matches!(c.status, Status::Behind | Status::Missing | Status::Diverged))
    }
}

#[derive(Clone, Default)]
pub struct TransferState {
    pub loaded: bool,
    pub accounts: Vec<TransferAccount>,
    pub contexts: Vec<TransferContext>,
    pub orphans: Vec<Orphan>,
    /// Project folders of listed sessions that are gone.
    pub moved: Vec<Moved>,
    /// What "Geri al" would undo now.
    pub last_op: Option<OpSummary>,
    /// Damaged state file etc.
    pub notice: String,
    /// Last load failure.
    pub error: String,
}

impl TransferState {
    pub fn account(&self, id: &str) -> Option<&TransferAccount> {
        self.accounts.iter().find(|a| a.id == id)
    }
    pub fn label(&self, id: &str) -> &str {
        self.account(id).map_or("Bilinmeyen hesap", |a| &a.label)
    }
}

/// A confirmation whose content is worked out in the background (None = still checking).
#[derive(Clone)]
pub enum DialogBody {
    Send { route: Route, preview: Option<Result<Preview, String>> },
    Sync { context: String, status: Option<Result<ContextStatus, String>> },
    /// Shows what a conversation says; `context` may be the id of a lost one.
    /// `words`: what it was found by, "" = opened by itself.
    Read { context: String, account: String, record: String, words: String, talk: Option<Result<Arc<Conversation>, String>> },
    /// What the file of a conversation holds, before it is brought in.
    Import { file: PathBuf, incoming: Option<Result<Incoming, String>> },
    /// Undo would throw away what Desktop changed since.
    Conflict { op_id: String },
}

#[derive(Clone)]
pub struct Dialog {
    pub serial: u64,
    pub title: String,
    pub body: DialogBody,
}

#[derive(Clone)]
enum Action {
    /// With what the user was shown, and so agreed to.
    Send { route: Route, preview: Preview },
    Sync { context: String, shown: ContextStatus },
    Recover { id: String, account: String },
    /// `record`: that one conversation of the context only; "" = the context.
    Rename { context: String, record: String, name: String },
    Import { file: PathBuf, account: String, cwd: String },
    /// The project folder of sessions was moved.
    Folder { old: String, new: String },
}

/// Confirmed by the user, waiting for the window that uses the target account to close.
#[derive(Clone)]
pub struct Queued {
    pub serial: u64,
    pub title: String,
    pub accounts: Vec<String>,
    action: Action,
}

impl Queued {
    /// Whether this will change the context (or add the conversation) `id` in `account`.
    pub fn concerns(&self, id: &str, account: &str) -> bool {
        let own = match &self.action {
            Action::Send { route, .. } if !route.record.is_empty() => &route.record,
            Action::Send { route, .. } => &route.context,
            Action::Sync { context, .. } => context,
            Action::Recover { id, .. } => id,
            Action::Rename { .. } | Action::Import { .. } | Action::Folder { .. } => return false,
        };
        own == id && self.accounts.iter().any(|a| a == account)
    }

    /// Whether it will add the lost conversation `id` to some account.
    pub fn recovers(&self, id: &str) -> bool {
        matches!(&self.action, Action::Recover { id: own, .. } if own == id)
    }

    /// Whether it gives the sessions in the folder `old` another one.
    pub fn moves(&self, old: &str) -> bool {
        matches!(&self.action, Action::Folder { old: own, .. } if own == old)
    }

    /// The same request (confirmed again, maybe with newer facts).
    fn repeats(&self, o: &Queued) -> bool {
        match (&self.action, &o.action) {
            (Action::Send { route: a, .. }, Action::Send { route: b, .. }) => a == b,
            (Action::Sync { context: a, .. }, Action::Sync { context: b, .. }) => a == b,
            (Action::Recover { id: a, account: x }, Action::Recover { id: b, account: y }) => (a, x) == (b, y),
            (Action::Rename { context: a, record: x, .. }, Action::Rename { context: b, record: y, .. }) => (a, x) == (b, y),
            (Action::Import { file: a, account: x, .. }, Action::Import { file: b, account: y, .. }) => (a, x) == (b, y),
            (Action::Folder { old: a, .. }, Action::Folder { old: b, .. }) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone)]
pub struct Search {
    pub query: String,
    /// None = still looking.
    pub hits: Option<Arc<Vec<Hit>>>,
}

#[derive(Clone, Default)]
pub struct ModelView {
    pub search: Option<Search>,
    pub snap: Arc<Snapshot>,
    pub loaded: bool,
    pub busy: u32,
    pub scanning: bool,
    pub toast: Option<Toast>,
    pub store_warning: String,
    pub transfer: Arc<TransferState>,
    pub dialog: Option<Dialog>,
    /// Account id -> limits full right now.
    pub limits: Arc<LimitMap>,
    /// Account id -> how full its limits are.
    pub usage: Arc<UsageMap>,
    pub queue: Vec<Queued>,
}

struct Shared {
    view: Mutex<ModelView>,
    /// Poll transfer state only while its tabs are shown.
    transfer_active: AtomicBool,
    stop: AtomicBool,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    fn view(&self) -> MutexGuard<'_, ModelView> {
        self.view.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Unique across toasts, dialogs and queue entries.
fn serial() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

type Task = Box<dyn FnOnce(&mut Core) + Send>;

pub struct AppModel {
    shared: Arc<Shared>,
    tx: Mutex<Option<Sender<Task>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

const POLL: Duration = Duration::from_secs(2);
const KEEP_IDLE: Duration = Duration::from_secs(300);

impl AppModel {
    pub fn start(app_dir: &Path, exe_dir: &Path, settings: SharedSettings, changed: Box<dyn Fn() + Send + Sync>) -> Result<AppModel, String> {
        let shared = Arc::new(Shared {
            view: Mutex::default(),
            transfer_active: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            changed,
        });
        let mut core = Core::open(app_dir, exe_dir, settings, shared.clone())?;
        let (tx, rx) = mpsc::channel::<Task>();
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("cekirdek".into())
            .spawn(move || {
                let _com = crate::platform::Com::mta(); // package lookup, app activation
                core.guarded(|c| {
                    c.svc.startup();
                    c.poll();
                });
                let mut next = Instant::now() + POLL;
                loop {
                    match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                        Ok(task) if !sh.stop.load(Ordering::Relaxed) => core.guarded(task),
                        Err(RecvTimeoutError::Timeout) => {
                            core.guarded(Core::poll);
                            next = Instant::now() + POLL;
                        }
                        _ => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(AppModel { shared, tx: Mutex::new(Some(tx)), thread: Mutex::new(Some(thread)) })
    }

    /// Lets the running step finish (never cuts a write in half), drops the rest.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(t) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }

    pub fn view(&self) -> ModelView {
        self.shared.view().clone()
    }

    fn post(&self, f: impl FnOnce(&mut Core) + Send + 'static) {
        if let Some(tx) = &*self.tx.lock().unwrap_or_else(|e| e.into_inner()) {
            let _ = tx.send(Box::new(f));
        }
    }

    /// A step the user started: buttons stay disabled until it ends, however it ends.
    fn command(&self, f: impl FnOnce(&mut Core) -> Toast + Send + 'static) {
        self.shared.view().busy += 1;
        (self.shared.changed)();
        self.post(move |c| {
            let t = catch_unwind(AssertUnwindSafe(|| f(c))).unwrap_or_else(|_| {
                c.reset();
                Toast { text: "Beklenmeyen bir hata oldu; ayrıntısı log.txt dosyasında.".into(), ..Default::default() }
            });
            c.guarded(|c| {
                c.publish(c.svc.snapshot());
                if c.shared.transfer_active.load(Ordering::Relaxed) {
                    c.rebuild_transfer();
                }
            });
            c.shared.view().busy -= 1;
            c.toast(t);
        });
    }

    pub fn dismiss_toast(&self, serial: u64) {
        let mut v = self.shared.view();
        if v.toast.as_ref().is_some_and(|t| t.serial == serial) {
            v.toast = None;
        }
    }
    pub fn notify(&self, ok: bool, text: &str) {
        self.shared.view().toast = Some(Toast { ok, text: text.into(), serial: serial(), ..Default::default() });
        (self.shared.changed)();
    }

    // --- profiles ---

    fn profile(&self, f: impl FnOnce(&mut ProfileService) -> OpResult + Send + 'static) {
        self.command(move |c| match f(&mut c.svc) {
            Ok((text, _)) => done(text),
            Err(text) => Toast { text, ..Default::default() },
        });
    }
    pub fn create(&self, name: String, color: String, open_after: bool) {
        self.profile(move |s| s.create(&name, &color, open_after));
    }
    pub fn adopt(&self, name: String, dir: PathBuf) {
        self.profile(move |s| s.adopt(&name, &dir));
    }
    /// "" = the main window.
    pub fn open(&self, id: String) {
        self.profile(move |s| s.open(&id));
    }
    pub fn relocate(&self, id: String) {
        self.profile(move |s| s.relocate(&id));
    }
    pub fn repair(&self, id: String) {
        self.profile(move |s| s.repair(&id));
    }
    pub fn rename(&self, id: String, name: String) {
        self.profile(move |s| s.rename(&id, &name));
    }
    pub fn set_color(&self, id: String, color: String) {
        self.profile(move |s| s.set_color(&id, &color));
    }
    pub fn set_account_name(&self, account: String, name: String) {
        self.profile(move |s| s.set_account_name(&account, &name));
    }
    pub fn remove(&self, id: String, delete_folder: bool) {
        self.profile(move |s| s.remove(&id, delete_folder));
    }

    // --- transfer ---

    pub fn set_transfer_active(&self, active: bool) {
        if self.shared.transfer_active.swap(active, Ordering::Relaxed) == active {
            return;
        }
        if active {
            self.transfer_refresh();
        } else {
            self.post(|c| c.idle_since = Some(Instant::now()));
        }
    }

    pub fn transfer_refresh(&self) {
        self.shared.view().scanning = true;
        (self.shared.changed)();
        self.post(|c| {
            c.idle_since = None;
            let _ = catch_unwind(AssertUnwindSafe(|| c.rebuild_transfer())).map_err(|_| c.reset());
            c.shared.view().scanning = false;
            (c.shared.changed)();
        });
    }

    fn ask(&self, title: String, body: DialogBody, work: impl FnOnce(&mut Core) -> DialogBody + Send + 'static) {
        let id = serial();
        self.shared.view().dialog = Some(Dialog { serial: id, title, body });
        (self.shared.changed)();
        self.post(move |c| {
            let Ok(body) = catch_unwind(AssertUnwindSafe(|| work(c))) else {
                c.reset();
                c.shared.view().dialog.take_if(|d| d.serial == id);
                c.toast(Toast { text: "Beklenmeyen bir hata oldu; ayrıntısı log.txt dosyasında.".into(), ..Default::default() });
                return;
            };
            // Closed or replaced meanwhile: nothing to fill in.
            if let Some(d) = c.shared.view().dialog.as_mut().filter(|d| d.serial == id) {
                d.body = body;
            }
            (c.shared.changed)();
        });
    }

    pub fn ask_send(&self, title: String, route: Route) {
        self.ask(title, DialogBody::Send { route: route.clone(), preview: None }, move |c| {
            let preview = c.with_ops(|ops, store| ops.preview(store, &route)).map_err(|e| e.msg);
            DialogBody::Send { route, preview: Some(preview) }
        });
    }

    pub fn ask_sync(&self, context: String, title: String) {
        self.ask(title, DialogBody::Sync { context: context.clone(), status: None }, move |c| {
            let status = c.with_ops(|ops, store| {
                let snap = ops.snapshot(store);
                snap.context(&context).map(|x| ops.status(x))
            });
            DialogBody::Sync { context, status: Some(status.map_err(|e| e.msg)) }
        });
    }

    pub fn read(&self, title: String, context: String, account: String, record: String) {
        self.read_part(title, context, account, record, String::new(), String::new());
    }

    /// Opens a found conversation at the place that was found.
    pub fn read_at(&self, h: &Hit, words: String) {
        let words = if h.message.is_empty() { String::new() } else { words };
        self.read_part(h.title.clone(), h.context.clone(), String::new(), h.record.clone(), h.message.clone(), words);
    }

    fn read_part(&self, title: String, context: String, account: String, record: String, message: String, words: String) {
        let body = DialogBody::Read { context: context.clone(), account: account.clone(), record: record.clone(), words: words.clone(), talk: None };
        self.ask(title, body, move |c| {
            let focus = (!message.is_empty()).then_some((message.as_str(), words.as_str()));
            let talk = c.with_ops(|ops, store| ops.read(store, &context, &account, &record, focus));
            DialogBody::Read { context, account, record, words, talk: Some(talk.map(Arc::new).map_err(|e| e.msg)) }
        });
    }

    /// Fills `ModelView::search`, unless something else is searched for by then.
    pub fn search(&self, query: String, side: bool) {
        self.shared.view().search = Some(Search { query: query.clone(), hits: None });
        if query.chars().count() < 2 {
            return;
        }
        self.post(move |c| {
            let wanted = |v: &ModelView| v.search.as_ref().is_some_and(|s| s.query == query);
            if !wanted(&c.shared.view()) {
                return;
            }
            let hits = catch_unwind(AssertUnwindSafe(|| c.with_ops(|ops, store| Ok(ops.search(store, &query, side))))).unwrap_or_else(|_| {
                c.reset();
                no_desktop()
            });
            let mut v = c.shared.view();
            if wanted(&v) {
                v.search = Some(Search { query: query.clone(), hits: Some(Arc::new(hits.unwrap_or_default())) });
            }
            drop(v);
            (c.shared.changed)();
        });
    }

    /// Lets the sessions in a folder that is gone go on in another one.
    pub fn resettle(&self, title: String, old: String, new: String, accounts: Vec<String>) {
        self.act(title, accounts, Action::Folder { old, new });
    }

    pub fn ask_import(&self, file: PathBuf) {
        let name = file.file_stem().map_or(String::new(), |n| clean(&n.to_string_lossy(), 200));
        self.ask(name, DialogBody::Import { file: file.clone(), incoming: None }, move |c| {
            let incoming = c.with_ops(|ops, store| ops.inspect(store, &file));
            DialogBody::Import { file, incoming: Some(incoming.map_err(|e| e.msg)) }
        });
    }

    pub fn import(&self, file: PathBuf, title: String, account: String, cwd: String) {
        self.act(title, vec![account.clone()], Action::Import { file, account, cwd });
    }

    /// Saves a conversation as a file, to bring it in on another computer.
    pub fn export(&self, context: String, account: String, record: String, dest: PathBuf) {
        self.command(move |c| match c.with_ops(|ops, store| ops.export(store, &context, &account, &record, &dest)) {
            Ok(()) => Toast {
                hint: "Öbür bilgisayarda: Menü, “Dosyadan oturum al…”. İçinde konuşmada geçen her şey var; şifre de olabilir. Proje dosyaların içinde değil.".into(),
                ..done(format!("Kaydedildi: {}", dest.file_name().unwrap_or_default().to_string_lossy()))
            },
            Err(e) => failed(e),
        });
    }

    pub fn close_dialog(&self) {
        self.shared.view().dialog = None;
    }

    /// Runs what the open dialog asked for.
    pub fn confirm_dialog(&self) {
        let Some(d) = self.shared.view().dialog.take() else { return };
        match d.body {
            DialogBody::Send { route, preview: Some(Ok(preview)) } => {
                self.act(d.title, vec![route.to.clone()], Action::Send { route, preview });
            }
            DialogBody::Sync { context, status: Some(Ok(shown)) } => {
                let accounts = shown.stale().map(|r| r.account_id.clone()).collect();
                self.act(d.title, accounts, Action::Sync { context, shown });
            }
            DialogBody::Conflict { op_id } => self.undo(op_id, true),
            _ => {}
        }
    }

    pub fn recover(&self, id: String, title: String, account: String) {
        self.act(title, vec![account.clone()], Action::Recover { id, account });
    }

    pub fn rename_session(&self, context: String, record: String, name: String, accounts: Vec<String>) {
        let q = Queued { serial: serial(), title: name.clone(), accounts, action: Action::Rename { context, record, name } };
        self.command(move |c| {
            // An earlier name that still waits must not replace this one later.
            c.shared.view().queue.retain(|o| !o.repeats(&q));
            c.run_or_queue(q, true)
        });
    }

    /// Moves lost conversations to the Recycle Bin.
    pub fn discard(&self, ids: Vec<String>) {
        self.command(move |c| c.discard(&ids).unwrap_or_else(failed));
    }

    fn act(&self, title: String, accounts: Vec<String>, action: Action) {
        let q = Queued { serial: serial(), title, accounts, action };
        self.command(move |c| c.run_or_queue(q, true));
    }

    pub fn cancel_queued(&self, serial: u64) {
        self.shared.view().queue.retain(|q| q.serial != serial);
    }

    pub fn undo(&self, op_id: String, force: bool) {
        self.command(move |c| match c.undo(&op_id, force) {
            Ok(t) => t,
            Err(TransferError { code: Code::UndoConflict, op: Some((op_id, title)), .. }) => {
                let body = DialogBody::Conflict { op_id };
                c.shared.view().dialog = Some(Dialog { serial: serial(), title, body });
                Toast::default()
            }
            Err(e) => failed(e),
        });
    }
}

fn failed(e: TransferError) -> Toast {
    log::error(format!("Aktarım: {}", e.msg));
    // A write that stopped halfway can be taken back.
    let undo_id = if e.code == Code::WriteFailed { e.op.map_or(String::new(), |(id, _)| id) } else { String::new() };
    Toast { text: e.msg, undo_id, ..Default::default() }
}

/// Everything the background thread owns.
struct Core {
    shared: Arc<Shared>,
    settings: SharedSettings,
    reopen: ReopenWatch,
    svc: ProfileService,
    tstore: TransferStore,
    tops: Option<TransferOps>,
    /// When the transfer tabs were left; the parsed conversations are freed some time later.
    idle_since: Option<Instant>,
    projects_root: PathBuf,
    /// Earlier states of conversations that an imported file continued.
    backups: PathBuf,
    last_snap: Option<Snapshot>,
    last_transfer: Option<Instant>,
    last_sighting: Option<Instant>,
    last_limits: Option<Instant>,
    sightings: SightingLog,
    limit_scanner: LimitScanner,
    usage: UsageReader,
    limit_sessions: crate::core::transfer::sessions::SessionScanner,
}

fn due(t: &mut Option<Instant>, secs: u64) -> bool {
    let due = t.is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
    if due {
        *t = Some(Instant::now());
    }
    due
}

/// The Node tool's data folder, if it sits next to this exe (not further up, where someone
/// else might have put one); its backups stay undoable after the move.
fn legacy_transfer_dir(exe_dir: &Path) -> Option<PathBuf> {
    ["Bağlam Aktarımı", "aktarım"].map(|n| exe_dir.join(n).join("data")).into_iter().find(|d| d.join("state.json").is_file())
}

impl Core {
    fn open(app_dir: &Path, exe_dir: &Path, settings: SharedSettings, shared: Arc<Shared>) -> Result<Core, String> {
        let env = ServiceEnv::real(app_dir).ok_or("Windows kullanıcı klasörleri bulunamadı.")?;
        let projects_root = env.home.join(".claude").join("projects");
        let (mut store, warning) = ProfileStore::load(app_dir.join("profiles.json"));
        shared.view().store_warning = warning.unwrap_or_default();
        let tdir = app_dir.join("aktarim");
        if let Some(d) = legacy_transfer_dir(exe_dir) {
            import_legacy(&d, &tdir);
        }
        let mut tstore = TransferStore::open(&tdir);
        // Account names live with the profiles; take over the Node tool's ones.
        let old_names: Vec<_> = tstore.take_legacy_names().into_iter().filter(|(acc, _)| store.account_name(acc).is_empty()).collect();
        if !old_names.is_empty() {
            old_names.iter().for_each(|(acc, name)| store.set_account_name(acc, &tidy(name)));
            let _ = store.save();
        }
        Ok(Core {
            shared,
            settings,
            reopen: ReopenWatch::default(),
            svc: ProfileService::new(store, env),
            tstore,
            tops: None,
            idle_since: None,
            projects_root,
            backups: tdir.join("konusma-yedekleri"),
            last_snap: None,
            last_transfer: None,
            last_sighting: None,
            last_limits: None,
            sightings: SightingLog::open(app_dir.join("oturumlar.json")),
            limit_scanner: LimitScanner::default(),
            usage: UsageReader::default(),
            limit_sessions: Default::default(),
        })
    }

    /// One failing step must not end the thread every later step depends on.
    fn guarded(&mut self, f: impl FnOnce(&mut Core)) {
        if catch_unwind(AssertUnwindSafe(|| f(self))).is_err() {
            self.reset();
        }
    }

    /// Drops everything cached that a panic may have left half updated.
    fn reset(&mut self) {
        log::error("Beklenmeyen hata; durum yeniden okunuyor.");
        self.tops = None;
        self.last_snap = None;
        self.limit_scanner = LimitScanner::default();
        self.limit_sessions = Default::default();
    }

    fn toast(&self, mut t: Toast) {
        if !t.text.is_empty() {
            t.serial = serial();
            self.shared.view().toast = Some(t);
        }
        (self.shared.changed)();
    }

    /// True if something visible changed.
    fn publish(&mut self, s: Snapshot) -> bool {
        if self.last_snap.as_ref() == Some(&s) {
            return false;
        }
        self.last_snap = Some(s.clone());
        let mut v = self.shared.view();
        v.snap = Arc::new(s);
        v.loaded = true;
        true
    }

    fn poll(&mut self) {
        let changed = self.publish(self.svc.snapshot());
        // Which account runs which conversation, to know later who hit a limit; then the
        // limits themselves: a refusal or a reset shows up within 30 s.
        if due(&mut self.last_sighting, 10) {
            let mut live = list_code_sessions();
            live.iter_mut().for_each(|c| c.account_id = account_of(&c.data_dir));
            live.retain(|c| !c.account_id.is_empty());
            self.sightings.observe(&live, now_ms());
        }
        let limits = due(&mut self.last_limits, 30) && self.refresh_limits();
        self.run_queue(); // before a window opens and locks its account again
        self.reopen_closed();
        if self.idle_since.is_some_and(|t| t.elapsed() >= KEEP_IDLE) {
            (self.tops, self.idle_since) = (None, None);
        }
        let active = self.shared.transfer_active.load(Ordering::Relaxed);
        let transfer = active && (changed || self.last_transfer.is_none_or(|t| t.elapsed() >= Duration::from_secs(8)));
        if transfer {
            self.rebuild_transfer();
        }
        if changed || limits || transfer {
            (self.shared.changed)();
        }
    }

    fn reopen_closed(&mut self) {
        let Some(s) = &self.last_snap else { return };
        let due = self.reopen.tick(s, now_ms());
        if !self.settings.get().reopen_after_update {
            self.reopen.forget();
            return;
        }
        for id in due {
            match self.svc.reopen(&id) {
                Ok((text, _)) => self.toast(done(text)),
                Err(e) => log::error(format!("Güncellemeden sonra açılamadı: {id}: {e}")),
            }
        }
    }

    fn refresh_limits(&mut self) -> bool {
        let now = now_ms();
        let mut m = LimitMap::new();
        if let Some(main) = self.svc.main_dir() {
            let events = self.limit_scanner.scan(&self.projects_root, now);
            if events.iter().any(|e| matches!(e.kind, EventKind::Refusal { resets_ms, .. } if resets_ms > now)) {
                let accounts = self.limit_sessions.scan(&main.join("claude-code-sessions"), &Default::default());
                m = attribute_limits(&events, self.sightings.all(), &session_refs(&accounts), now);
            }
        }
        let windows = self.last_snap.iter().flat_map(|s| &s.profiles).map(|p| (p.data_dir.as_path(), p.account_id.as_str()));
        let usage = self.usage.read(windows, now);
        let mut v = self.shared.view();
        let changed = *v.limits != m || *v.usage != usage;
        if changed {
            (v.limits, v.usage) = (Arc::new(m), Arc::new(usage));
        }
        changed
    }

    // --- transfer ---

    /// Runs `f` with the transfer engine for the current data folder.
    fn with_ops<T>(&mut self, f: impl FnOnce(&mut TransferOps, &TransferStore) -> Res<T>) -> Res<T> {
        self.ready()?;
        match &mut self.tops {
            Some(ops) => f(ops, &self.tstore),
            None => no_desktop(),
        }
    }

    fn ready(&mut self) -> Res<()> {
        let Some(main) = self.svc.main_dir() else { return no_desktop() };
        let sessions_root = main.join("claude-code-sessions");
        if !self.tops.as_ref().is_some_and(|t| same_path(&t.paths.sessions_root, &sessions_root)) {
            self.tops = Some(TransferOps::new(TransferPaths { sessions_root, projects_root: self.projects_root.clone() }));
        }
        Ok(())
    }

    /// What was written, if anything, and the accounts still to be written.
    fn run(&mut self, q: &Queued) -> Res<(Option<Toast>, Vec<String>)> {
        self.ready()?;
        let in_use = if matches!(q.action, Action::Import { .. }) { self.running_conversations() } else { HashSet::new() };
        let Some(ops) = &mut self.tops else { return no_desktop() };
        let svc = &self.svc;
        let label = |id: &str| svc.account_label(id);
        // Asked again at the moment of writing, never from a cached state.
        let free = |account: &str| guard(svc.snapshot().open_windows())(account);
        let title = &q.title;
        let mut locked = Vec::new();
        let t = match &q.action {
            Action::Send { route, preview } => {
                let r = ops.send(&mut self.tstore, &label, route, &preview.hidden, &free)?;
                let to = label(&route.to);
                Some(match (r.mode, r.op) {
                    (Mode::TargetAhead, _) => done(format!("“{to}” hesabındaki kopya zaten daha ileride; değiştirilmedi.")),
                    (_, None) => done("İki hesapta zaten aynı."),
                    (mode, Some(op)) => Toast {
                        hint: format!("Bağlam, {to} hesabıyla açılan pencerede görünür."),
                        undo_id: op.id,
                        ..done(format!("“{title}” → {to}{}", if mode == Mode::Copy { " aktarıldı." } else { " güncellendi." }))
                    },
                })
            }
            Action::Sync { context, shown } => {
                let r = ops.refresh(&mut self.tstore, &label, context, Some(shown), &free)?;
                locked = r.locked;
                match r.op {
                    Some(op) => Some(Toast { undo_id: op.id, ..done(format!("“{title}” güncel sürüme senkronize edildi.")) }),
                    None if locked.is_empty() => Some(done("Zaten güncel.")),
                    None => None,
                }
            }
            Action::Rename { context, record, name } => {
                let r = ops.rename(&mut self.tstore, context, record, name, &q.accounts, &free)?;
                locked = r.locked;
                match r.op {
                    Some(op) => Some(Toast { undo_id: op.id, ..done(format!("Oturumun adı “{name}” oldu.")) }),
                    None if locked.is_empty() => Some(done("Adı zaten böyle.")),
                    None => None,
                }
            }
            Action::Recover { id, account } => {
                let op = ops.recover(&mut self.tstore, &label, id, account, &free)?;
                Some(Toast { undo_id: op.id, ..done(format!("“{title}” {} hesabının listesine eklendi.", label(account))) })
            }
            Action::Folder { old, new } => {
                let r = ops.resettle(&mut self.tstore, old, new, &q.accounts, &free)?;
                locked = r.locked;
                r.op.map(|op| Toast { undo_id: op.id, ..done(format!("{} oturum artık yeni klasöründe devam edecek.", r.changed)) })
            }
            Action::Import { file, account, cwd } => {
                let r = ops.import(&mut self.tstore, &label, file, account, cwd, &in_use, &self.backups, &free)?;
                let (title, to) = (r.title, label(account));
                let text = match r.arrival {
                    Arrival::Newer => format!("“{title}” kaldığı yerden güncellendi."),
                    Arrival::Known if r.op.is_none() => format!("“{title}” {to} hesabında zaten güncel."),
                    Arrival::Split => format!("“{title}” {to} hesabına ayrı bir dal olarak eklendi."),
                    _ => format!("“{title}” {to} hesabına eklendi."),
                };
                Some(Toast { undo_id: r.op.map_or(String::new(), |o| o.id), ..done(text) })
            }
        };
        if let Some(t) = t.as_ref().filter(|t| !t.undo_id.is_empty()) {
            log::info(format!("Aktarım yapıldı: {}", t.undo_id));
        }
        Ok((t, locked))
    }

    /// `fresh`: just confirmed, so say that it waits; not when it was waiting already.
    fn run_or_queue(&mut self, mut q: Queued, fresh: bool) -> Toast {
        let (t, waiting) = match self.run(&q) {
            Ok((t, locked)) if locked.is_empty() => return t.unwrap_or_default(),
            Ok(r) => r,
            Err(e) if e.code == Code::DesktopLocked => (None, q.accounts.clone()),
            Err(e) => return failed(e),
        };
        let mut t = match t {
            None if !fresh => Toast::default(),
            t => t.unwrap_or_else(|| done(format!("“{}” sıraya alındı.", q.title))),
        };
        let names: Vec<String> = waiting.iter().map(|a| self.svc.account_label(a)).collect();
        t.hint = format!("{} şu an açık bir pencerede. O pencere tamamen kapanınca kendiliğinden uygulanacak.", names.join(", "));
        q.accounts = waiting;
        let mut v = self.shared.view();
        v.queue.retain(|o| !o.repeats(&q));
        v.queue.push(q);
        t
    }

    fn run_queue(&mut self) {
        let queue = self.shared.view().queue.clone();
        if queue.is_empty() {
            return;
        }
        let open = self.svc.snapshot().open_windows();
        // A sync goes ahead as soon as one of its accounts is free; the rest keeps waiting.
        for q in queue.into_iter().filter(|q| q.accounts.iter().any(|a| account_lock(&open, a).is_none())) {
            // Taken off first, so a step that fails isn't tried forever; and only if it is
            // still there, as the user may have cancelled it a moment ago.
            {
                let mut v = self.shared.view();
                let Some(i) = v.queue.iter().position(|o| o.serial == q.serial) else { continue };
                v.queue.remove(i);
            }
            let t = self.run_or_queue(q, false);
            if self.shared.transfer_active.load(Ordering::Relaxed) {
                self.rebuild_transfer();
            }
            self.toast(t);
        }
    }

    fn running_conversations(&self) -> HashSet<String> {
        let mut ids: HashSet<String> = running_session_ids(&self.projects_root.with_file_name("sessions")).into_iter().collect();
        ids.extend(list_code_sessions().into_iter().map(|c| c.session_id));
        ids
    }

    fn discard(&mut self, ids: &[String]) -> Res<Toast> {
        let mut in_use = self.running_conversations();
        // A window whose list isn't joined to the main one shows conversations of its own.
        for p in self.svc.store.profiles() {
            for a in self.limit_sessions.scan(&p.data_dir.join("claude-code-sessions"), &Default::default()) {
                in_use.extend(a.records().flat_map(Record::chain).map(String::from));
            }
        }
        let r = self.with_ops(|ops, store| ops.discard(store, ids, &in_use, &crate::platform::shell::recycle))?;
        log::info(format!("Kayıp konuşma silindi: {}, kullanımda: {}", r.deleted, r.in_use));
        let left = if r.in_use > 0 { format!("{} konuşma bir pencerede kullanıldığı için bırakıldı.", r.in_use) } else { String::new() };
        if r.deleted == 0 {
            return Ok(Toast { text: if left.is_empty() { "Silinecek konuşma kalmamış.".into() } else { left }, ..Default::default() });
        }
        Ok(Toast { hint: format!("Geri istersen “Silinenler”e bas. {left}").trim_end().into(), ..done(format!("{} konuşma silindi.", r.deleted)) })
    }

    fn undo(&mut self, op_id: &str, force: bool) -> Res<Toast> {
        self.ready()?;
        let Some(ops) = &mut self.tops else { return no_desktop() };
        let svc = &self.svc;
        let free = |account: &str| guard(svc.snapshot().open_windows())(account);
        let op = ops.undo(&mut self.tstore, &|id| svc.account_label(id), op_id, force, &free)?;
        log::info(format!("Aktarım geri alındı: {}", op.id));
        Ok(done(format!("Geri alındı: {}", op.desc)))
    }

    fn rebuild_transfer(&mut self) {
        self.last_transfer = Some(Instant::now());
        let mut ts = TransferState { loaded: true, notice: self.tstore.warning.clone().unwrap_or_default(), ..Default::default() };
        let windows = self.last_snap.as_ref().map(Snapshot::open_windows).unwrap_or_default();
        let read = self.with_ops(|ops, store| {
            let snap = ops.snapshot(store);
            let status: Vec<ContextStatus> = snap.contexts.iter().map(|c| ops.status(c)).collect();
            let orphans = ops.orphans(&snap);
            let moved = moved(&snap);
            Ok((snap, status, orphans, moved, ops.last_op(store)))
        });
        match read {
            Err(e) => {
                log::error(format!("Aktarım durumu okunamadı: {}", e.msg));
                ts.error = e.msg;
            }
            Ok((snap, status, orphans, moved, last_op)) => {
                (ts.orphans, ts.moved, ts.last_op) = (orphans, moved, last_op);
                for a in &snap.accounts {
                    let no_org = a.active_org_id.is_empty();
                    ts.accounts.push(TransferAccount {
                        id: a.id.clone(),
                        name: self.svc.store.account_name(&a.id).into(),
                        label: self.svc.account_label(&a.id),
                        open: windows.iter().any(|w| w.account_id == a.id),
                        lock: if no_org { NO_ORG.into() } else { account_lock(&windows, &a.id).unwrap_or_default() },
                        no_org,
                    });
                }
                let shown_org = |acc: &str| snap.accounts.iter().find(|a| a.id == acc).map_or("", |a| &a.active_org_id);
                for (c, st) in snap.contexts.iter().zip(&status) {
                    let title_of = |r: &Record| clean(if r.str("title").is_empty() { &c.title } else { r.str("title") }, 200);
                    let mut side = true;
                    let mut copies = Vec::new();
                    for (acc, key) in &st.primary_keys {
                        let (Some(r), Some(rs)) = (c.record(key), st.get(key)) else { continue };
                        side &= is_side_session(r);
                        copies.push(TransferCopy {
                            key: r.key.clone(),
                            cli_id: r.cli_id().to_string(),
                            account_id: acc.clone(),
                            title: title_of(r),
                            status: rs.status,
                            behind: rs.behind_count,
                            last_activity: r.num("lastActivityAt").max(rs.last_ts as f64),
                            archived: r.field("isArchived").and_then(|v| v.as_bool()).unwrap_or(false),
                            other_org: r.org_id != shown_org(acc),
                        });
                    }
                    let mut branches = Vec::new();
                    for rs in st.records.iter().filter(|r| r.status == Status::Sibling && r.extra_count > 0) {
                        let Some(r) = c.record(&rs.key).filter(|r| !is_side_session(r) && r.org_id == shown_org(&r.account_id)) else { continue };
                        let twins = c.records.iter().filter(|x| x.cli_id() == r.cli_id() && x.org_id == shown_org(&x.account_id));
                        branches.push(TransferBranch {
                            key: r.key.clone(),
                            account_id: r.account_id.clone(),
                            title: title_of(r),
                            last_activity: r.num("lastActivityAt").max(rs.last_ts as f64),
                            own_messages: rs.extra_count,
                            also_in: twins.map(|x| x.account_id.clone()).filter(|a| *a != r.account_id).collect(),
                        });
                    }
                    ts.contexts.push(TransferContext {
                        id: c.id.clone(),
                        title: c.title.clone(),
                        cwd: clean(&c.cwd, 400),
                        leader_account: st.leader_account_id.clone(),
                        last_activity: copies.iter().map(|c| c.last_activity).fold(0.0, f64::max),
                        side,
                        copies,
                        branches,
                    });
                }
            }
        }
        self.shared.view().transfer = Arc::new(ts);
    }
}

fn no_desktop<T>() -> Res<T> {
    err(Code::NoDesktop, "Claude Desktop'ın veri klasörü bulunamadı.")
}
