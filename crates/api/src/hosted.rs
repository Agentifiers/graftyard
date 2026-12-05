//! The hosted half of the handlers: what crosses between the edge and a repository member.
//!
//! - `TierRows`: one `fresh` read of a repository's two tiers at one index, which the edge loads into `MemStore`s and
//!   reads through `Repo`.
//! - `HostedDir`: the `Directory` the edge reads for a request (the owner's `Authz` fold, the logins it knows, and the
//!   signed-in account), serializable so the member that renders a write's reply reads the same one.
//! - `Render`: what the member renders from a committed issue command's `&Acked`. `Acked` cannot cross a binding
//!   (`design/DESIGN.md`, Shape: "the member renders the reply bytes and the edge frames them"), so a write's 2xx is
//!   built on the leader by `render_ok`, and the edge only adds the cross-cutting headers.

use std::collections::{BTreeMap, BTreeSet};

use graftyard_fold::{Key, MemStore, Read, Schema, Store, Stored, Val};
use graftyard_git::issue_ops::{IssueErr, IssueOut};
use graftyard_git::issues::IssueNumber;
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_identity::{AccountKind, AuthzFold, AuthzRead, RepoPermission, UserId};
use graftyard_raft::Acked;
use graftyard_types::{AccountId, DbId, Index, RepoId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::exec::Request;
use crate::view::{Compare, Directory, Repo, RepoRef};
use crate::wire::{Host, Reply};
use graftyard_wire::Body;

// ---- tier rows ----

/// The most rows one read returns [guess]. A repository with more is refused: a paged read would mix indexes, and
/// `Repo` reads one index.
pub const ROWS_MAX: usize = 50_000;
/// The most bytes one read's packed answer (`TierRows::packed`) holds before it stops as incomplete [guess, four times
/// the 1.6 MB dumps of 500 agents]. Counting rows alone, a 4 GB metadata tier of 1,800-byte comments was scanned to
/// `ROWS_MAX`, about 90 MB, only to be refused, at about 302 s of CPU a read on its leader (`tests/am1/results/b0-30.md`,
/// "Blocked on", 5). Counted as the packed answer's bytes, not the rows' own: a blob byte is up to four characters of
/// JSON, and 8 MiB of comment rows packed to 32.3 MB, twice a follower's whole `ANSWER_BYTES_MAX`, so one dump in flight
/// shed every narrow read behind it (F310, `tests/m7/results/m7-wp4-bf62.md`, "Fourth run").
pub const ROWS_BYTES_MAX: usize = 8 << 20;

/// What a `TierRows::dump` may still take, shared by both tiers' dumps of one read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub rows: usize,
    pub bytes: usize,
}

impl Budget {
    /// `ROWS_MAX` rows and `ROWS_BYTES_MAX` bytes: one hosted read's.
    pub const READ: Budget = Budget { rows: ROWS_MAX, bytes: ROWS_BYTES_MAX };

    /// `rows` rows, with no byte limit.
    pub fn rows(rows: usize) -> Budget {
        Budget { rows, bytes: usize::MAX }
    }
}

/// The bytes one row adds to a packed answer (`TierRows::packed`): its JSON, plus the escape each `"` and `\` takes
/// inside the packed string. Counted through a writer, so no row is serialized into memory twice.
fn packed_bytes(table: &str, key: &[Val], cols: &[Val]) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len() + b.iter().filter(|c| matches!(c, b'"' | b'\\')).count();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut n = Count(0);
    let _ = serde_json::to_writer(&mut n, &(table, key, cols));
    // The comma between rows.
    n.0 + 1
}

/// Both tiers of a repository at `index`, as the member's `{"q": {"rows": true}}` read answers. `meta` is `None` while
/// the member's metadata tier is still loading.
/// The pull request a merge's rows read (`TierRows::merge_rows`): by database id, as `mergePullRequest` names it, or
/// by number, as REST's `PUT /pulls/{n}/merge` does. Before LM-1 round 7 a REST merge read both whole tiers, about
/// 1 MB at journey 9, and its p99 was 4.4 s at 500 agents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeOf {
    Id(DbId),
    Number(IssueNumber),
}

impl MergeOf {
    /// The member read's `rows` value: `{"merge": id}` or `{"mergeN": n}`. A member built before `mergeN` answers it
    /// with both whole tiers.
    pub fn query(self) -> Value {
        match self {
            MergeOf::Id(id) => json!({ "merge": id.0 }),
            MergeOf::Number(n) => json!({ "mergeN": n.0 }),
        }
    }

    /// The pull request a member read's `rows` value names, if it is a merge's.
    pub fn of_query(rows: &Value) -> Option<MergeOf> {
        if let Some(id) = rows.get("merge").and_then(Value::as_i64) {
            return Some(MergeOf::Id(DbId(id)));
        }
        let n = rows.get("mergeN").and_then(Value::as_u64)?;
        Some(MergeOf::Number(IssueNumber(u32::try_from(n).ok()?)))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TierRows {
    pub index: u64,
    pub core: Vec<(String, Key, Vec<Val>)>,
    pub meta: Option<Vec<(String, Key, Vec<Val>)>>,
    /// False when the tiers hold more than `ROWS_MAX` rows; the rows are then cut short and must not be served.
    pub complete: bool,
    /// A narrow API read's selections (`crate::narrow`), which the rows alone cannot answer: present only on the
    /// answer to `{"rows": {"api": ..}}`, so every other answer's bytes are unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picks: Option<Vec<(String, crate::view::Pick)>>,
}

/// What a command read asks a member for (`TierRows::command_rows`, `decisions/DECISIONS.md`, "`command-rows`"): a
/// lease, task, or token-claim command, or a REST write whose plan reads no row, reads the read gate's rows and the one
/// task it names, not the whole tiers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CommandSpec {
    /// The session whose `agent_task` and `lease_by_session` rows the command reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<graftyard_identity::SessionId>,
    /// Whether the command needs the metadata tier loaded, as its whole-tier read did: every command but a lease
    /// command and a token claim. Only a loaded member answers it, and its answer carries the login picks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loaded: bool,
    /// Accounts the reply names that the edge knows and the rows do not: a task create's requester.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<i64>,
    /// The repository's owner as the edge resolved it, whose login the edge holds from the request path.
    #[serde(default)]
    pub owner: i64,
}

/// Metadata tables no `Repo` view, directory, or planner reads, which `TierRows::dump` leaves out: each agent ref's
/// `PathSet` (the feed takes it from the entry's events) and each pushed commit's provenance. At 500 agents `path_set`
/// was 1.12 MB of a 1.6 MB whole-tier read (500 rows), and each REST, GraphQL, task, and lease request reads the tiers.
pub const UNSERVED: &[&str] = &["path_set", "provenance"];

impl TierRows {
    /// Every row of `schema`'s tables in `r` but `UNSERVED`'s, within `budget`'s rows and bytes in all. `complete` is
    /// false when more remain, and the scan stops there: a tier too large to serve costs one budget's work to find out.
    pub fn dump(r: &dyn Read, schema: &Schema, budget: &mut Budget) -> (Vec<(String, Key, Vec<Val>)>, bool) {
        let mut out = Vec::new();
        for def in schema.tables.iter().filter(|d| !UNSERVED.contains(&d.name)) {
            let mut from: Key = Vec::new();
            loop {
                let want = budget.rows.min(1_000) + 1;
                let batch = r.scan(def.name, &from, want);
                let full = batch.len() == want;
                for (k, cols) in batch {
                    if !from.is_empty() && k == from {
                        continue;
                    }
                    let bytes = packed_bytes(def.name, &k, &cols);
                    if budget.rows == 0 || budget.bytes < bytes {
                        return (out, false);
                    }
                    budget.rows -= 1;
                    budget.bytes -= bytes;
                    from = k.clone();
                    out.push((def.name.to_owned(), k, cols));
                }
                if !full {
                    break;
                }
            }
        }
        (out, true)
    }

