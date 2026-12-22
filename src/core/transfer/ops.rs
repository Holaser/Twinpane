//! Write operations: send a context to another account (a copy, or an update of the copy
//! there), sync stale copies to the newest one, recover a conversation no account lists,
//! undo. Every write is backed up first and checked against what the decision was based on.
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use super::carry::adopted_record;
use super::contexts::{Context, ContextStatus, Status, View, context_status, group_contexts, hidden_messages, prose_count, status_from, views};
use super::io::{Code, Json, Res, TransferError, err, is_uuid, random_uuid, read_opt, sha256_hex, stat_file};
use super::locks::Guard;
use super::reading::{Conversation, conversation};
use super::recover::{self, Orphan};
use super::search::Texts;
use super::sessions::{Account, Record, SessionScanner, active_org_id, is_record_name};
use super::store::{Op, OpEntry, TransferStore};
use super::transcripts::TranscriptReader;
use crate::core::fs_link::{is_reparse_point, write_file_atomic};
use crate::core::paths::{is_within, normalize};
use crate::core::text::clean;
use crate::core::time::now_ms;

pub const NO_ORG: &str = "Bu hesapta henüz hiç Claude Code oturumu açılmamış; önce Desktop'ta bu hesapla bir kez oturum başlat.";

/// Fields that describe the conversation a record points at and how far it got. Everything
/// else (id, title, connectors, permissions, settings) stays the target's own.
const TRANSCRIPT_FIELDS: [&str; 25] = [
    "cliSessionId",
    "priorCliSessionIds",
    "priorCliSessionLeftAt",
    "cliSessionIdsLeftSinceAnswer",
    "clearHistory",
    "completedTurns",
    "titleTurn",
    "lastAssistantUuid",
    "lastAssistantCliSessionId",
    "modelRepliedInCliSessionId",
    "rewindEdges",
    "transcriptModelStates",
    "transcriptCuts",
    "lastActivityAt",
    "lastTurnEdgeAt",
    "latestUserFrameAt",
    "lastTurnCutShort",
    "turnWrapUp",
    "postTurnSummary",
    "postTurnSummaryFor",
    "outsideTextSinceAnswer",
    "quoteMayBeUnreported",
    "appSpokeLast",
    "interruptedAwaitingPerson",
    "priorErrorMark",
];

/// Claude Code finds a conversation by the folder it ran in, so these travel together with
/// the conversation when the leader works in another folder.
const FOLDER_FIELDS: [&str; 4] = ["cwd", "originCwd", "folderPlace", "gitAnchorsFolderRealpath"];

/// Belong to the source account, its devices or its parent sessions; never copied.
const ACCOUNT_FIELDS: [&str; 15] = [
    "spawnedFrom",
    "forkedFromSessionId",
    "remoteMcpServersConfig",
    "connectorKeyHolders",
    "servedConnectorCalls",
    "servedLocalCalls",
    "bridgeSessionId",
    "bridgeSessionIds",
    "remoteControlUserEnabled",
    "remoteControlAutoEligible",
    "sendToProjectRemoteControlOffer",
    "startedFromEnvironmentId",
    "pinCopyId",
    "isStarred",
    "sideSessionNotes",
];

