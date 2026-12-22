//! Groups session records from every account into "contexts" (the same conversation as
//! seen by different accounts) and works out which copy is newest.
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::io::Json;
use super::sessions::Record;
use crate::core::text::clean;
use super::transcripts::{Message, Role, Transcript, TranscriptReader};

#[derive(Clone, Debug, Default)]
pub struct Context {
    /// Oldest conversation id of its oldest record (unique per group).
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub last_activity: f64,
    /// Newest activity first.
    pub records: Vec<Record>,
}

impl Context {
    pub fn record(&self, key: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.key == key)
    }
}

/// Records sharing any conversation id share history (a Desktop fork keeps the old id in
/// priorCliSessionIds); `links` joins records this app created together.
pub fn group_contexts<'a>(records: impl Iterator<Item = &'a Record>, links: &[(String, String)]) -> Vec<Context> {
    let known: Vec<&Record> = records.filter(|r| r.known).collect();
    let mut parent: Vec<usize> = (0..known.len()).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let unite = |parent: &mut Vec<usize>, a: usize, b: usize| {
        let (a, b) = (find(parent, a), find(parent, b));
        parent[a] = b;
    };
    let mut first_by_id: HashMap<&str, usize> = HashMap::new();
    let mut by_key: HashMap<&str, usize> = HashMap::new();
    for (i, r) in known.iter().enumerate() {
        by_key.insert(&r.key, i);
        for id in r.chain() {
            let j = *first_by_id.entry(id).or_insert(i);
            unite(&mut parent, i, j);
        }
    }
    for (a, b) in links {
        if let (Some(a), Some(b)) = (by_key.get(a.as_str()), by_key.get(b.as_str())) {
            unite(&mut parent, *a, *b);
        }
    }

    let mut groups: BTreeMap<usize, Vec<&Record>> = BTreeMap::new();
    for (i, r) in known.iter().enumerate() {
        groups.entry(find(&mut parent, i)).or_default().push(r);
    }
    let mut out: Vec<Context> = groups
        .into_values()
        .map(|mut recs| {
            recs.sort_by(|a, b| b.num("lastActivityAt").total_cmp(&a.num("lastActivityAt")));
            let mut oldest = recs[0];
            for r in &recs {
                if r.num("createdAt") < oldest.num("createdAt") {
                    oldest = r;
                }
            }
            let title = recs.iter().map(|r| r.str("title")).find(|t| !t.is_empty()).unwrap_or("Adsız oturum");
            Context {
                id: oldest.chain().first().unwrap_or(&"").to_string(),
                title: clean(title, 200),
                cwd: recs[0].str("cwd").into(),
                last_activity: recs[0].num("lastActivityAt"),
                records: recs.into_iter().cloned().collect(),
            }
        })
        .collect();
    out.sort_by(|a, b| b.last_activity.total_cmp(&a.last_activity));
    out
}

/// Status of a copy against the leader (the copy used last). Ordered by severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// At the leader's conversation and up to date with it.
    Current,
    /// Older; everything in it is also in the leader's, or was left behind there.
    Behind,
    /// Emptied with /clear in that account; brought back only on request.
    Cleared,
    /// Its conversation file is gone.
    Missing,
    /// Has messages the leader doesn't have (they'd stop being shown).
    Diverged,
    /// Its conversation file or the leader's can't be read.
    Unknown,
    /// Not its account's primary copy; never synced.
    Sibling,
}

#[derive(Clone, Debug)]
pub struct RecordStatus {
    pub key: String,
    pub account_id: String,
    pub status: Status,
    pub last_ts: i64,
    pub message_count: usize,
    /// Every message a sync would hide in this account (for a sibling: that its account's
    /// primary copy lacks).
    pub hidden: Vec<Box<str>>,
    /// Written messages only this copy has.
    pub extra_count: usize,
    /// Written messages the leader's account had too and left behind by starting over.
    pub left_count: usize,
    /// Written messages of the leader this copy lacks.
    pub behind_count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ContextStatus {
    pub leader_key: String,
    pub leader_account_id: String,
    /// account -> key of its primary copy
    pub primary_keys: BTreeMap<String, String>,
    pub records: Vec<RecordStatus>,
}

impl ContextStatus {
    pub fn get(&self, key: &str) -> Option<&RecordStatus> {
        self.records.iter().find(|r| r.key == key)
    }
    /// One status per account: its primary copy's.
    pub fn of_account(&self, account: &str) -> Option<&RecordStatus> {
        self.get(self.primary_keys.get(account)?)
    }
    /// Copies a sync would write.
    pub fn stale(&self) -> impl Iterator<Item = &RecordStatus> {
        self.records.iter().filter(|r| matches!(r.status, Status::Behind | Status::Missing | Status::Diverged | Status::Unknown))
    }
}

/// What one record shows of its conversation file.
///
/// The file is shared: when account B continues a transferred conversation, the new
/// messages land in the very file A's record points at, and A's record doesn't know. So
/// "same file" does not mean "same state": a record shows the branch that ends at its own
/// last answer.
pub struct View<'a> {
    pub r: &'a Record,
    pub t: Option<Arc<Transcript>>,
    /// The file is there but couldn't be read just now.
    pub unreadable: bool,
    /// Last line shown; None = nothing known.
    pub tip: Option<u32>,
    lines: Vec<bool>,
    pub last_ts: i64,
}