    /// The rows a merge plans from, for the pull request `of` names: its `issue_by_id` (by database id, as
    /// `mergePullRequest` names it; REST's `PUT /pulls/{n}/merge` names the number),
    /// `issue`, and `pull` rows, its `pull_head`, its base's `ref`, and `settings`, which is all `graphql::plan` and
    /// `graphql::merge_request` read, and the leader renders the reply from its own tiers. One `fresh` read of these
    /// instead of both whole tiers: the whole read of a 1,200-row repository was 570 KB and about 800 ms from LAX to a
    /// weur or apac leader, against 240 ms for a small read (`tests/m2/results/m2-wp6.md`, BM-2). `index` is 0 here;
    /// the member sets it. With the metadata tier still loading, `meta` is `None`, as `dump`'s caller leaves it.
    pub fn merge_rows(core: &dyn Read, meta: Option<&dyn Read>, of: MergeOf) -> TierRows {
        use graftyard_git::tiers::{get_rec, n_key, pull_head, ref_key};
        let row = |r: &dyn Read, t: &str, k: Key| r.get(t, &k).map(|cols| (t.to_owned(), k, cols));
        let mut c = TierRows::access_rows(core);
        let mut m = Vec::new();
        if let Some(meta) = meta {
            let n = match of {
                MergeOf::Id(id) => {
                    let by_id = vec![Val::Int(id.0)];
                    m.extend(row(meta, "issue_by_id", by_id.clone()));
                    get_rec::<u32>(meta, "issue_by_id", &by_id).map(IssueNumber)
                }
                MergeOf::Number(n) => Some(n),
            };
            if let Some(n) = n {
                m.extend(row(meta, "issue", vec![n_key(n)]));
                m.extend(row(meta, "pull", vec![n_key(n)]));
                c.extend(row(core, "pull_head", vec![n_key(n)]));
                if let Some(ph) = pull_head(core, n) {
                    c.extend(row(core, "ref", vec![ref_key(&ph.base)]));
                    // The base's branch rules, whose code-owner and signature rules tell the edge to read the plan's
                    // `RuleFacts` (M7-WP11); a member built before answers without them, and the plan has none.
                    for r in graftyard_git::merge::rules_over(core, &ph.base) {
                        c.extend(row(core, "rule", vec![Val::Int(r.id.0)]));
                    }
                }
            }
        }
        TierRows { index: 0, core: c, meta: meta.map(|_| m), complete: true, picks: None }
    }

    /// The core rows `graftyard_identity::authorize_read` reads through `graftyard_git::issue_ops::Access`: `settings`
    /// for the visibility and every `collaborator` row, and a fork's `fork` row, which names its network
    /// (`decisions/DECISIONS.md`, "`fork-network-read`"), or a detached fork's `detached` row; a root has neither, so
    /// its answer keeps its bytes. The member
    /// answers them alone to `{"rows": {"access": true}}`, which a member built before it answers with every row, so the
    /// edge's read gate works on both.
    pub fn access_rows(core: &dyn Read) -> Vec<(String, Key, Vec<Val>)> {
        let mut c: Vec<_> =
            core.get("settings", &[]).map(|cols| ("settings".to_owned(), Vec::new(), cols)).into_iter().collect();
        c.extend(core.prefix("collaborator", &[]).into_iter().map(|(k, cols)| ("collaborator".to_owned(), k, cols)));
        c.extend(core.get("fork", &[]).map(|cols| ("fork".to_owned(), Vec::new(), cols)));
        // M7-WP14 residency: a detached fork's parent and cut, for `fork: true`, `parent`, and the pull request 422.
        c.extend(core.get("detached", &[]).map(|cols| ("detached".to_owned(), Vec::new(), cols)));
        c
    }

    /// The core rows an agent push reads (`linked` on the edge): the `AgentPolicy` row and every task. The member
    /// answers them alone to `{"rows": {"agent": true}}`, which a member built before it answers with every row.
    pub fn agent_rows(core: &dyn Read) -> Vec<(String, Key, Vec<Val>)> {
        let mut c: Vec<_> = core
            .get("agent_policy", &[])
            .map(|cols| ("agent_policy".to_owned(), Vec::new(), cols))
            .into_iter()
            .collect();
        c.extend(core.prefix("agent_task", &[]).into_iter().map(|(k, cols)| ("agent_task".to_owned(), k, cols)));
        c
    }

    /// The answer to a command read (`{"rows": {"access": true, "command": spec}}`, `CommandSpec`): the read gate's
    /// access rows, the named session's `agent_task` row and its `lease_by_session` rows, and no metadata row. `meta`
    /// is the member's metadata tier when it is loaded: the answer's `meta` is then empty, else `None`, so the edge
    /// knows the tier is loading. With `spec.loaded`, and only on a loaded member, the answer carries the login picks
    /// a narrow read sends (`narrow::login_picks`) for the accounts the reply may name: the task's requester, its
    /// creator when a user, and `spec.accounts`. `named` is every account the whole tiers name (`accounts`). Without
    /// it the reply names no account, and its picks are empty, so the edge reads only the viewer's login.
    pub fn command_rows(
        core: &dyn Read,
        meta: Option<&dyn Read>,
        index: u64,
        spec: &CommandSpec,
        named: &dyn Fn() -> std::collections::BTreeSet<AccountId>,
    ) -> TierRows {
        let mut c = TierRows::access_rows(core);
        let mut asked: std::collections::BTreeSet<AccountId> =
            spec.accounts.iter().map(|a| AccountId(DbId(*a))).collect();
        if let Some(s) = &spec.session {
            let key = graftyard_git::task::task_key(s);
            if let Some(cols) = core.get("agent_task", &key) {
                c.push(("agent_task".to_owned(), key.clone(), cols));
            }
            c.extend(
                core.prefix("lease_by_session", &key).into_iter().map(|(k, v)| ("lease_by_session".to_owned(), k, v)),
            );
            if let Some(t) = graftyard_git::task::task_core(core, s) {
                asked.extend(t.requester.map(|u| u.0));
            }
            if let Some(graftyard_git::task::TaskActor::User(u)) =
                meta.and_then(|m| graftyard_git::task::task_meta(m, s)).map(|m| m.creator)
            {
                asked.insert(u.0);
            }
        }
        let owner = AccountId(DbId(spec.owner));
        let picks = match (spec.loaded, meta) {
            (true, Some(_)) => Some(crate::narrow::login_picks(named(), owner, &asked).into()),
            (true, None) => None,
            // A reply that names no account: the edge reads only the viewer's login.
            (false, _) => Some(crate::narrow::login_picks(Default::default(), owner, &Default::default()).into()),
        };
        TierRows { index, core: c, meta: meta.map(|_| Vec::new()), complete: true, picks }
    }