#[derive(Clone, Debug)]
pub struct TransferPaths {
    /// <Desktop data>\claude-code-sessions
    pub sessions_root: PathBuf,
    /// %USERPROFILE%\.claude\projects
    pub projects_root: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct TransferSnapshot {
    pub accounts: Vec<Account>,
    pub contexts: Vec<Context>,
}

impl TransferSnapshot {
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.accounts.iter().flat_map(|a| a.records())
    }
    pub fn context(&self, id: &str) -> Res<&Context> {
        self.contexts.iter().find(|c| c.id == id).map_or_else(|| err(Code::NotFound, "Bağlam bulunamadı."), Ok)
    }
    pub(super) fn account(&self, id: &str) -> Res<&Account> {
        self.accounts.iter().find(|a| a.id == id).map_or_else(|| err(Code::NotFound, "Hedef hesap bulunamadı."), Ok)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpSummary {
    pub id: String,
    pub desc: String,
}

impl From<&Op> for OpSummary {
    fn from(op: &Op) -> Self {
        OpSummary { id: op.id.clone(), desc: op.desc.clone() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The target account doesn't have it yet.
    Copy,
    /// The target's copy will follow the source's.
    Overwrite,
    Same,
    /// Both point at the same conversation and the target has already seen more of it.
    TargetAhead,
}

#[derive(Clone, Debug)]
pub struct SendResult {
    pub op: Option<OpSummary>,
    pub mode: Mode,
    pub record_key: String,
}

#[derive(Clone, Debug)]
pub struct Preview {
    pub mode: Mode,
    pub target_newer: bool,
    /// Written messages in the target's copy that would stop being shown there.
    pub lost_count: usize,
    /// More of them that the source account had itself and left behind by starting over.
    pub left_count: usize,
    /// All of those messages; what the user agrees to by confirming.
    pub hidden: Vec<Box<str>>,
    /// Written messages the target gains.
    pub new_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct RefreshResult {
    pub op: Option<OpSummary>,
    pub changed: usize,
    /// Accounts left out because a window is using them (then `op` may be None).
    pub locked: Vec<String>,
}

/// What Desktop itself writes when the user renames a session. The time keeps it from taking
/// an older name out of the conversation file again; it updates that file on its own.
fn with_title(rec: &Json, title: &str, now: i64) -> Json {
    let mut out = rec.clone();
    let Some(o) = out.as_object_mut() else { return out };
    let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
    let old = o.get("title").and_then(Json::as_str).unwrap_or("").trim().to_string();
    if !old.is_empty() && !same(&old, title) {
        let earlier = o.get("previousTitles").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str);
        let earlier = earlier.filter(|t| !same(t, &old) && !same(t, title)).map(String::from);
        let all: Vec<String> = std::iter::once(old.clone()).chain(earlier).take(10).collect();
        o.insert("previousTitles".into(), all.into());
    }
    o.insert("title".into(), title.into());
    o.insert("titleSource".into(), "user".into());
    o.insert("titleSetAtMs".into(), now.into());
    o.shift_remove("titleRenamedRemotely");
    out
}

pub(super) struct Write {
    pub file: PathBuf,
    /// None = delete.
    pub text: Option<String>,
    /// None = must not exist.
    pub expect: Option<String>,
}

/// Which conversation to send: a context as seen by an account (its newest copy there), or
/// one particular record of it, for an account that has several branches.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Route {
    pub context: String,
    pub from: String,
    pub to: String,
    /// Key of the record to send; "" = the account's primary copy.
    pub record: String,
}

struct Plan<'a> {
    ctx: &'a Context,
    target: &'a Account,
    src: &'a Record,
    dst: Option<&'a Record>,
    mode: Mode,
    target_newer: bool,
    /// Messages the target's copy would stop showing.
    hidden: Vec<Box<str>>,
    lost_count: usize,
    left_count: usize,
    new_count: usize,
}

/// Whether everything in `now` was agreed to.
fn agreed(now: &[Box<str>], accepted: &[Box<str>]) -> bool {
    let ok: HashSet<&str> = accepted.iter().map(|s| &**s).collect();
    now.iter().all(|m| ok.contains(&**m))
}

pub fn merge_from_leader(target: &Json, leader: &Json) -> Json {
    let mut out = target.clone();
    let (Some(o), Some(l)) = (out.as_object_mut(), leader.as_object()) else { return out };
    let mut take = |f: &str| match l.get(f) {
        Some(v) => {
            o.insert(f.into(), v.clone());
        }
        None => {
            o.shift_remove(f); // keeps the order of the rest
        }
    };
    TRANSCRIPT_FIELDS.iter().for_each(|f| take(f));
    if leader.get("cwd").is_some_and(|c| Some(c) != target.get("cwd")) {
        FOLDER_FIELDS.iter().for_each(|f| take(f));
    }
    out
}

/// A side ("btw") session; Desktop doesn't list these.
pub fn is_side_session(r: &Record) -> bool {
    r.field("spawnedFrom").and_then(|s| s.get("sideSession")).is_some_and(|s| !s.is_null() && s != &Json::Bool(false))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Discarded {
    pub deleted: usize,
    /// Left alone because a window is using them.
    pub in_use: usize,
}

pub struct TransferOps {
    pub paths: TransferPaths,
    scanner: SessionScanner,
    pub(super) transcripts: TranscriptReader,
    pub(super) texts: Texts,
    last_op_at: i64,
}

pub type Label<'a> = &'a dyn Fn(&str) -> String;

impl TransferOps {
    pub fn new(paths: TransferPaths) -> Self {
        TransferOps { paths, scanner: SessionScanner::default(), transcripts: TranscriptReader::default(), texts: Texts::default(), last_op_at: 0 }
    }

    pub fn snapshot(&mut self, store: &TransferStore) -> TransferSnapshot {
        let mut accounts = self.scanner.scan(&self.paths.sessions_root, store.written());
        for a in &mut accounts {
            a.active_org_id = active_org_id(a, store.org_override(&a.id));
        }
        self.transcripts.index(&self.paths.projects_root);
        let contexts = group_contexts(accounts.iter().flat_map(|a| a.records()), store.links());
        TransferSnapshot { accounts, contexts }
    }

    pub fn status(&mut self, ctx: &Context) -> ContextStatus {
        context_status(ctx, &mut self.transcripts)
    }

    /// Desktop conversations on this computer that no account's list shows.
    pub fn orphans(&mut self, snap: &TransferSnapshot) -> Vec<Orphan> {
        recover::find_orphans(snap.records(), &mut self.transcripts)
    }

    /// What a conversation says, for the user to read. `record` = that copy, else the primary
    /// one of `account`, else the newest; an id in no list is that of the conversation itself.
    /// `focus`: a message and the words found in it; only the part around it is given.
    pub fn read(&mut self, store: &TransferStore, id: &str, account: &str, record: &str, focus: Option<(&str, &str)>) -> Res<Conversation> {
        let snap = self.snapshot(store);
        let gone = || TransferError { code: Code::TranscriptMissing, msg: "Konuşma dosyası bulunamadı ya da şu an okunamıyor.".into(), op: None };
        let Ok(ctx) = snap.context(id) else {
            let t = self.transcripts.load(id).ok_or_else(gone)?;
            let full = self.transcripts.full_texts(id).map_err(|_| gone())?;
            return Ok(conversation(t.messages.iter(), &full, focus));
        };
        let all = views(ctx, &mut self.transcripts);
        let st = status_from(&all);
        let key = if record.is_empty() { st.primary_keys.get(account).unwrap_or(&st.leader_key).as_str() } else { record };
        let v = all.iter().find(|v| v.r.key == key && v.t.is_some()).ok_or_else(gone)?;
        let full = self.transcripts.full_texts(v.r.cli_id()).map_err(|_| gone())?;
        Ok(conversation(v.messages(), &full, focus))
    }

    fn plan<'a>(&mut self, snap: &'a TransferSnapshot, r: &Route) -> Res<Plan<'a>> {
        if r.from == r.to {
            return err(Code::BadRequest, "Kaynak ve hedef hesap aynı olamaz.");
        }
        let ctx = snap.context(&r.context)?;
        let target = snap.account(&r.to)?;
        let all = views(ctx, &mut self.transcripts);
        let st = status_from(&all);
        let primary = |account: &str| st.primary_keys.get(account).and_then(|k| all.iter().find(|v| &v.r.key == k));
        let src = if r.record.is_empty() { primary(&r.from) } else { all.iter().find(|v| v.r.key == r.record && v.r.account_id == r.from) };
        let Some(src) = src else { return err(Code::NotFound, "Bu bağlam kaynak hesapta yok.") };
        if src.r.cli_id().is_empty() {
            return err(Code::TranscriptMissing, "Bu bağlam kaynak hesapta /clear ile temizlenmiş; aktarılacak konuşma yok.");
        }
        if src.t.is_none() {
            let why = if src.unreadable { "şu an okunamadı; biraz sonra tekrar dene" } else { "bulunamadı; aktarılsaydı Desktop boş bir oturum açardı" };
            return err(Code::TranscriptMissing, format!("Kaynak bağlamın konuşma dosyası {why}."));
        }
        // Only the org folder Desktop shows now counts. The copy that follows the same
        // conversation is the one to update; a branch never replaces another one.
        let there: Vec<&View> = all.iter().filter(|v| v.r.account_id == r.to && v.r.org_id == target.active_org_id).collect();
        let twin = there.iter().copied().filter(|v| v.r.cli_id() == src.r.cli_id()).max_by(|a, b| a.r.mtime_ms.total_cmp(&b.r.mtime_ms));
        let dst = twin.or_else(|| {
            let main = primary(&r.to).filter(|p| there.iter().any(|t| t.r.key == p.r.key));
            main.or_else(|| there.iter().copied().max_by_key(|v| v.last_ts)).filter(|_| r.record.is_empty())
        });
        let mut p = Plan { ctx, target, src: src.r, dst: dst.map(|d| d.r), mode: Mode::Copy, target_newer: false, hidden: Vec::new(), lost_count: 0, left_count: 0, new_count: 0 };
        let Some(d) = dst else {
            return if target.active_org_id.is_empty() { err(Code::NoOrg, NO_ORG) } else { Ok(p) };
        };
        if d.unreadable {
            return err(Code::TranscriptMissing, "Hedefteki kopyanın konuşma dosyası şu an okunamadı; ne kaybolacağı bilinmediği için yazılmadı. Biraz sonra tekrar dene.");
        }
        let (lost, new) = (hidden_messages(d, src), src.beyond(d).collect::<Vec<_>>());
        p.mode = match twin {
            Some(_) if lost.own.is_empty() && new.is_empty() => Mode::Same,
            Some(_) if new.is_empty() => Mode::TargetAhead,
            _ => Mode::Overwrite,
        };
        if p.mode == Mode::Overwrite {
            p.target_newer = d.last_ts > src.last_ts;
            p.hidden = lost.ids();
            (p.lost_count, p.left_count) = (prose_count(lost.own), prose_count(lost.left));
            p.new_count = prose_count(new);
        }
        Ok(p)
    }

    pub fn preview(&mut self, store: &TransferStore, route: &Route) -> Res<Preview> {
        let snap = self.snapshot(store);
        let p = self.plan(&snap, route)?;
        Ok(Preview { mode: p.mode, target_newer: p.target_newer, lost_count: p.lost_count, left_count: p.left_count, hidden: p.hidden, new_count: p.new_count })
    }

    /// `accepted`: the messages the user agreed to hide in the target account. If any other
    /// would be hidden by now, nothing is written.
    pub fn send(&mut self, store: &mut TransferStore, label: Label, route: &Route, accepted: &[Box<str>], guard: &Guard) -> Res<SendResult> {
        let (from, to) = (&route.from, &route.to);
        let snap = self.snapshot(store);
        let p = self.plan(&snap, route)?;
        if matches!(p.mode, Mode::Same | Mode::TargetAhead) {
            return Ok(SendResult { op: None, mode: p.mode, record_key: String::new() });
        }
        guard(to)?;
        if !agreed(&p.hidden, accepted) {
            return err(Code::Diverged, "Hedef hesapta bu arada yeni mesajlar oluşmuş; hiçbir şey yazılmadı. Aktarımı yeniden onaylaman gerekiyor.");
        }
        let route = format!("“{}” {} → {}", p.ctx.title, label(from), label(to));
        let src = p.src.data.as_deref().unwrap_or(&Json::Null);
        if let Some(d) = p.dst {
            let mut rec = merge_from_leader(d.data.as_deref().unwrap_or(&Json::Null), src);
            // Asked for by name, so it must turn up in the list.
            if let Some(a) = rec.get_mut("isArchived") {
                *a = false.into();
            }
            let w = Write { file: d.file.clone(), text: Some(rec.to_string()), expect: d.hash.clone() };
            let op = self.commit(store, "send", format!("{route} güncellendi"), vec![w])?;
            return Ok(SendResult { op: Some(op), mode: p.mode, record_key: d.key.clone() });
        }

        let mut rec = src.clone();
        let Some(o) = rec.as_object_mut() else { return err(Code::UnknownFormat, "Kaynak kaydın biçimi tanınmıyor; hiçbir şey değiştirilmedi.") };
        // Dropping `spawnedFrom` lets a side session arrive as an ordinary, listed one.
        ACCOUNT_FIELDS.iter().for_each(|f| {
            o.shift_remove(*f);
        });
        o.insert("isArchived".into(), false.into());
        let (key, op) = self.create_record(store, p.target, rec, "send", format!("{route} aktarıldı"))?;
        store.add_link(&p.src.key, &key)?;
        Ok(SendResult { op: Some(op), mode: Mode::Copy, record_key: key })
    }

    /// Writes `rec` as a new session of `target`, with a new id and that account's own connectors.
    pub(super) fn create_record(&mut self, store: &mut TransferStore, target: &Account, mut rec: Json, kind: &str, desc: String) -> Res<(String, OpSummary)> {
        if !is_uuid(&target.id) || !is_uuid(&target.active_org_id) {
            return err(Code::NoOrg, NO_ORG);
        }
        let id = format!("local_{}", random_uuid());
        let own = target
            .records()
            .filter(|r| r.known && r.field("remoteMcpServersConfig").is_some_and(|c| !c.is_null()))
            .max_by(|a, b| a.num("lastActivityAt").total_cmp(&b.num("lastActivityAt")));
        if let Some(o) = rec.as_object_mut() {
            o.insert("sessionId".into(), id.clone().into());
            if let Some(c) = own.and_then(|r| r.field("remoteMcpServersConfig")) {
                o.insert("remoteMcpServersConfig".into(), c.clone());
            }
        }
        let name = format!("{id}.json");
        let file = self.paths.sessions_root.join(&target.id).join(&target.active_org_id).join(&name);
        let op = self.commit(store, kind, desc, vec![Write { file, text: Some(rec.to_string()), expect: None }])?;
        Ok((format!("{}/{}/{name}", target.id, target.active_org_id), op))
    }

    /// Points every stale copy at the newest one. Copies in accounts a window is using are
    /// left out and reported.
    ///
    /// `confirmed`: what the user was shown. The newest copy must still be the same one, only
    /// copies that were listed are written, and only messages that were counted are hidden;
    /// otherwise nothing is written. None: not asked, so nothing may be hidden at all.
    pub fn refresh(&mut self, store: &mut TransferStore, label: Label, context: &str, confirmed: Option<&ContextStatus>, guard: &Guard) -> Res<RefreshResult> {
        let snap = self.snapshot(store);
        let ctx = snap.context(context)?;
        let st = self.status(ctx);
        let mut stale: Vec<_> = st.stale().collect();
        if let Some(c) = confirmed {
            // (A copy just brought up to date may rank first now; the content is the same.)
            let same = st.leader_key == c.leader_key || st.get(&c.leader_key).is_some_and(|r| r.status == Status::Current);
            if !same && !stale.is_empty() {
                return err(Code::Diverged, "En güncel kopya bu arada değişmiş; hiçbir şey yazılmadı. Güncellik durumuna bakıp yeniden onayla.");
            }
            stale.retain(|s| c.stale().any(|r| r.key == s.key));
        }
        if stale.iter().any(|r| r.status == Status::Unknown) {
            return err(Code::LeaderUnreadable, "Bir kopyanın konuşma dosyası okunamadı; hiçbir şey değiştirilmedi. Biraz sonra tekrar dene.");
        }
        let mut out = RefreshResult::default();
        let mut free = Vec::new();
        for r in stale {
            match guard(&r.account_id) {
                Ok(()) => free.push(r),
                Err(e) if e.code == Code::DesktopLocked => out.locked.push(r.account_id.clone()),
                Err(e) => return Err(e),
            }
        }
        if free.is_empty() {
            return Ok(out);
        }
        let stale = free;
        let accepted = |key: &str| confirmed.and_then(|c| c.get(key)).map_or(&[][..], |r| &r.hidden);
        if stale.iter().any(|r| !agreed(&r.hidden, accepted(&r.key))) {
            return err(Code::Diverged, "Bazı hesaplarda bu arada görünmez olacak yeni mesajlar oluşmuş; hiçbir şey yazılmadı. Yeniden onaylaman gerekiyor.");
        }
        let Some(leader) = ctx.record(&st.leader_key).and_then(|r| r.data.as_deref()) else {
            return err(Code::NotFound, "Bağlam bulunamadı.");
        };
        let mut names: Vec<String> = Vec::new();
        let mut writes = Vec::new();
        for s in stale {
            let Some(r) = ctx.record(&s.key) else { continue };
            let text = merge_from_leader(r.data.as_deref().unwrap_or(&Json::Null), leader).to_string();
            writes.push(Write { file: r.file.clone(), text: Some(text), expect: r.hash.clone() });
            let n = label(&s.account_id);
            if !names.contains(&n) {
                names.push(n);
            }
        }
        out.changed = writes.len();
        out.op = Some(self.commit(store, "refresh", format!("“{}” güncele senkronize edildi ({})", ctx.title, names.join(", ")), writes)?);
        Ok(out)
    }

    /// Names a context in `accounts`: each one's primary copy or, with `record`, every copy of
    /// that very conversation. Accounts a window is using are left out and reported.
    #[allow(clippy::too_many_arguments)]
    pub fn rename(&mut self, store: &mut TransferStore, context: &str, record: &str, title: &str, accounts: &[String], guard: &Guard) -> Res<RefreshResult> {
        let title = clean(title, 200);
        if title.is_empty() {
            return err(Code::BadRequest, "Ad boş olamaz.");
        }
        let snap = self.snapshot(store);
        let ctx = snap.context(context)?;
        let keys: Vec<String> = if record.is_empty() {
            self.status(ctx).primary_keys.into_values().collect()
        } else {
            let Some(r) = ctx.record(record) else { return err(Code::NotFound, "Oturum bulunamadı; listeyi yenileyip tekrar dene.") };
            ctx.records.iter().filter(|x| x.cli_id() == r.cli_id()).map(|x| x.key.clone()).collect()
        };
        let mut out = RefreshResult::default();
        let mut writes = Vec::new();
        for r in keys.iter().filter_map(|k| ctx.record(k)).filter(|r| r.known && accounts.contains(&r.account_id) && r.str("title") != title) {
            match guard(&r.account_id) {
                Ok(()) => {
                    let text = with_title(r.data.as_deref().unwrap_or(&Json::Null), &title, now_ms()).to_string();
                    writes.push(Write { file: r.file.clone(), text: Some(text), expect: r.hash.clone() });
                }
                Err(e) if e.code == Code::DesktopLocked => {
                    if !out.locked.contains(&r.account_id) {
                        out.locked.push(r.account_id.clone());
                    }
                }
                Err(e) => return Err(e),
            }
        }
        out.changed = writes.len();
        if !writes.is_empty() {
            out.op = Some(self.commit(store, "rename", format!("“{}” adı “{title}” yapıldı", ctx.title), writes)?);
        }
        Ok(out)
    }

    /// Lists a conversation no account shows in `account` again.
    pub fn recover(&mut self, store: &mut TransferStore, label: Label, id: &str, account: &str, guard: &Guard) -> Res<OpSummary> {
        let snap = self.snapshot(store);
        let target = snap.account(account)?;
        let Some(o) = self.orphans(&snap).into_iter().find(|o| o.id == id) else {
            return err(Code::NotFound, "Bu konuşma artık listede yok; zaten bir hesaba eklenmiş olabilir.");
        };
        guard(account)?;
        let rec = adopted_record(&o.id, &o.cwd, &o.title, &o.model, o.first_ts, o.last_ts);
        let desc = format!("“{}” {} hesabının listesine eklendi", o.title, label(account));
        let (key, op) = self.create_record(store, target, rec, "recover", desc)?;
        // A branch of a listed conversation joins it, in this app's own link list only.
        if let Some(r) = snap.records().find(|r| r.known && r.chain().iter().any(|c| o.related.iter().any(|x| x == c))) {
            store.add_link(&r.key, &key)?;
        }
        Ok(op)
    }

    /// Hands the files of unlisted conversations to `trash` (the Recycle Bin): each one's own
    /// file, its older stretches, and the folder Claude Code keeps beside them. Any that got
    /// listed meanwhile is left alone, as is any in `in_use`.
    pub fn discard(&mut self, store: &TransferStore, ids: &[String], in_use: &HashSet<String>, trash: &dyn Fn(&[PathBuf]) -> Result<(), String>) -> Res<Discarded> {
        let snap = self.snapshot(store);
        // Without every record it is unknown what is listed; a listed conversation could look lost.
        if snap.records().next().is_none() || snap.records().any(|r| r.data.is_none()) {
            return err(Code::UnknownFormat, "Hesapların listeleri tam okunamadı; hiçbir şey silinmedi. Biraz sonra tekrar dene.");
        }
        let mut out = Discarded::default();
        let mut gone: Vec<String> = Vec::new();
        for o in self.orphans(&snap).into_iter().filter(|o| ids.contains(&o.id)) {
            let all: Vec<String> = std::iter::once(o.id).chain(o.parts).collect();
            if all.iter().any(|id| in_use.contains(id)) {
                out.in_use += 1;
            } else {
                out.deleted += 1;
                gone.extend(all);
            }
        }
        let mut files = Vec::new();
        for d in std::fs::read_dir(&self.paths.projects_root).into_iter().flatten().flatten() {
            for id in &gone {
                let (file, folder) = (d.path().join(format!("{id}.jsonl")), d.path().join(id));
                files.extend(Some(file).filter(|f| f.is_file()));
                files.extend(Some(folder).filter(|f| f.is_dir() && !is_reparse_point(f)));
            }
        }
        if !files.is_empty() {
            trash(&files).or_else(|e| err(Code::WriteFailed, format!("Silme tamamlanamadı: {e}")))?;
        }
        Ok(out)
    }

    /// The record key of a file, if it is a session record under the current sessions root.
    /// Backups name the files to restore; nothing outside this shape is ever touched.
    fn key_of(&self, file: &Path) -> Option<String> {
        let (file, root) = (normalize(file), normalize(&self.paths.sessions_root));
        if !is_within(&file, &root) {
            return None;
        }
        let parts: Vec<String> = file.components().skip(root.components().count()).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        match parts.as_slice() {
            [acc, org, name] if is_uuid(acc) && is_uuid(org) && is_record_name(name) => Some(parts.join("/")),
            _ => None,
        }
    }

    fn undoable(&self, store: &TransferStore) -> Option<Op> {
        // Operations on a data folder Desktop has since left behind are passed over.
        store.last_op(|op| op.entries.iter().all(|e| self.key_of(&e.file).is_some()))
    }

    pub fn last_op(&self, store: &TransferStore) -> Option<OpSummary> {
        self.undoable(store).as_ref().map(OpSummary::from)
    }

    /// Restores what the newest operation changed. `op_id`: refuse if that isn't it ("" = any).
    pub fn undo(&mut self, store: &mut TransferStore, label: Label, op_id: &str, force: bool, guard: &Guard) -> Res<OpSummary> {
        let Some(mut op) = self.undoable(store) else { return err(Code::Nothing, "Geri alınacak işlem yok.") };
        if !op_id.is_empty() && op.id != op_id {
            return err(Code::StaleUndo, "Bu işlem artık en son işlem değil; önce daha yeni işlemleri geri al.");
        }
        let mut writes = Vec::new();
        let mut current = Vec::new();
        let mut changed = false;
        for e in &op.entries {
            let key = self.key_of(&e.file).unwrap_or_default();
            let acc = key.split('/').next().unwrap_or("");
            guard(acc).map_err(|x| match x.code {
                Code::DesktopLocked => TransferError {
                    msg: format!(
                        "Bu işlem şu an açık olan bir hesabın ({}) dosyalarına dokunuyor. Geri almak için o pencereyi tamamen kapat, sonra tekrar dene.",
                        label(acc)
                    ),
                    ..x
                },
                _ => x,
            })?;
            let bytes = read_opt(&e.file).or_else(|e| err(Code::WriteFailed, format!("Kayıt okunamadı: {e}")))?;
            let now = bytes.as_deref().map(sha256_hex);
            let after_hash = e.before.as_ref().map(|t| sha256_hex(t.as_bytes()));
            current.push(OpEntry { file: e.file.clone(), before: bytes.map(|b| String::from_utf8_lossy(&b).into_owned()), after_hash });
            // Desktop may have updated a file since we wrote it; restoring then would throw that away.
            changed |= now != e.after_hash;
            writes.push(Write { file: e.file.clone(), text: e.before.clone(), expect: now });
        }
        if changed && !force {
            return Err(TransferError {
                code: Code::UndoConflict,
                msg: "Bu işlemden sonra Desktop bazı dosyaları değiştirmiş.".into(),
                op: Some((op.id, op.desc)),
            });
        }
        if changed {
            // Desktop's later version stays on disk; marked undone, so it isn't offered as
            // the next thing to undo.
            let id = format!("{}-undo", self.op_time());
            let kept = Op { id, kind: "undo".into(), desc: op.desc.clone(), created_at: self.last_op_at, undone: true, entries: current, ..Default::default() };
            store.save_op(&kept)?;
        }
        self.apply(store, &writes).or_else(|e| err(Code::WriteFailed, format!("Geri alma tamamlanamadı: {e}. Tekrar dene.")))?;
        op.undone = true;
        op.undone_at = Some(now_ms());
        store.save_op(&op)?;
        for e in op.entries.iter().filter(|e| e.before.is_none()) {
            if let Some(key) = self.key_of(&e.file) {
                store.drop_links(&key)?;
            }
        }
        Ok(OpSummary::from(&op))
    }

    /// Strictly increasing: never two operations in one backup file.
    fn op_time(&mut self) -> i64 {
        self.last_op_at = now_ms().max(self.last_op_at + 1);
        self.last_op_at
    }

    /// Every file must still be exactly what the snapshot saw; otherwise Desktop changed it
    /// meanwhile and nothing is written. The backup is saved before any write lands.
    pub(super) fn commit(&mut self, store: &mut TransferStore, kind: &str, desc: String, writes: Vec<Write>) -> Res<OpSummary> {
        let mut entries = Vec::new();
        let mut changed = false;
        for w in &writes {
            if self.key_of(&w.file).is_none() {
                return err(Code::BadRequest, "Yazılacak dosya beklenen yerde değil; hiçbir şey yazılmadı.");
            }
            let before = read_opt(&w.file).or_else(|e| err(Code::WriteFailed, format!("Kayıt okunamadı ({e}); hiçbir şey yazılmadı.")))?;
            if before.as_deref().map(sha256_hex) != w.expect {
                changed = true;
                self.scanner.forget(&w.file);
            }
            let before = match before.map(String::from_utf8).transpose() {
                Ok(b) => b,
                Err(_) => return err(Code::UnknownFormat, "Kaydın biçimi tanınmıyor; hiçbir şey yazılmadı."),
            };
            entries.push(OpEntry { file: w.file.clone(), before, after_hash: w.text.as_ref().map(|t| sha256_hex(t.as_bytes())) });
        }
        if changed {
            return err(Code::ChangedMeanwhile, "Desktop bu sırada bir kaydı değiştirdi; hiçbir şey yazılmadı. Tekrar dene.");
        }
        let op = Op { id: format!("{}-{kind}", self.op_time()), kind: kind.into(), desc, created_at: self.last_op_at, entries, ..Default::default() };
        store.save_op(&op)?;
        self.apply(store, &writes).map_err(|e| TransferError {
            code: Code::WriteFailed,
            msg: format!("Yazma yarıda kaldı ({e}). “Geri al” ile önceki hâline dönebilirsin."),
            op: Some((op.id.clone(), op.desc.clone())),
        })?;
        Ok(OpSummary::from(&op))
    }

    fn apply(&mut self, store: &mut TransferStore, writes: &[Write]) -> Result<(), String> {
        let mut marks: BTreeMap<String, Option<f64>> = BTreeMap::new();
        let mut run = || -> Result<(), String> {
            for w in writes {
                let name = w.file.to_string_lossy().into_owned();
                match &w.text {
                    Some(t) => {
                        write_file_atomic(&w.file, t.as_bytes())?;
                        marks.insert(name, stat_file(&w.file).map(|s| s.mtime_ms));
                    }
                    None => match std::fs::remove_file(&w.file) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Kayıt silinemedi: {e}")),
                        _ => {
                            marks.insert(name, None);
                        }
                    },
                }
            }
            Ok(())
        };
        let r = run();
        for w in writes {
            self.scanner.forget(&w.file);
        }
        // Our writes must not look like Desktop activity, including partial ones.
        let marked = store.mark_written(marks.into_iter().collect());
        r.and(marked.map_err(|e| e.msg))
    }
}