/// Last line of the file a record is known to have got to.
fn own_tip(r: &Record, t: &Transcript) -> Option<u32> {
    let last = r.num("lastActivityAt");
    let answered_in = r.str("lastAssistantCliSessionId");
    if (answered_in.is_empty() || answered_in == r.cli_id())
        && let Some(answer) = t.uuids.get(r.str("lastAssistantUuid")).copied()
    {
        // A prompt after it that never got an answer counts too; what follows the next
        // answer doesn't, whatever the activity time says.
        let unanswered = |m: &&Message| {
            let next: Vec<u32> = t.branch(m.at).take_while(|at| *at > answer).collect();
            m.role == Role::User
                && m.ts as f64 <= last
                && next.last().is_some_and(|first| t.branch(*first).nth(1) == Some(answer))
                && next.iter().all(|at| t.message_at(*at).is_none_or(|m| m.role == Role::User))
        };
        return Some(t.messages.iter().skip_while(|m| m.at <= answer).take(50).filter(unanswered).last().map_or(answer, |m| m.at));
    }
    t.messages.iter().rev().find(|m| m.ts > 0 && m.ts as f64 <= last).map(|m| m.at)
}

impl<'a> View<'a> {
    pub fn shows(&self, uuid: &str) -> bool {
        self.t.as_ref().and_then(|t| t.uuids.get(uuid)).is_some_and(|at| self.lines[*at as usize])
    }
    pub fn messages(&self) -> impl Iterator<Item = &Message> {
        self.t.iter().flat_map(|t| &t.messages).filter(|m| self.lines[m.at as usize])
    }
    /// Messages shown here and not in `other`.
    pub fn beyond<'s>(&'s self, other: &'s View) -> impl Iterator<Item = &'s Message> {
        self.messages().filter(|m| !other.shows(&m.uuid))
    }
    fn later_than(&self, o: &View) -> bool {
        let score = |v: &View| [v.last_ts as f64, v.r.num("lastActivityAt"), v.r.mtime_ms];
        score(self).partial_cmp(&score(o)) == Some(Ordering::Greater)
    }
    fn same_file(&self, o: &View) -> bool {
        self.r.cli_id() == o.r.cli_id()
    }
}

/// How every record of a context sees the conversation.
pub fn views<'a>(ctx: &'a Context, transcripts: &mut TranscriptReader) -> Vec<View<'a>> {
    let mut out: Vec<View> = ctx
        .records
        .iter()
        .map(|r| {
            let t = transcripts.load(r.cli_id());
            let tip = t.as_ref().and_then(|t| own_tip(r, t));
            View { r, unreadable: t.is_none() && transcripts.has(r.cli_id()), t, tip, lines: Vec::new(), last_ts: 0 }
        })
        .collect();
    // Whatever was written last in the file belongs to the record that had got furthest
    // along that branch: its window hasn't saved it yet, or the turn was cut short.
    for i in 0..out.len() {
        let (v, Some(t)) = (&out[i], &out[i].t) else { continue };
        let Some(end) = t.messages.last().map(|m| m.at) else { continue };
        let along: std::collections::HashSet<u32> = t.branch(end).collect();
        let reach = |v: &View| v.tip.map_or(Some(0), |x| along.contains(&x).then_some(x + 1));
        let Some(mine) = reach(v) else { continue };
        let furthest = out.iter().filter(|o| o.same_file(v)).all(|o| {
            reach(o).is_none_or(|x| (x, o.r.num("lastActivityAt")) <= (mine, v.r.num("lastActivityAt")))
        });
        if furthest {
            out[i].lines = vec![true]; // marked for the second step, so records don't affect each other
        }
    }
    for v in &mut out {
        let Some(t) = &v.t else { continue };
        if !std::mem::take(&mut v.lines).is_empty() {
            v.tip = t.messages.last().map(|m| m.at);
        }
        v.lines = vec![false; t.uuids.len()];
        for at in v.tip.into_iter().flat_map(|tip| t.branch(tip)) {
            v.lines[at as usize] = true;
        }
        v.last_ts = t.messages.iter().filter(|m| v.lines[m.at as usize]).map(|m| m.ts).max().unwrap_or(0);
    }
    out
}