    /// The core rows `acquirejob` reads for a job's secrets and variables: `settings` for the visibility, and every
    /// `actions_secret` and `actions_variable` row. The member answers them alone to `{"rows": {"actions": true}}`,
    /// which a member built before it answers with every row. A voter shed the whole-tier read that stood in for it
    /// within DUMP_EVERY_MS of its last rebuild, and 74 of 586 acquires failed (BF-54 run 2, F77).
    pub fn actions_rows(core: &dyn Read) -> Vec<(String, Key, Vec<Val>)> {
        let mut c: Vec<_> =
            core.get("settings", &[]).map(|cols| ("settings".to_owned(), Vec::new(), cols)).into_iter().collect();
        for t in ["actions_secret", "actions_variable"] {
            c.extend(core.prefix(t, &[]).into_iter().map(|(k, cols)| (t.to_owned(), k, cols)));
        }
        c
    }

    /// The answer to `{"rows": true, "packed": true}`: the rows as one JSON string. As a `serde_json::Value` tree,
    /// each `Val::Blob` byte is its own node, and a 740 KB answer was a 13 MB tree, peaking at 24 MB per read while it
    /// was built and serialized. At 250 agents the members of a repository ran out of memory on `/read`
    /// (`tests/am1/results/lm1-rerun2.md`). The string is the same JSON, built once.
    pub fn packed(&self) -> Value {
        Value::String(serde_json::to_string(self).unwrap_or_default())
    }

    /// The rows a `rows` read's `value` holds, packed (`TierRows::packed`) or not: a member built before `packed`
    /// answers the object.
    pub fn from_value(v: &Value) -> Result<TierRows, serde_json::Error> {
        match v {
            Value::String(s) => serde_json::from_str(s),
            v => TierRows::deserialize(v),
        }
    }

    /// The rows as a store `Repo` reads.
    pub fn store(rows: &[(String, Key, Vec<Val>)]) -> MemStore {
        let mut s = MemStore::default();
        for (t, k, cols) in rows {
            s.put(t, k.clone(), Stored { written: Index(0), cols: cols.clone() });
        }
        s
    }
}

// ---- the directory ----

/// The tables whose rows name an account a reply may render, by tier: authors, assignees, reviewers, status creators,
/// release authors, asset uploaders, lock owners, mergers, and a task's requester, whom no other row may name: without
/// it the requester rendered as `ghost` (F138, LM-3's batched row r1). A task's user creator is its requester. A
/// milestone's creator likewise (32.37), whom no other row need name.
const NAMING: [(graftyard_types::Tier, &str); 11] = {
    use graftyard_types::Tier::{Core, Metadata};
    [
        (Metadata, "issue"),
        (Metadata, "issue_assignee"),
        (Metadata, "comment"),
        (Metadata, "review"),
        (Metadata, "status"),
        (Metadata, "release"),
        (Metadata, "asset"),
        (Metadata, "lfs_lock"),
        (Metadata, "milestone"),
        (Core, "pull_head"),
        (Core, "agent_task"),
    ]
};

/// Whether rows of `table` name accounts (`NAMING`), so a change to one moves a `NamedIndex`.
pub fn names(table: &str) -> bool {
    NAMING.iter().any(|(_, t)| *t == table)
}

/// The account a row of `table` stops naming and the one it names instead when it changes from `old` to `new`, or
/// `None` when the change moves no count: `table` names no account, or the row names the same one before and after.
pub fn named_change(
    table: &str,
    key: &[Val],
    old: Option<&Stored>,
    new: Option<&Stored>,
) -> Option<(Option<AccountId>, Option<AccountId>)> {
    if !names(table) {
        return None;
    }
    let (from, to) =
        (old.and_then(|o| row_account(table, key, &o.cols)), new.and_then(|n| row_account(table, key, &n.cols)));
    (from != to).then_some((from, to))
}

/// The account one row of a `NAMING` table names, from its key and columns. Each such row names at most one. An
/// import's `GHOST` (F255) is no account, so no login is read for it.
fn row_account(table: &str, key: &[Val], cols: &[Val]) -> Option<AccountId> {
    row_account_any(table, key, cols).filter(|a| *a != graftyard_git::import::GHOST)
}

fn row_account_any(table: &str, key: &[Val], cols: &[Val]) -> Option<AccountId> {
    use graftyard_git::issues::{PrState, PullHead, StatusUpdate};
    use graftyard_git::tiers::{AssetRow, CommentRow, IssueRow, LockRow, ReleaseRow, ReviewRow, Timed};
    fn rec<T: serde::de::DeserializeOwned>(cols: &[Val]) -> T {
        match cols.first() {
            Some(Val::Blob(b)) => postcard::from_bytes(b).expect("a fold row this release wrote"),
            _ => panic!("a fold row has no record"),
        }
    }
    match table {
        "issue" => rec::<IssueRow>(cols).author,
        "issue_assignee" => match key.get(1) {
            Some(Val::Int(a)) => Some(AccountId(DbId(*a))),
            _ => None,
        },
        "comment" => rec::<CommentRow>(cols).author,
        "review" => rec::<ReviewRow>(cols).reviewer,
        "status" => Some(rec::<Timed<StatusUpdate>>(cols).rec.creator),
        "release" => rec::<ReleaseRow>(cols).rec.author,
        "asset" => rec::<AssetRow>(cols).uploader,
        "lfs_lock" => Some(rec::<LockRow>(cols).owner),
        "milestone" => rec::<graftyard_git::tiers::MilestoneRow>(cols).creator,
        "pull_head" => match rec::<PullHead>(cols).state {
            PrState::Merged { by, .. } => Some(by.0),
            _ => None,
        },
        "agent_task" => rec::<graftyard_git::task::TaskCore>(cols).requester.map(|u| u.0),
        _ => None,
    }
}

/// Rows read per page of a `NAMING` table (`each_named`).
pub const NAMING_PAGE: usize = 256;

/// Calls `f` with the account each row of `table` names, reading `NAMING_PAGE` rows at a time with `Read::scan`, so
/// only one page is ever held: a whole-table `prefix` read of `comment` at ~422 MB a member ran a site's Wasm memory
/// past the isolate's 128 MB and terminated the leader (F276, `tests/m7/results/m7-wp4-bf62.md`, "F276's trigger").
fn each_named(r: &dyn Read, table: &str, mut f: impl FnMut(Option<AccountId>)) {
    let mut from: Key = Vec::new();
    let mut last: Option<Key> = None;
    loop {
        let page = r.scan(table, &from, NAMING_PAGE);
        let full = page.len() == NAMING_PAGE;
        for (k, v) in page {
            // `scan` starts at `from` itself, which the page before already counted.
            if last.as_ref() == Some(&k) {
                continue;
            }
            f(row_account(table, &k, &v));
            last = Some(k);
        }
        match (&last, full) {
            (Some(k), true) => from = k.clone(),
            _ => return,
        }
    }
}

/// Every account a repository's tiers name, so the edge can read their logins before it renders (F50): authors,
/// assignees, reviewers, mergers, status creators, release authors, asset uploaders, and lock owners. Each comes from
/// the typed row `Repo` reads, so a reply names no account outside this set. One paged read of each `NAMING` table.
pub fn accounts(core: &dyn Read, meta: &dyn Read) -> std::collections::BTreeSet<AccountId> {
    let mut out = std::collections::BTreeSet::new();
    for (tier, table) in NAMING {
        let r = if tier == graftyard_types::Tier::Core { core } else { meta };
        each_named(r, table, |a| out.extend(a));
    }
    out
}

/// The meaning of a `NamedIndex`'s counts: which rows name which account (`NAMING`, `row_account`). A copy a member
/// stored under another version is built again from the rows. Bump it with any change to either.
pub const NAMED_VERSION: i64 = 1;

/// The accounts one tier's `NAMING` rows name, with how many rows name each: `accounts` for that tier, kept by
/// `apply` instead of read again. A member holds one per tier in memory and may store it beside the tier, stamped
/// with the tier's state, never in `fold_digest` or a snapshot (`design/SHARED.md`, "Folds", derived indexes).
/// `wrote` moves the counts with each row `apply` changes, and `applied` moves `at` to the entry `apply` finished, but
/// only from the entry before it: a tier changed any other way (an install swaps its tables) stands at another index,
/// and `current` is false until it is built again from the rows or read from a copy stamped with the tier's state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NamedIndex {
    at: Option<Index>,
    counts: BTreeMap<AccountId, u32>,
}

impl NamedIndex {
    /// Built from `r`'s rows of `tier`, which stands at `at`.
    pub fn build(r: &dyn Read, tier: graftyard_types::Tier, at: Index) -> NamedIndex {
        let mut n = NamedIndex { at: Some(at), counts: BTreeMap::new() };
        for (_, table) in NAMING.iter().filter(|(t, _)| *t == tier) {
            each_named(r, table, |a| n.add(a, 1));
        }
        n
    }

    /// The index of a tier standing at `at`, from the counts a member stored for it at that state (`counts`).
    pub fn from_counts(at: Index, counts: impl IntoIterator<Item = (AccountId, u32)>) -> NamedIndex {
        NamedIndex { at: Some(at), counts: counts.into_iter().filter(|(_, n)| *n > 0).collect() }
    }

    /// Each account and how many rows name it, for a member that stores the index.
    pub fn counts(&self) -> impl Iterator<Item = (AccountId, u32)> + '_ {
        self.counts.iter().map(|(a, n)| (*a, *n))
    }

    /// How many rows name `a`: 0 for an account no row names.
    pub fn count(&self, a: AccountId) -> u32 {
        self.counts.get(&a).copied().unwrap_or(0)
    }

    fn add(&mut self, a: Option<AccountId>, by: i64) {
        let Some(a) = a else { return };
        let n = self.counts.entry(a).or_insert(0);
        *n = (i64::from(*n) + by).max(0) as u32;
        if *n == 0 {
            self.counts.remove(&a);
        }
    }

    /// A row of `table` changes from `old` to `new` (`graftyard_fold::Store::wrote`).
    pub fn wrote(&mut self, table: &str, key: &[Val], old: Option<&Stored>, new: Option<&Stored>) {
        if self.kept()
            && let Some((from, to)) = named_change(table, key, old, new)
        {
            self.moved(from, to);
        }
    }

    /// One row stops naming `from` and names `to` instead (`named_change`), if the counts are kept at all.
    pub fn moved(&mut self, from: Option<AccountId>, to: Option<AccountId>) {
        if self.kept() {
            self.add(from, -1);
            self.add(to, 1);
        }
    }

    /// Whether `apply` moves the counts: they were built or read for some state of the tier and followed it since.
    pub fn kept(&self) -> bool {
        self.at.is_some()
    }

    /// The tier's entry the counts stand at, while kept.
    pub fn at(&self) -> Option<Index> {
        self.at
    }

    /// `apply` finished entry `index` (`graftyard_fold::Store::applied`).
    pub fn applied(&mut self, index: Index) {
        self.at = self.at.filter(|a| a.0 + 1 == index.0).map(|_| index);
    }

    /// Whether the counts are the tier's at `applied`.
    pub fn current(&self, applied: Index) -> bool {
        self.at == Some(applied)
    }

    pub fn accounts(&self) -> impl Iterator<Item = AccountId> + '_ {
        self.counts.keys().copied()
    }
}