/// Messages in a copy that following the leader would hide.
#[derive(Default)]
pub struct Hidden<'v> {
    /// The leader's account never had them, or got them after it moved on.
    pub own: Vec<&'v Message>,
    /// The leader's account had them and started over (/clear), leaving them behind.
    pub left: Vec<&'v Message>,
}

impl Hidden<'_> {
    pub fn ids(&self) -> Vec<Box<str>> {
        self.own.iter().chain(&self.left).map(|m| m.uuid.clone()).collect()
    }
}

/// What the leader's account dropped from a conversation it then continued (a rewind) isn't
/// counted at all: the leader's file still holds the rest.
pub fn hidden_messages<'v>(copy: &'v View, leader: &'v View) -> Hidden<'v> {
    let left = leader.r.field("priorCliSessionLeftAt").and_then(|l| l.get(copy.r.cli_id())).and_then(Json::as_f64).unwrap_or(0.0);
    let continued = !copy.same_file(leader) && copy.messages().any(|m| leader.shows(&m.uuid));
    let mut h = Hidden::default();
    for m in copy.beyond(leader) {
        match m.ts == 0 || m.ts as f64 > left {
            true => h.own.push(m),
            false if !continued => h.left.push(m),
            false => {}
        }
    }
    h
}

pub fn prose_count<'m>(m: impl IntoIterator<Item = &'m Message>) -> usize {
    m.into_iter().filter(|m| !m.text.is_empty()).count()
}

pub fn status_from(views: &[View]) -> ContextStatus {
    let mut st = ContextStatus::default();
    let Some(leader) = views.iter().reduce(|best, v| if v.later_than(best) { v } else { best }) else { return st };
    // Each account's primary copy: the one in the leader's file, else the one used last.
    let mut primary: BTreeMap<&str, &View> = BTreeMap::new();
    for v in views {
        let p = primary.entry(&v.r.account_id).or_insert(v);
        let rank = |v: &View| (std::ptr::eq(v, leader), v.same_file(leader) && !v.r.cli_id().is_empty());
        if rank(v) > rank(p) || rank(v) == rank(p) && v.later_than(p) {
            *p = v;
        }
    }
    st.leader_key = leader.r.key.clone();
    st.leader_account_id = leader.r.account_id.clone();
    st.primary_keys = primary.iter().map(|(a, v)| (a.to_string(), v.r.key.clone())).collect();

    for v in views {
        let own_primary = primary.get(v.r.account_id.as_str()).copied().unwrap_or(leader);
        let is_primary = std::ptr::eq(own_primary, v);
        let hidden = hidden_messages(v, if is_primary { leader } else { own_primary });
        let missing: Vec<&Message> = leader.beyond(v).collect();
        let status = if v.r.cli_id().is_empty() {
            if is_primary { Status::Cleared } else { Status::Sibling }
        } else if std::ptr::eq(v, leader) {
            Status::Current
        } else if !is_primary {
            Status::Sibling
        } else if v.unreadable || leader.unreadable {
            Status::Unknown
        } else if v.same_file(leader) && missing.is_empty() && hidden.own.is_empty() {
            Status::Current
        } else if leader.t.is_none() {
            Status::Unknown
        } else if v.t.is_none() {
            Status::Missing
        } else if hidden.own.is_empty() {
            Status::Behind
        } else {
            Status::Diverged
        };
        st.records.push(RecordStatus {
            key: v.r.key.clone(),
            account_id: v.r.account_id.clone(),
            status,
            last_ts: v.last_ts,
            message_count: prose_count(v.messages()),
            hidden: hidden.ids(),
            extra_count: prose_count(hidden.own),
            left_count: prose_count(hidden.left),
            behind_count: prose_count(missing),
        });
    }
    st
}

pub fn context_status(ctx: &Context, transcripts: &mut TranscriptReader) -> ContextStatus {
    status_from(&views(ctx, transcripts))
}