/// The accounts a request's replies name, as the edge read them: the owner's `Authz` fold for permissions and the
/// owner's kind, the logins it knows (the owner's, from the request path, and each account's `AccountLogin` row on
/// its `account_shard`, F50), and the signed-in account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HostedDir {
    pub home: Option<RepoRef>,
    /// In the raft codec, as hex: the fold's maps have tuple and struct keys, which JSON cannot hold.
    #[serde(with = "authz_hex")]
    pub authz: Option<AuthzFold>,
    pub logins: BTreeMap<i64, String>,
    pub viewer: Option<AccountId>,
    /// The install's `Authz(Genesis.account)` fold, for `AgentApp` rows. The edge reads it only for a reply under the
    /// agent media type and for a GraphQL document that names `suggestedActors` or `agentAssignment`, and it never
    /// crosses the binding, so a `Render` is the same bytes with or without it.
    #[serde(skip)]
    pub install: Option<AuthzFold>,
    /// The selections of a narrow read's member (`crate::narrow::Picks`); none on a whole-tier read. Never crosses the
    /// binding: a write's leader renders over its own whole tiers.
    #[serde(skip)]
    pub picks: crate::narrow::Picks,
    /// The git cache's counts for the (base tip, head) pairs the edge read from the shard (`/ui/compare`). A pair it
    /// did not read counts 0 and is recorded in `asked`, so the edge reads the pairs a render asked for and renders
    /// again. Cells, so the edge fills them while a `Repo` over this directory is borrowed.
    #[serde(skip)]
    pub compares: std::cell::RefCell<Vec<((ObjectId, ObjectId), Compare)>>,
    #[serde(skip)]
    pub asked: std::cell::RefCell<Vec<(ObjectId, ObjectId)>>,
    /// Whether the edge's install enabled 32.37 (`Directory::milestones`). Absent, and so off, until it is, so a
    /// render's bytes are unchanged before then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub milestones: bool,
    /// The site admins (`graftyard_identity::site_admin`) among the install's org admins, as the edge read the
    /// install's `Authz` (M7-WP13), so a write's leader renders `site_admin` as the edge's reads do. Absent when empty.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub site_admins: BTreeSet<i64>,
    /// Another repository of the network a `createPullRequest` names as its head (`graphql::fork_head`), with that
    /// head branch's tip, which the edge read fresh on the head's own group before planning. Never crosses the
    /// binding: only the plan reads it, and the leader's render names the head by `PullHead`.
    #[serde(skip)]
    pub heads: Vec<(RepoRef, RefName, ObjectId)>,
    /// Other repositories of the network a render names, by owner and name: a fork pull request's head (F273). The
    /// edge reads the ones a render asked for (`repos_asked`) and renders again, and they cross the binding, so a
    /// write's reply rendered on the leader names the same head. Absent until a render names one, so other bytes
    /// are unchanged.
    /// Each with whether its owner is an organization.
    #[serde(default, skip_serializing_if = "none_read")]
    pub repos: std::cell::RefCell<Vec<(RepoRef, bool)>>,
    /// The repositories `Directory::repo` was asked for and could not answer.
    #[serde(skip)]
    pub repos_asked: std::cell::RefCell<Vec<RepoId>>,
}

fn none_read(repos: &std::cell::RefCell<Vec<(RepoRef, bool)>>) -> bool {
    repos.borrow().is_empty()
}

mod authz_hex {
    use graftyard_identity::AuthzFold;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(a: &Option<AuthzFold>, s: S) -> Result<S::Ok, S::Error> {
        match a {
            Some(a) => {
                let b = graftyard_raft::codec::to_bytes(a);
                s.serialize_some(&b.iter().map(|x| format!("{x:02x}")).collect::<String>())
            }
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<AuthzFold>, D::Error> {
        let Some(h) = Option::<String>::deserialize(d)? else { return Ok(None) };
        let b: Option<Vec<u8>> =
            (0..h.len()).step_by(2).map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok()).collect();
        let b = b.ok_or_else(|| serde::de::Error::custom("authz is not hex"))?;
        graftyard_raft::codec::from_bytes(&b).map(Some).map_err(serde::de::Error::custom)
    }
}

impl Directory for HostedDir {
    /// The login the edge read for the account, or the owner's of a repository it read for a render (`repos`).
    fn login(&self, id: AccountId) -> Option<String> {
        self.logins
            .get(&id.0.0)
            .cloned()
            .or_else(|| self.repos.borrow().iter().find(|r| r.0.owner_id == id).map(|r| r.0.owner.clone()))
    }
    fn name(&self, _: AccountId) -> Option<String> {
        None
    }
    fn is_org(&self, id: AccountId) -> bool {
        self.authz.as_ref().is_some_and(|a| a.owner() == Some(id) && a.opened() == Some(AccountKind::Org))
            || self.repos.borrow().iter().any(|(r, org)| *org && r.owner_id == id)
    }
    fn by_login(&self, login: &str) -> Option<AccountId> {
        self.logins.iter().find(|(_, l)| l.eq_ignore_ascii_case(login)).map(|(id, _)| AccountId(DbId(*id)))
    }
    fn permission(&self, id: AccountId) -> Option<RepoPermission> {
        let (a, home) = (self.authz.as_ref()?, self.home.as_ref()?);
        let user = UserId(id);
        if a.is_admin(user) { Some(RepoPermission::Admin) } else { a.grant(home.id, user) }
    }
    /// The home repository, a fork head the edge read for a plan (`heads`), or one it read for a render (`repos`); any
    /// other is recorded in `repos_asked` for the edge to read.
    fn repo(&self, id: RepoId) -> Option<RepoRef> {
        let found = self
            .home
            .clone()
            .filter(|h| h.id == id)
            .or_else(|| self.heads.iter().find(|h| h.0.id == id).map(|h| h.0.clone()))
            .or_else(|| self.repos.borrow().iter().find(|h| h.0.id == id).map(|h| h.0.clone()));
        if found.is_none() {
            let mut asked = self.repos_asked.borrow_mut();
            if !asked.contains(&id) {
                asked.push(id);
            }
        }
        found
    }
    /// A fork head's tip, as the edge read it on the head's group (`heads`); none for any other ref.
    fn ref_of(&self, repo: RepoId, name: &RefName) -> Option<ObjectId> {
        self.heads.iter().find(|h| h.0.id == repo && h.1 == *name).map(|h| h.2)
    }
    fn workspace(&self) -> Option<graftyard_identity::WorkspaceMode> {
        self.authz.as_ref().map(|a| a.policy().agents_workspace)
    }
    fn heads_by_owner(&self, login: &str) -> Option<RepoRef> {
        self.heads.iter().find(|h| h.0.owner.eq_ignore_ascii_case(login)).map(|h| h.0.clone())
    }
    fn team(&self, _: DbId) -> Option<(String, String, String)> {
        None
    }
    fn viewer(&self) -> Option<AccountId> {
        self.viewer
    }
    /// The git cache's counts the edge read for the pair (`compares`), or 0 for a pair it did not read, which is then
    /// recorded in `asked`.
    fn compare(&self, base: ObjectId, head: ObjectId) -> Compare {
        match self.compares.borrow().iter().find(|(k, _)| *k == (base, head)) {
            Some((_, c)) => *c,
            None => {
                let mut asked = self.asked.borrow_mut();
                if !asked.contains(&(base, head)) {
                    asked.push((base, head));
                }
                Compare::default()
            }
        }
    }
    fn agent_app(&self, app: graftyard_identity::AppId) -> bool {
        self.install.as_ref().is_some_and(|a| a.agent_app(app).is_some())
    }
    fn owner_authz(&self) -> Option<&AuthzFold> {
        self.authz.as_ref()
    }
    fn install_authz(&self) -> Option<&AuthzFold> {
        self.install.as_ref()
    }
    fn milestones(&self) -> bool {
        self.milestones
    }
    fn site_admin(&self, id: AccountId) -> bool {
        self.site_admins.contains(&id.0.0)
    }
    fn pick(&self, key: &str, select: &mut dyn FnMut() -> crate::view::Pick) -> crate::view::Pick {
        self.picks.get(key, select)
    }
}

// ---- rendering a write's reply on the member ----

/// Which reply a committed issue command renders.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum What {
    /// A GraphQL mutation: its document and variables, its root field, and the issue it is about.
    Graphql {
        query: String,
        variables: Value,
        field: String,
        subject: Option<u32>,
    },
    ReleaseCreated,
    ReleaseUpdated,
    Deleted,
    LfsVerified,
    LfsLocked,
    /// The lock as it was before the command deleted it.
    LfsUnlocked {
        lock: Value,
    },
    /// `PUT /repos/{o}/{r}/pulls/{n}/merge`.
    RestMerge,
    /// `POST /repos/{o}/{r}/statuses/{sha}`: the status's commit and id.
    StatusCreated {
        sha: ObjectId,
        id: i64,
    },
    /// `POST /repos/{o}/{r}/labels`.
    LabelCreated,
    /// `PUT /api/graftyard/v1/repos/{o}/{r}/agents/policy`.
    AgentPolicy,
    /// `POST /api/graftyard/v1/repos/{o}/{r}/insights` (AM4-WP2): 201 when the entry wrote the row, 200 when it was
    /// unchanged, 409 for a moved head. The put rides here so the leader renders the reply without the request.
    Insight {
        put: Box<graftyard_git::insights::InsightPut>,
    },
    /// A task command under `/api/graftyard/v1/repos/{o}/{r}/tasks` (`crate::tasks`): 201 for a create, else 200. The
    /// caller's `contents: read` says whether the reply carries `prompt`.
    Task {
        created: bool,
        contents: bool,
    },
    /// `rest:repos` (`crate::repos`): a create's 201 with `Location`, or an update's 200, both `full-repository`.
    RepoSaved {
        created: bool,
    },
    /// gh's GraphQL `createRepository` (`crate::repos::create_payload`).
    RepoCreatedGraphql {
        query: String,
        variables: Value,
    },
    /// A lease command under `/api/graftyard/v1/repos/{o}/{r}/leases` (`crate::leases`): 201 for an acquire, 200 for
    /// a renew, 204 for a release.
    Lease {
        created: bool,
    },
    /// `POST`, `PUT`, `DELETE /repos/{o}/{r}/issues/{n}/labels[/{name}]` (`crate::rest::plan_issue_labels`): the
    /// issue's labels, or 204 when `empty` (a `DELETE` of every label).
    IssueLabels {
        n: u32,
        empty: bool,
    },
    /// `POST /repos/{o}/{r}/hooks` (201 with `Location`) and `PATCH .../hooks/{id}` (200): GHES's `hook` object
    /// (`crate::webhooks::hook_json`), secret masked. M4-WP1, format 32.16.
    Hook {
        created: bool,
    },
    /// POST /repos/{o}/{r}/pulls/{n}/comments.
    ReviewCommentCreated {
        n: u32,
    },
    /// POST /repos/{o}/{r}/check-runs. The 201 renders the id `decide` assigned, from the `&Acked`; `id` is the id an
    /// `lf4-rest-2` edge minted for its `RecordCheck`, which acks none, and 0 from a later edge.
    CheckRunCreated {
        id: i64,
    },
    /// An Actions secret or variable write (M4-WP3, format 32.23): 201 `{}` for a new name (`IssueOut::Created`), else 204,
    /// GitHub's codes for `PUT .../secrets/{name}`, `POST .../variables`, and `PATCH`/`DELETE` [doc: GHES 3.22 REST,
    /// "Actions secrets" and "Actions variables"]. A variable create on a taken name is 409, which `gh variable set`
    /// takes as "PATCH instead" [measured: cli/cli `pkg/cmd/variable/set/http.go`].
    ActionsConfig,
    /// `PUT` and `DELETE /repos/{o}/{r}/branches/{branch}/protection` (`crate::protection`): 200 with the
    /// `protected-branch` object, or 204 for a delete.
    Protection {
        branch: String,
        /// `POST` (`Some(true)`) or `DELETE` (`Some(false)`) `/protection/required_signatures` (M7-WP11): 200 with
        /// `protected-branch-admin-enforced`, or 204. Absent from every other protection write, which keeps its bytes.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signatures: Option<bool>,
    },
    /// `POST /repos/{o}/{r}/issues`: 201 with the pinned `issue` object and `Location` (`bf77-routes`).
    IssueCreated,
    /// An `Assign` (F20, format 32.30): REST `POST`/`DELETE .../issues/{n}/assignees` and an assignees-only issue
    /// `PATCH`, the issue after the entry: 201 for `POST` (`created`), 200 otherwise. F141's single-field issue `PATCH`
    /// (a title or body `Change`) renders the same 200, so a member that reads 32.33 renders it with no new variant.
    IssueAssigned {
        n: u32,
        created: bool,
    },
    /// `POST /repos/{o}/{r}/issues/{n}/comments` (F137, format 32.32): 201 with the pinned `issue-comment` and
    /// `Location`.
    IssueCommentCreated {
        n: u32,
    },
    /// `PATCH /repos/{o}/{r}/issues/{n}` (F137, format 32.35 for a multi-field `Edit`): 200 with the pinned `issue`.
    IssueUpdated {
        n: u32,
    },
    /// `PATCH /repos/{o}/{r}/issues/comments/{id}` (F137, format 32.35): 200 with the pinned `issue-comment`.
    IssueCommentUpdated {
        id: i64,
    },
    /// `PUT` and `DELETE /repos/{o}/{r}/issues/{n}/lock` (F137, format 32.35): 204, refused with the issue routes'
    /// errors.
    IssueLocked,
    /// `PATCH /repos/{o}/{r}/labels/{name}` (F137, format 32.36): 200 with the pinned `label` as it is after the entry.
    LabelUpdated {
        id: i64,
    },
    /// `POST /repos/{o}/{r}/milestones` (201 with `Location`, `created`) and `PATCH .../milestones/{n}` (200): the
    /// pinned `milestone` after the entry (format 32.37).
    MilestoneSaved {
        created: bool,
    },
    /// `POST /repos/{o}/{r}/pulls` (F264, format 32.52): 201 with the pinned `pull-request` and `Location`.
    PullCreated,
}

/// The render request an issue command carries to its leader.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Render {
    pub host: String,
    pub isolation: bool,
    pub dir: HostedDir,
    pub what: What,
    /// The documentation path a refused `What::Deleted` names (`rest/issues/labels#delete-a-label`), for a route that
    /// is not a release's; `None` keeps the releases page. Absent from a render an older edge sent, and ignored by an
    /// older member, so it needs no format: only a refusal's `documentation_url` reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// A reply as it crosses the binding: its status, its handler headers, and its JSON body, if any.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Option<Value>,
}

impl WireReply {
    pub fn of(r: &Reply) -> WireReply {
        WireReply {
            status: r.status,
            headers: r.headers.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            body: match &r.body {
                Body::Json(v) => Some(v.clone()),
                _ => None,
            },
        }
    }

    /// Back to a `Reply`. Only the header names a handler sets are carried.
    pub fn reply(&self) -> Reply {
        let mut r = match &self.body {
            Some(v) => Reply::json(self.status, v.clone()),
            None => Reply::empty(self.status),
        };
        for (k, v) in &self.headers {
            if let Some(name) = HANDLER_HEADERS.iter().find(|h| h.eq_ignore_ascii_case(k)) {
                r = r.with(name, v.clone());
            }
        }
        r
    }
}

const HANDLER_HEADERS: &[&str] =
    &["content-type", "content-disposition", "etag", "link", "location", "www-authenticate"];

fn graphql(v: Value) -> WireReply {
    WireReply::of(&Reply::json(200, v))
}

/// A refused GraphQL mutation's reply. A credential refusal is HTTP 401 with GitHub's `{"message": "Bad credentials"}`
/// body, as the edge answers a token it refuses at the front, so a revoked token gets the same answer whether the
/// edge or the leader refused it (`write-identity`); every other refusal is GraphQL's error shape at 200.
fn graphql_refused(v: Value, credential: bool) -> WireReply {
    WireReply::of(&Reply::json(if credential { 401 } else { 200 }, v))
}

/// An issue command's render with the owner's `Authz` filled in (`decisions/DECISIONS.md`, "`leader-render`"): the
/// edge's own, when its render carries one, else the leader's `Authz` dependency for the command's entry
/// (`IssueCallOut::authz`). Where it came from, `"render"` or `"dep"`, which the member's answer names; `None` when
/// neither has one, and the reply renders without it.
pub fn fill_authz(render: &mut Render, dep: Option<&AuthzFold>) -> Option<&'static str> {
    if render.dir.authz.is_some() {
        return Some("render");
    }
    render.dir.authz = Some(dep?.clone());
    Some("dep")
}

/// Whether a committed issue command's answer (`{"ok": {"out": {"issue": ..}}}`) was rendered by a member that names no
/// `Authz` source (`fill_authz`): a member built before `leader-render`, which rendered a first send's render as it
/// came, with no owner `Authz`. The edge then asks `outcome_by_request` with the whole render.
pub fn rendered_without_authz(done: &Value) -> bool {
    done.pointer("/ok/out/issue").is_some() && done.pointer("/ok/out/issue/authz").is_none()
}

/// The reply to a committed issue command, from its `&Acked` and the leader's tiers after the entry applied.
pub fn render_ok(render: &Render, acked: &Acked<IssueOut>, core: &dyn Read, meta: &dyn Read) -> WireReply {
    let Some(at) = render.dir.home.clone() else { return WireReply::of(&Reply::error(500, "no repository", "rest")) };
    let Ok(host) = Host::new(&render.host, render.isolation) else {
        return WireReply::of(&Reply::error(500, "bad host", "rest"));
    };
    let r = Repo { host: &host, at, core, meta, dir: &render.dir };
    match &render.what {
        What::Graphql { query, variables, field, subject } => {
            match Request::parse(query, variables.as_object().cloned(), None) {
                Ok(req) => graphql(crate::graphql::render_payload(&req, field, subject.map(IssueNumber), acked, &r)),
                Err(e) => graphql(json!({ "errors": [e.json()] })),
            }
        }
        What::ReleaseCreated => WireReply::of(&crate::release::created(acked, &r)),
        What::ReleaseUpdated => WireReply::of(&crate::release::updated(acked, &r)),
        What::Deleted => WireReply::of(&crate::release::deleted(acked)),
        What::LfsVerified => WireReply::of(&crate::lfs::verified(acked)),
        What::LfsLocked => WireReply::of(&crate::lfs::locked(acked, &r)),
        What::LfsUnlocked { lock } => WireReply::of(&crate::lfs::unlocked(acked, lock.clone())),
        What::RestMerge => WireReply::of(&Reply::error(500, "a merge rendered as an issue command", "rest")),
        What::StatusCreated { sha, id } => WireReply::of(&crate::rest::status_created(acked, &r, *sha, *id)),
        What::LabelCreated => WireReply::of(&crate::rest::label_created(acked, &r)),
        What::LabelUpdated { id } => WireReply::of(&crate::rest::label_updated(&r, *id)),
        What::MilestoneSaved { created } => WireReply::of(&crate::rest::milestone_saved(acked, &r, *created)),
        What::AgentPolicy => {
            WireReply::of(&Reply::json(200, crate::agents::policy_json(&graftyard_git::tiers::agent_policy(core))))
        }
        What::Task { created, contents } => {
            // The state as the owner's `Authz` the edge read gives it, at the task's own update time: the command
            // just wrote it, so it is not idle.
            let Some(owner) = render.dir.authz.as_ref() else {
                return WireReply::of(&Reply::error(503, "the owner's Authz was not read", "rest"));
            };
            let at = match &acked.out {
                IssueOut::Task(id) => graftyard_git::task::task_core(core, id).map_or(Timestamp(0), |t| t.updated),
                _ => Timestamp(0),
            };
            let reader = crate::tasks::Reader { metadata: true, contents: *contents };
            WireReply::of(&crate::tasks::render_ok(&r, owner, at, acked, *created, reader))
        }
        What::RepoSaved { created } => WireReply::of(&crate::repos::saved(acked, &r, *created)),
        What::RepoCreatedGraphql { query, variables } => {
            match Request::parse(query, variables.as_object().cloned(), None) {
                Ok(req) => graphql(crate::repos::create_payload(acked, &req, &r)),
                Err(e) => graphql(json!({ "errors": [e.json()] })),
            }
        }
        What::Lease { created } => {
            let Some(owner) = render.dir.authz.as_ref() else {
                return WireReply::of(&Reply::error(503, "the owner's Authz was not read", "rest"));
            };
            // Rendered at the lease's grant or renewal time, which the command just wrote, so it reads live.
            let at = match &acked.out {
                IssueOut::Lease(id) => graftyard_git::lease::lease_row(core, *id).map_or(Timestamp(0), |row| {
                    if *created { row.lease.granted } else { Timestamp(row.lease.expires.0.saturating_sub(1)) }
                }),
                _ => Timestamp(0),
            };
            WireReply::of(&crate::leases::render_ok(&r, owner, at, acked, *created))
        }
        What::IssueLabels { n, empty } => WireReply::of(&crate::rest::issue_labels_ok(&r, *n, *empty)),
        What::Hook { created } => WireReply::of(&crate::webhooks::saved(acked, &r, *created)),
        What::ReviewCommentCreated { n } => WireReply::of(&crate::rest::review_comment_created(acked, &r, *n)),
        What::CheckRunCreated { id } => WireReply::of(&crate::rest::check_run_created(acked, &r, *id)),
        // GitHub's 201 carries `{}`, and go-gh decodes every non-204 body, so an empty one fails `gh secret set`
        // [measured: gh 2.102.1, "unexpected end of JSON input"].
        What::Protection { branch, signatures: Some(on) } => {
            WireReply::of(&crate::protection::signatures_saved(&r, branch, *on))
        }
        What::Protection { branch, signatures: None } => WireReply::of(&crate::protection::saved(acked, &r, branch)),
        What::IssueCreated => WireReply::of(&crate::rest::issue_created(acked, &r)),
        What::PullCreated => WireReply::of(&crate::rest::pull_created(acked, &r)),
        What::IssueAssigned { n, created } => WireReply::of(&crate::rest::issue_assigned(&r, *n, *created)),
        What::IssueCommentCreated { n } => WireReply::of(&crate::rest::issue_comment_created(acked, &r, *n)),
        What::IssueUpdated { n } => WireReply::of(&crate::rest::issue_updated(&r, *n)),
        What::IssueCommentUpdated { id } => WireReply::of(&crate::rest::issue_comment_updated(&r, *id)),
        What::IssueLocked => WireReply::of(&Reply::empty(204)),
        What::ActionsConfig => WireReply::of(&match acked.out {
            IssueOut::Created => Reply::json(201, serde_json::json!({})),
            _ => Reply::empty(204),
        }),
        What::Insight { put } => WireReply::of(&crate::agents::insight_ok(put, acked.out == IssueOut::Created)),
    }
}

/// The reply to a refused issue command.
pub fn render_err(render: &Render, e: &IssueErr) -> WireReply {
    match &render.what {
        What::Graphql { field, .. } => {
            graphql_refused(crate::graphql::refused_field(field, e), matches!(e, IssueErr::Unauthorized(_)))
        }
        What::Deleted => WireReply::of(&match &render.doc {
            Some(doc) => crate::release::refused(e).with_doc(doc),
            None => crate::release::refused(e),
        }),
        What::ReleaseCreated | What::ReleaseUpdated => WireReply::of(&crate::release::refused(e)),
        What::LfsVerified => WireReply::of(&crate::lfs::not_verified()),
        What::LfsLocked | What::LfsUnlocked { .. } => WireReply::of(&crate::lfs::refused(e)),
        What::RestMerge | What::StatusCreated { .. } => WireReply::of(&crate::release::refused(e)),
        What::LabelCreated => WireReply::of(&crate::rest::label_refused(e)),
        What::LabelUpdated { .. } => WireReply::of(&crate::rest::label_update_refused(e)),
        What::MilestoneSaved { created } => WireReply::of(&crate::rest::milestone_refused(e, *created)),
        What::AgentPolicy => WireReply::of(&crate::release::refused(e)),
        What::Insight { .. } => WireReply::of(&crate::agents::insight_refused(e)),
        What::Task { .. } => WireReply::of(&crate::tasks::refused(e)),
        What::RepoSaved { .. } => WireReply::of(&crate::repos::refused(e)),
        What::RepoCreatedGraphql { .. } => graphql(crate::graphql::refused_field("createRepository", e)),
        What::Lease { .. } => WireReply::of(&crate::leases::refused(None, e)),
        What::IssueLabels { .. } => WireReply::of(&crate::rest::issue_labels_refused(e)),
        What::Hook { .. } => WireReply::of(&crate::webhooks::refused(e)),
        What::ReviewCommentCreated { .. } => WireReply::of(&crate::rest::write_refused(
            e,
            "rest/pulls/comments#create-a-review-comment-for-a-pull-request",
        )),
        What::CheckRunCreated { .. } => {
            WireReply::of(&crate::rest::write_refused(e, "rest/checks/runs#create-a-check-run"))
        }
        What::Protection { .. } => WireReply::of(&crate::protection::refused(e)),
        What::IssueCreated => WireReply::of(&crate::rest::issue_create_refused(e)),
        What::PullCreated => WireReply::of(&crate::rest::pull_create_refused(e)),
        What::IssueAssigned { .. } => WireReply::of(&crate::rest::issue_assign_refused(e)),
        What::IssueCommentCreated { .. } => WireReply::of(&crate::rest::issue_comment_refused(e)),
        What::IssueUpdated { .. } => WireReply::of(&crate::rest::issue_edit_refused(e)),
        What::IssueCommentUpdated { .. } => WireReply::of(&crate::rest::issue_comment_edit_refused(e)),
        What::IssueLocked => WireReply::of(&crate::rest::issue_lock_refused(e)),
        What::ActionsConfig => WireReply::of(&match e {
            IssueErr::Exists => Reply::error(409, "Already exists", "rest/actions/variables"),
            e => crate::webhooks::refused(e),
        }),
    }
}

// ---- merges ----

/// The reply to a committed merge command, from its `&Acked` and the leader's core tier after the entry applied: the
/// GraphQL payload, or REST's `pull-request-merge-result`.
pub fn render_merge_ok(
    render: &Render,
    acked: &Acked<graftyard_git::merge::MergeCmdOut>,
    core: &dyn Read,
) -> WireReply {
    use graftyard_git::merge::{MergeCmdOut, MergeOut};
    let Some(at) = render.dir.home.clone() else { return WireReply::of(&Reply::error(500, "no repository", "rest")) };
    let Ok(host) = Host::new(&render.host, render.isolation) else {
        return WireReply::of(&Reply::error(500, "bad host", "rest"));
    };
    let meta = MemStore::default();
    let r = Repo { host: &host, at, core, meta: &meta, dir: &render.dir };
    match (&render.what, &acked.out) {
        (What::RestMerge, MergeCmdOut::Merged(o)) => WireReply::of(&Reply::json(
            200,
            json!({ "sha": o.merge_commit.hex(), "merged": true, "message": "Pull Request successfully merged" }),
        )),
        (What::Graphql { query, variables, field, subject }, out) => {
            match Request::parse(query, variables.as_object().cloned(), None) {
                Ok(req) => graphql(match out {
                    MergeCmdOut::Merged(o) => crate::graphql::render_merge(&req, &acked.map(|_| MergeOut { ..*o })),
                    _ => crate::graphql::render_queued(
                        &req,
                        field,
                        IssueNumber(subject.unwrap_or(0)),
                        &acked.map(|_| ()),
                        &r,
                    ),
                }),
                Err(e) => graphql(json!({ "errors": [e.json()] })),
            }
        }
        _ => WireReply::of(&Reply::error(500, "a merge reply of another kind", "rest")),
    }
}

/// The reply to a refused merge command: GraphQL's error with GitHub's text, or REST's 405, 409, 403, or 404.
pub fn render_merge_err(render: &Render, e: &graftyard_git::merge::MergeError) -> WireReply {
    match &render.what {
        What::Graphql { field, .. } => graphql_refused(
            crate::graphql::refused_merge_field(field, e),
            matches!(e, graftyard_git::merge::MergeError::Unauthorized(_)),
        ),
        _ => WireReply::of(&crate::rest::refused_merge(e)),
    }
}
