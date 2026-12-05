//! The leader's `LOG_MAX_BYTES` archive alarm (`design/DESIGN.md`, Shape, `LOG_MAX_BYTES` and "Packs";
//! `build/BUILD-PLAN.md`, AM1-WP1, "the leader's archive alarm that calls `archive_due`"). The decisions are
//! `graftyard_git::log_archive`'s, tested in memory on real members; this module is its host:
//!
//! - **When.** Each alarm of a leading repository member, after the snapshot writer's work, starts one run unless one
//!   is in flight on this member. A run sums the stored log above the last archive at most once a minute
//!   (`SUM_EVERY_MS`), so an idle or small group pays one SQLite aggregate a minute, and nothing when not leading.
//! - **Promote.** A due range no `Promoted` covers is promoted first: this site's git cache shard of the network
//!   catches up and answers `/promote` for the SHA-256s of the range's packs, then `/validate`s the result, which
//!   `PackStore::place` puts in the placement's buckets; `Promoted` is recorded and the pack and the range's stored
//!   packs are marked `Committed`.
//! - **Archive.** The covered part of the range, in pieces of `ARCHIVE_RANGE_MAX` bytes, goes create-only to two
//!   buckets of the record's sites, and `Archived` is recorded. Members truncate once the key is in two buckets
//!   (`Host::truncate`), and an installing member or the fold audit reads the entries back (`crate::load`).
//! - **Idempotent.** Request ids come from the range and the object's digest, so a run re-sent after a lost answer
//!   or a new leadership is answered from the `request` row and records nothing twice.
//!
//! The run is spawned, not awaited, so the alarm's Raft tick is never held behind the shard or R2. A run drains: it
//! takes steps one after another until nothing is due or `DRAIN_FOR` has passed, and each step commits on its own, so
//! a run cut off anywhere keeps every step before it. A run that fails notes why in the member's alarms and is
//! retried on a later alarm. One step that outlasts `STEP_FOR` is abandoned; a fixed deadline on the whole run
//! (`RUN_FOR`, 120 s) stopped B0-30's archive for good once each promotion's validate went to a cold shard
//! (`tests/am1/results/b0-30.md`, "Verdict").

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use graftyard_git::log_archive::{self, ARCHIVE_RANGE_MAX, ARCHIVE_SLACK, ArchiveHost, PROMOTE_MAX, Run, Step, View};
use graftyard_git::{self as git, Bucket as _, PackIndex, PackRef, PutNew};
use graftyard_raft::{Format, Index, RequestId, Role};
use graftyard_types::{ChainId, Digest, NetworkId, SiteId, Timestamp, Ulid};
use worker::wasm_bindgen_futures::spawn_local;
use worker::*;

use crate::family::Repo;
use crate::host::{Host, blob, int, rows};
use crate::{SiteEnv, now_ms};

/// How often a leader sums its stored log's bytes to ask whether an archive is due [guess].
const SUM_EVERY_MS: u64 = 60_000;
// A log that passes the archive's trigger just after a sum grows one `SUM_EVERY_MS` more before a run starts: the
// trigger sits below the cap by more than that at the rate the band is sized for (`log_archive::ARCHIVE_SLACK`).
const _: () = assert!(
    graftyard_fold::LOG_MAX_BYTES / ARCHIVE_SLACK / 2
        > log_archive::DESIGN_LOG_BYTES_PER_S * (SUM_EVERY_MS + BUSY_MS as u64) / 1_000
);
/// After a run that did work, the next alarm comes this soon, so a due range drains piece by piece.
const BUSY_MS: i64 = 200;
/// A run starts no new step after this long [guess], so a member's isolate is not held by one drain for ever.
const DRAIN_FOR_MS: u64 = 90_000;
/// One step that has not finished in this long is abandoned [guess]: a shard's catch-up behind it saves its cursor
/// piece by piece, so the next step resumes the work. Over a push's 180 s, because a promotion waits on the same
/// catch-up a push would.
const STEP_FOR: std::time::Duration = std::time::Duration::from_secs(600);

thread_local! {
    /// Test installs: the cap and range size in place of `LOG_MAX_BYTES` and `ARCHIVE_RANGE_MAX`, for this isolate
    /// (`/bench_seed {"archiveCap": {"max": n, "range": n}}`), so a hosted smoke archives without 2 GiB of log.
    #[cfg(feature = "test-faults")]
    static CAP: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
    /// Members of this isolate with a run in flight, by object name.
    static RUNNING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Members of this isolate whose last run stopped with work left, by object name, and when (`leader_due`).
    static LEFT: RefCell<std::collections::HashMap<String, u64>> = RefCell::new(Default::default());
    /// When each member last summed its log, by object name.
    static SUMMED: RefCell<std::collections::HashMap<String, u64>> = RefCell::new(Default::default());
    /// Each member's drain run, by object name, kept across the runs that continue it after `DRAIN_FOR_MS`, so a run
    /// that passed the trigger archives down to the floor (`log_archive::Run`).
    static RUN: RefCell<std::collections::HashMap<String, Run>> = RefCell::new(Default::default());
    /// Each member's running log view, by object name (`log_archive::LogTally`, F172), so a minute's view reads only
    /// the rows since the last one.
    static TALLY: RefCell<std::collections::HashMap<String, log_archive::LogTally>> = RefCell::new(Default::default());
}

/// Starts one run on a leading repository member, unless one is in flight or the log was summed under a minute ago
/// and the last run found nothing to do.
pub fn on_alarm(h: &Rc<Host<Repo>>) {
    let (key, from, to) = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else { return };
        if !matches!(c.join.chain, ChainId::Repo(_)) {
            return;
        }
        let fold = &c.m.group_fold().fold;
        (c.join.me.do_name.to_string(), fold.archived().map_or(0, |a| a.to.0), c.m.state().commit.0)
    };
    if RUNNING.with(|r| r.borrow().contains(&key)) {
        return;
    }
    let due = SUMMED.with(|s| s.borrow().get(&key).is_none_or(|at| now_ms() >= at + SUM_EVERY_MS));
    if !due {
        return;
    }
    RUNNING.with(|r| r.borrow_mut().insert(key.clone()));
    crate::alarm_steps::note_scan(&h.state.storage().sql(), &key, "archive", from, to, None);
    let w = Rc::downgrade(h);
    spawn_local(async move {
        let kept = RUN.with(|r| r.borrow().get(&key).copied()).or_else(|| w.upgrade().map(|h| stored_run(&h)));
        let mut run = kept.unwrap_or_default();
        let r = match w.upgrade() {
            Some(h) => drain(&h, &mut run).await,
            None => Ok(Step::Idle),
        };
        if run.kept() != kept.unwrap_or_default().kept()
            && let Some(h) = w.upgrade()
        {
            store_run(&h, &run);
        }
        RUN.with(|r| r.borrow_mut().insert(key.clone(), run));
        RUNNING.with(|r| r.borrow_mut().remove(&key));
        LEFT.with(|l| match &r {
            Ok(Step::Idle) => l.borrow_mut().remove(&key),
            _ => l.borrow_mut().insert(key.clone(), now_ms()),
        });
        let Some(h) = w.upgrade() else { return };
        match r {
            // Nothing due: the next sum waits a minute.
            Ok(Step::Idle) => {
                SUMMED.with(|s| s.borrow_mut().insert(key, now_ms()));
            }
            // The drain stopped at its budget with work left: the next run starts at once.
            Ok(_) => h.arm_in(BUSY_MS),
            // A failed run is retried on its own a minute on: an idle leader arms no other alarm.
            Err(e) => {
                SUMMED.with(|s| s.borrow_mut().insert(key, now_ms()));
                note(&h, format!("archive: {e}"));
                h.arm_in(SUM_EVERY_MS as i64);
            }
        }
    });
}

/// The member's stored `Run::kept`, read once per isolate: a failed promotion's retry pacing outlives an isolate.
fn stored_run(h: &Rc<Host<Repo>>) -> Run {
    let q = "SELECT v FROM me WHERE k = 'archive_run'";
    rows(&h.state.storage().sql(), q, vec![])
        .ok()
        .and_then(|r| r.first().and_then(|r| crate::host::text(&r[0]).ok().and_then(|t| serde_json::from_str(t).ok())))
        .unwrap_or_default()
}

/// Stores `Run::kept`, only when it changed: a promotion failed, or a failed range promoted.
fn store_run(h: &Rc<Host<Repo>>, run: &Run) {
    let sql = h.state.storage().sql();
    let r = match serde_json::to_string(&run.kept()) {
        Ok(v) => sql.exec("INSERT OR REPLACE INTO me (k, v) VALUES ('archive_run', ?)", vec![v.into()]).map(|_| ()),
        Err(e) => Err(Error::RustError(e.to_string())),
    };
    if let Err(e) = r {
        note(h, format!("archive: storing the retry state: {e}"));
    }
}

/// Whether this member's last archive run as leader, within `LEFT_FOR`, stopped with a range still due or failed:
/// the next leader's work, so a member that has heard no leader since acts for it (`crate::host::keep_led`). From
/// this isolate's memory, so it costs no log sum; a reset member forgets it until it leads again, and a new leader's
/// own runs take it over.
pub fn leader_due(h: &Rc<Host<Repo>>) -> bool {
    let Some(key) = h.core.borrow().as_ref().map(|c| c.join.me.do_name.to_string()) else { return false };
    LEFT.with(|l| l.borrow().get(&key).is_some_and(|at| now_ms() < at + LEFT_FOR_MS))
}

/// How long a run that left work counts for `leader_due` [guess]: well past one election, and short enough that a
/// former leader whose work a quiet new leader finished stops probing it.
const LEFT_FOR_MS: u64 = 600_000;

/// Steps until nothing is due, a step fails, or `DRAIN_FOR_MS` has passed: the last step's result.
async fn drain(h: &Rc<Host<Repo>>, r: &mut Run) -> std::result::Result<Step, String> {
    let began = now_ms();
    loop {
        let t0 = now_ms();
        let (s, took) =
            crate::host::within(STEP_FOR, run(h, r)).await.unwrap_or_else(|| Err("a step timed out".into()))?;
        if s == Step::Idle {
            return Ok(s);
        }
        // The step's wall time and its entry's commit, which the drain's throughput bound is built from.
        console_log!("archive {s:?} in {} ms, commit {took} ms", now_ms() - t0);
        h.stats.borrow_mut().archive_steps += 1;
        if now_ms() >= began + DRAIN_FOR_MS {
            return Ok(s);
        }
        // Paced by the step's own entry, not its shard or bucket time (`crate::host::PACE`).
        Delay::from(crate::host::paced(took)).await;
    }
}

fn note(h: &Rc<Host<Repo>>, m: String) {
    console_error!("{m}");
    let mut s = h.stats.borrow_mut();
    if s.alarms.len() < 50 {
        s.alarms.push(format!("{} {m}", now_ms()));
    }
}

/// One step of the run, and how long its entry took to commit.
async fn run(h: &Rc<Host<Repo>>, r: &mut Run) -> std::result::Result<(Step, u64), String> {
    h.settled().await;
    let sql = h.state.storage().sql();
    let s = SiteHost { h, sql, recorded_ms: std::cell::Cell::new(0) };
    let (max, range) = cap();
    let step = log_archive::step(&s, r, max, range, PROMOTE_MAX).await?;
    Ok((step, s.recorded_ms.get()))
}

/// `LOG_MAX_BYTES` and `ARCHIVE_RANGE_MAX`, or a test install's override.
fn cap() -> (u64, u64) {
    #[cfg(feature = "test-faults")]
    if let Some(c) = CAP.with(|c| c.get()) {
        return c;
    }
    (graftyard_fold::LOG_MAX_BYTES, ARCHIVE_RANGE_MAX)
}

/// Test installs: sets or clears this isolate's cap override, and forgets when each member last summed its log so
/// the next alarm asks at once.
#[cfg(feature = "test-faults")]
pub fn set_cap(v: &serde_json::Value) -> serde_json::Value {
    let cap = v["max"].as_u64().map(|m| (m, v["range"].as_u64().unwrap_or(ARCHIVE_RANGE_MAX)));
    CAP.with(|c| c.set(cap));
    SUMMED.with(|s| s.borrow_mut().clear());
    serde_json::json!({ "archiveCap": cap })
}

struct SiteHost<'a> {
    h: &'a Rc<Host<Repo>>,
    sql: SqlStorage,
    /// How long the step's `record` waited for its entry.
    recorded_ms: std::cell::Cell<u64>,
}

impl SiteHost<'_> {
    /// Promote-ahead's bound, past which `View::unpromoted` need not count further.
    fn ahead_bound(&self) -> u64 {
        cap().0 / log_archive::PROMOTE_AHEAD
    }

    fn chain(&self) -> std::result::Result<(ChainId, graftyard_types::PlacementRecord), String> {
        let core = self.h.core.borrow();
        let c = core.as_ref().ok_or("not joined")?;
        Ok((c.join.chain, c.join.record.clone()))
    }

    fn network(&self) -> Option<NetworkId> {
        let core = self.h.core.borrow();
        let c = core.as_ref()?;
        let ChainId::Repo(repo) = c.join.chain else { return None };
        Some(git::tiers::network(&*c.m.group_fold().fold.core, repo))
    }

    /// The content sites' buckets of `record` (`PlacementRecord::content_sites`: never a Witness's, F317): the chain
    /// owner's for its archive objects, the network's for its packs' markers (F320).
    fn buckets(
        &self,
        record: &graftyard_types::PlacementRecord,
    ) -> std::result::Result<Vec<(SiteId, git::host::R2)>, String> {
        record
            .content_sites()
            .iter()
            .map(|s| Ok((*s, git::host::R2(self.h.env.bucket(&format!("BUCKET_{}", s.0)).map_err(|e| e.to_string())?))))
            .collect()
    }
}

/// How many forks the network chain lists, through its leader's `fresh`; 0 when it has no group, which the first
/// fork's `ForkAdded` creates.
async fn network_forks(env: &Env, n: NetworkId) -> std::result::Result<usize, String> {
    Ok(network_fold(env, n).await?.forks.len())
}

/// The network chain's fold through its leader's `fresh`; empty when it has no group yet.
async fn network_fold(env: &Env, n: NetworkId) -> std::result::Result<git::network::NetworkFold, String> {
    let owner = crate::member::repo_owner(env, n.root()).await?;
    let record = crate::member::owner_record(env, owner).await?;
    let site = crate::SiteEnv::read(env).map_err(|e| e.to_string())?;
    let b = graftyard_lookup::Bindings { env, sites: &site.sites };
    let q = serde_json::json!({ "q": { "dep": true } }).to_string();
    let Some((v, _, _)) = graftyard_lookup::call_opt(&b, ChainId::Network(n), &record, "/read", q.as_bytes()).await?
    else {
        return Ok(git::network::NetworkFold::new(n));
    };
    let bytes = v.get("value").and_then(serde_json::Value::as_str).and_then(crate::host::unhex).ok_or("no fold")?;
    graftyard_raft::codec::from_bytes(&bytes).map_err(|e| e.to_string())
}

/// F229: one member's `MemberRoots` from its leader (`{"gcRoots": true}`).
async fn member_roots(env: &Env, repo: graftyard_types::RepoId) -> std::result::Result<git::gc::MemberRoots, String> {
    let record = crate::release::record_for(env, ChainId::Repo(repo)).await?;
    let q = serde_json::json!({ "q": { "gcRoots": true } });
    let (v, _) = crate::lookup::call(env, ChainId::Repo(repo), &record, "/read", &q).await?;
    serde_json::from_value(v["value"].clone()).map_err(|e| format!("repo:{}: gcRoots: {e}", repo.0.0))
}

impl ArchiveHost for SiteHost<'_> {
    fn rollup(&self) -> bool {
        log_archive::rollup_enabled(self.h.env.var("GRAFTYARD_ROLLUP").ok().map(|v| v.to_string()).as_deref())
    }

    fn view(&self) -> Option<View> {
        let core = self.h.core.borrow();
        let c = core.as_ref().filter(|c| c.m.role() == Role::Leader)?;
        let fold = &c.m.group_fold().fold;
        let archived = Index(fold.archived().map_or(0, |a| a.to.0));
        let promoted = Index(fold.promoted().map_or(0, |p| p.to.0));
        // Pack bytes, not row bytes, counted only until past promote-ahead's bound. The rows come a page at a time and
        // are read to their end (`crate::logread`): a cursor left open failed the fold audit's `DROP TABLE` with
        // SQLITE_LOCKED. Only the rows the member's tally has not folded in are read (F172).
        let cols = format!(
            "length(row), CASE WHEN idx > {} AND length(row) < {} THEN row END",
            promoted.0,
            log_archive::SHORT_ROW
        );
        let rows = |after: Index| {
            crate::logread::log_after(&self.sql, &cols, after.0).map_while(|r| {
                let r = r.ok()?;
                Some((Index(int(&r[0]).ok()? as u64), int(&r[1]).ok()? as u64, blob(&r[2]).ok().map(|b| b.to_vec())))
            })
        };
        let key = c.join.me.do_name.to_string();
        let (commit, term) = (c.m.state().commit, c.m.term().0);
        let (total, unpromoted) = TALLY.with(|t| {
            t.borrow_mut().entry(key).or_default().view(term, archived, promoted, commit, self.ahead_bound(), rows)
        });
        Some(View::of(c.join.chain, fold, c.m.state().commit, total, unpromoted))
    }

    fn rows(&self, after: Index) -> std::result::Result<log_archive::Rows<'_>, String> {
        // Read a page at a time, so the walk stops within a page of the range without loading the log or leaving a
        // statement open (`crate::logread`).
        let it = crate::logread::log_after(&self.sql, "row", after.0);
        Ok(Box::new(it.map_while(|r| {
            let r = r.ok()?;
            Some((Index(int(&r[0]).ok()? as u64), blob(&r[1]).ok()?.to_vec()))
        })))
    }

    /// In a new invocation of this site script (`in_band`), not in this member: see `PROMOTE_PATH`.
    async fn promote(
        &self,
        sums: &[Digest],
        from: Index,
        to: Index,
        request: RequestId,
        warm: bool,
    ) -> std::result::Result<Option<PackRef>, String> {
        let (chain, record) = self.chain()?;
        let network = self.network();
        let p = Promote {
            chain,
            record,
            network,
            sums: sums.to_vec(),
            request,
            range: Some((from.0, to.0)),
            warm,
            roll: false,
            gc: None,
            into: None,
        };
        in_band(&self.h.env, &p).await
    }

    /// In a new invocation of this site script (`in_band`), through the same placement path as a promotion. A roll is
    /// always warm, so it never starts a stopped shard (`decisions/DECISIONS.md`, `roll-up`, "Who writes it").
    async fn roll(
        &self,
        sums: &[Digest],
        from: Index,
        to: Index,
        request: RequestId,
    ) -> std::result::Result<Option<PackRef>, String> {
        let (chain, record) = self.chain()?;
        let network = self.network();
        let p = Promote {
            chain,
            record,
            network,
            sums: sums.to_vec(),
            request,
            range: Some((from.0, to.0)),
            warm: true,
            roll: true,
            gc: None,
            into: None,
        };
        in_band(&self.h.env, &p).await
    }

    async fn gc_plan(&self, now: Timestamp) -> git::gc::Plan {
        let var = |k: &str| self.h.env.var(k).ok().map(|v| v.to_string());
        let on = git::gc::enabled(var("GRAFTYARD_GC").as_deref());
        // Expiry has its own switch, which a site day sets only after the edge day that enabled the push form with
        // `walked` (32.53): before it every push counts as walked 0, and after an expiring `Collect` each one that
        // names objects would be refused.
        let expiry = git::gc::enabled(var("GRAFTYARD_GC_EXPIRE").as_deref());
        let (plan, network) = {
            let core = self.h.core.borrow();
            let Some(c) = core.as_ref() else { return git::gc::Plan::Wait };
            let fold = &c.m.group_fold().fold;
            let ChainId::Repo(repo) = c.join.chain else { return git::gc::Plan::Wait };
            // BF-84 on a shared test install: `GRAFTYARD_GC_CHAINS=<repo id>,..` limits GC to those repositories, so
            // the row's switch does not start a run, and a shard, on every older network the install holds. A
            // product build ignores the variable.
            #[cfg(feature = "test-faults")]
            if let Some(only) = var("GRAFTYARD_GC_CHAINS")
                && !only.split(',').any(|r| r.trim().parse::<i64>().ok() == Some(repo.0.0))
            {
                return git::gc::Plan::Wait;
            }
            let network = git::tiers::network(&*fold.core, repo);
            // A fork's chain is never a network's only member (F229): it keeps every generation.
            if network.root() != repo {
                return git::gc::plan(&*fold.core, now, on, 2, expiry);
            }
            (git::gc::plan(&*fold.core, now, on, 1, expiry), network)
        };
        // A root may expire only while its network chain lists no fork (F229). The read happens only for a run that
        // would expire; one that fails keeps every generation for this run.
        let git::gc::Plan::Run { expire } = plan else { return plan };
        if expire.is_empty() || matches!(network_forks(&self.h.env, network).await, Ok(0)) {
            return git::gc::Plan::Run { expire };
        }
        git::gc::Plan::Run { expire: Vec::new() }
    }

    /// F229, on a root whose site runs network GC (`GRAFTYARD_GC_EXPIRE_NETWORK`, which a site day sets only after
    /// every site runs the release whose shards answer `x-graft-walked` with the root's cursor for a fork push): the
    /// network chain's forks, each member's roots from its leader, and `network_step` on this leader's fold. A read
    /// that fails is `None`, and the root's run expires nothing.
    async fn network_step(
        &self,
        root: &git::gc::RunInputs,
    ) -> Option<(Vec<graftyard_types::RepoId>, git::gc::NetworkStep)> {
        let on = git::gc::enabled(self.h.env.var("GRAFTYARD_GC_EXPIRE_NETWORK").ok().map(|v| v.to_string()).as_deref());
        if !on {
            return None;
        }
        let network = self.network()?;
        // Only the root runs the network's GC: a fork's own step keeps every generation (`gc_plan`, `members` 2).
        let me = {
            let core = self.h.core.borrow();
            core.as_ref().map(|c| c.join.chain)
        };
        if me != Some(ChainId::Repo(network.root())) {
            return None;
        }
        let fold = network_fold(&self.h.env, network).await.ok()?;
        if fold.forks.is_empty() {
            return None;
        }
        let forks: Vec<_> = fold.forks.keys().copied().collect();
        let mut members = Vec::new();
        for r in &forks {
            members.push(member_roots(&self.h.env, *r).await.ok()?);
        }
        let core = self.h.core.borrow();
        let c = core.as_ref().filter(|c| c.m.role() == Role::Leader)?;
        let step = git::gc::network_step(&*c.m.group_fold().fold.core, root.clone(), &members);
        Some((forks, step))
    }

    async fn commit_gc(
        &self,
        chain: ChainId,
        cmd: git::gc::GcCmd,
    ) -> std::result::Result<std::result::Result<Index, serde_json::Value>, String> {
        let record = crate::release::record_for(&self.h.env, chain).await?;
        let rid = cmd.request();
        let cmd = serde_json::to_value(git::repo::RepoCmd::Gc(cmd)).map_err(|e| e.to_string())?;
        let site = crate::SiteEnv::read(&self.h.env).map_err(|e| e.to_string())?;
        let b = graftyard_lookup::Bindings { env: &self.h.env, sites: &site.sites };
        let done = graftyard_lookup::commit_as(&b, chain, &record, rid, cmd).await?;
        match done.get("ok").and_then(|o| o.get("index")).and_then(serde_json::Value::as_u64) {
            Some(i) => Ok(Ok(Index(i))),
            None => Ok(Err(done)),
        }
    }

    fn gc_inputs(&self, expire: Vec<Index>) -> Option<git::gc::RunInputs> {
        let core = self.h.core.borrow();
        let c = core.as_ref().filter(|c| c.m.role() == Role::Leader)?;
        let fold = &c.m.group_fold().fold;
        let refs = fold.refs().into_iter().map(|(_, o)| o);
        Some(git::gc::RunInputs::read(&*fold.core, c.m.state().applied, refs, expire))
    }

    /// Both parts in new invocations of this site script (`in_band`), as a promotion's: each pack is validated and
    /// placed through `PackStore::place_promoted`.
    async fn gc_run(
        &self,
        inputs: &git::gc::RunInputs,
        request: RequestId,
    ) -> std::result::Result<Option<(PackRef, Option<PackRef>)>, String> {
        let (chain, record) = self.chain()?;
        let network = self.network();
        let body = inputs.shard_body();
        let part = |name: &str| Promote {
            chain,
            record: record.clone(),
            network,
            sums: Vec::new(),
            request,
            range: None,
            warm: false,
            roll: false,
            gc: Some((name.to_owned(), body.clone())),
            into: None,
        };
        let Some(live) = in_band(&self.h.env, &part("live")).await? else { return Ok(None) };
        let cruft = in_band(&self.h.env, &part("cruft")).await?;
        Ok(Some((live, cruft)))
    }

    fn wall_ms(&self) -> u64 {
        now_ms()
    }

    /// One timer turn, so the member's inputs and its Raft tick run between pieces of a promotion's read.
    async fn pause(&self) {
        Delay::from(std::time::Duration::from_millis(1)).await;
    }

    async fn mark(&self, pack: &PackRef, index: Index) {
        let Ok((chain, own)) = self.chain() else { return };
        let ChainId::Repo(_) = chain else { return };
        let Some(network) = self.network() else { return };
        // A pack's own `sites` say where its marker goes; the network's buckets are where those sites are (F320).
        let Ok(record) = crate::member::net_record(&self.h.env, chain, network, &own).await else { return };
        let Ok(raw) = self.buckets(&record) else { return };
        let refs: Vec<(SiteId, &git::host::R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
        let failed = git::mark_committed(&refs, network, pack, chain, index).await;
        self.h.stats.borrow_mut().marker_failures += failed as u32;
    }

    fn copies(&self) -> git::Copies {
        self.chain().map_or(git::Copies::TwoRegions, |(_, r)| git::Copies::of(&r))
    }

    /// The first two of the record's sites, as the bed's archive route put them; `Host::truncate` HEADs every
    /// site's bucket, so any two count.
    /// Both puts at once, from the same bytes: an archive step puts up to `ARCHIVE_PIECES` objects, and their puts are
    /// most of its time (`log_archive::PROMOTE_RANGES`).
    async fn put(&self, key: &str, bytes: &[u8], digest: Digest) -> std::result::Result<usize, String> {
        let (_, own) = self.chain()?;
        let buckets = self.buckets(&own)?;
        let puts = buckets.iter().take(2).map(|(_, b)| b.put_new(key, bytes, digest, &[]));
        let mut held = 0;
        for r in futures_util::future::join_all(puts).await {
            match r.map_err(|e| e.0)? {
                PutNew::Created => held += 1,
                PutNew::Exists(Some(d)) if d == digest => held += 1,
                PutNew::Exists(_) => {}
            }
        }
        Ok(held)
    }

    async fn record(
        &self,
        request: RequestId,
        format: Format,
        events: Vec<git::repo::RepoEvent>,
    ) -> std::result::Result<Index, String> {
        let rx = self.h.wait_recorded(request);
        let t0 = now_ms();
        let r = self.h.input(|m, t| m.record(t, request, format, events)).map_err(|e| e.to_string())?;
        r.map_err(|e| crate::host::call_error_json(&e).to_string())?;
        self.h.served();
        let r = crate::host::within(std::time::Duration::from_secs(10), rx).await;
        self.recorded_ms.set(self.recorded_ms.get() + (now_ms() - t0));
        match r {
            Some(Ok(Ok(index))) => Ok(index),
            Some(Ok(Err(e))) => Err(format!("not recorded: {}", crate::host::record_error_json(&e))),
            Some(Err(_)) => Err("member reset".into()),
            None => Err("the record did not commit in 10 s".into()),
        }
    }
}

/// The path of a promotion on the site script's own fetch handler (`in_band`).
pub const PROMOTE_PATH: &str = "/archive/promote";

/// One promotion as the handler takes it: the range's pack checksums, under the leader's request id.
#[derive(serde::Serialize, serde::Deserialize)]
struct Promote {
    chain: ChainId,
    record: graftyard_types::PlacementRecord,
    /// The repository's network, which keys the promoted pack and names the shard (AM3-WP2a); `None` from a script
    /// before forks, read as the repository's own id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    network: Option<NetworkId>,
    sums: Vec<Digest>,
    request: RequestId,
    /// The range, which the pack's stored `.idx` names (`git::Place::idx_range`).
    #[serde(default)]
    range: Option<(u64, u64)>,
    /// Promote-ahead's, and every roll's: every shard call is a warm call (`git::caller`), so a stopped shard is
    /// skipped, not started.
    #[serde(default)]
    warm: bool,
    /// Ask the shard to roll these stored packs rather than promote a log range's packs.
    #[serde(default)]
    roll: bool,
    /// Object GC's part (`live` or `cruft`) with the run's `/gc` body (`graftyard_git::gc::RunInputs::shard_body`),
    /// rather than a promotion or a roll. Not warm: the run's leader starts the network's shard, as a due range does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gc: Option<(String, String)>,
    /// M7-WP14 residency: a detached fork's copy (`detach_copy`). The shard calls go to `chain`'s network, the
    /// parent's, and the pack is placed under this chain's own network in its record's buckets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    into: Option<(ChainId, graftyard_types::PlacementRecord)>,
}

/// A detached fork's copy of its parent (`graftyard_git::lifecycle`, `Detach`): the parent network's shard builds one
/// complete pack of every object `roots` reach (`/gc`'s `live` part, after a catch-up), validated on that shard and
/// placed in the fork's record's buckets under the fork's own network, as a promotion's pack is. `request` is the
/// fork's lifecycle command's, whose `request` row names the pack once it commits, so the sweeper marks it; a copy
/// that never commits is an orphan the sweeper deletes past `ORPHAN_AFTER`.
#[allow(clippy::too_many_arguments)]
pub async fn detach_copy(
    env: &Env,
    parent: ChainId,
    parent_record: graftyard_types::PlacementRecord,
    parent_network: NetworkId,
    roots: &[git::refs::ObjectId],
    fork: ChainId,
    fork_record: graftyard_types::PlacementRecord,
    request: RequestId,
) -> std::result::Result<PackRef, String> {
    let body: String = roots.iter().map(|o| format!("root {}\n", o.hex())).collect();
    let p = Promote {
        chain: parent,
        record: parent_record,
        network: Some(parent_network),
        sums: Vec::new(),
        request,
        range: None,
        warm: false,
        roll: false,
        gc: Some(("live".to_owned(), body)),
        into: Some((fork, fork_record)),
    };
    in_band(env, &p).await?.ok_or_else(|| "the copy found every shard of the parent's network stopped".into())
}

/// Runs a promotion's shard calls and its placement in a new invocation of this site script, through its own `SITE`
/// binding, not in the leader member: the runtime charges an object's outbound calls to its newest incoming request,
/// and a cold shard's catch-up behind `/promote` read `/entries` back from this member one entry at a time, so each
/// read went one hop deeper until one failed "Subrequest depth limit exceeded" (merge-budget-4's trace `8c049c94`,
/// `tests/am1/results/hot-shards-3.md`), as `PrSync`'s first attempt did (`crate::prsync::in_band`).
async fn in_band(env: &Env, p: &Promote) -> std::result::Result<Option<PackRef>, String> {
    let body = serde_json::to_string(p).map_err(|e| e.to_string())?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(body.into()));
    let req = Request::new_with_init(&format!("https://site{PROMOTE_PATH}"), &init).map_err(|e| e.to_string())?;
    let mut r = env.service("SITE").map_err(|e| e.to_string())?.fetch_request(req).await.map_err(|e| e.to_string())?;
    let text = r.text().await.map_err(|e| e.to_string())?;
    match r.status_code() {
        200 => serde_json::from_str(&text).map_err(|e| format!("promotion answered {text}: {e}")),
        s => Err(format!("promotion: {s} {text}")),
    }
}

/// The site script's fetch handler for `in_band`: the promotion's pack, placed, `null` when a warm promotion found every
/// shard stopped, or a 500 with the error. It runs under
/// `wait_until`, so a leader whose step timed out does not cut it off between the shard and the buckets.
pub async fn promote_handled(mut req: Request, env: Env, ctx: &Context) -> Result<Response> {
    let p: Promote = req.json().await?;
    let (tx, rx) = futures_channel::oneshot::channel();
    ctx.wait_until(async move {
        // LM-1 round 21: the promotion's size, time and this isolate's wasm memory around it, for G9's hosted rate and
        // the streamed promotion's memory bound (`tests/am1/results/lm1-memory.md`).
        let (t0, mem0) = (now_ms(), crate::load::wasm_mem_mb());
        let r = promote(&env, &p).await;
        let bytes = match &r {
            Ok(Some(PackRef::Stored { bytes, .. })) => *bytes,
            _ => 0,
        };
        console_log!(
            "{} {:?}{}: {} packs, {bytes} B in {} ms, wasm {mem0:.1} -> {:.1} MB{}",
            match (&p.gc, p.roll) {
                (Some(_), _) => "gc",
                (None, true) => "roll",
                (None, false) => "promotion",
            },
            p.range,
            if matches!(r, Ok(None)) { " skipped, every shard stopped" } else { "" },
            p.sums.len(),
            now_ms() - t0,
            crate::load::wasm_mem_mb(),
            r.as_ref().err().map(|e| format!(", failed: {e}")).unwrap_or_default()
        );
        let _ = tx.send(r);
    });
    match rx.await {
        Ok(Ok(pack)) => Response::from_json(&pack),
        Ok(Err(e)) => Response::error(e, 500),
        Err(_) => Response::error("promotion dropped", 500),
    }
}

async fn promote(env: &Env, p: &Promote) -> std::result::Result<Option<PackRef>, String> {
    let site = SiteEnv::read(env).map_err(|e| e.to_string())?;
    let ChainId::Repo(repo) = p.chain else { return Err("not a repository chain".into()) };
    let sums = p.sums.iter().map(|s| s.hex()).collect::<Vec<_>>();
    // `/promote` takes its JSON list; `/roll` takes the same oldest-first checksums one hex string per line; `/gc` its
    // run's lines.
    let body = match (&p.gc, p.roll) {
        (Some((_, b)), _) => b.clone().into_bytes(),
        (None, true) => sums.join("\n").into_bytes(),
        (None, false) => serde_json::to_vec(&sums).map_err(|e| e.to_string())?,
    };
    // This site's shard first, then each other Full site's of the record while the one before answers anything
    // but a 200 or the pack's 422 (`git::promote_sites`, `git::promote_moves_on`): after a reset this site's shard
    // rehydrates the tail for half an hour, and every promotion meanwhile answered 503 warming, so archiving
    // stopped behind it (`tests/am1/results/hot-shards.md`).
    // A detached fork's copy reads the parent's shards and places the pack in the fork's buckets, under its network,
    // which is its own root, so its own record places it.
    let (to_chain, own) = p.into.clone().unwrap_or((p.chain, p.record.clone()));
    let ChainId::Repo(to_repo) = to_chain else { return Err("not a repository chain".into()) };
    let to_network =
        if p.into.is_some() { NetworkId::of_root(to_repo) } else { p.network.unwrap_or(NetworkId::of_root(repo)) };
    // The network's record places the pack, never the chain owner's: a `Tri` fork of an `Eu2w` network promoted into
    // enam's bucket under its own (F320). Only its content sites: a `*2w` owner's Witness bucket takes no pack (F317).
    let to_record = crate::member::net_record(env, to_chain, to_network, &own).await?;
    // The shards tried are the source network's: the network's own for a promotion, the parent's for a detach copy.
    let from_record = match &p.into {
        None => to_record.clone(),
        Some(_) => {
            crate::member::net_record(env, p.chain, p.network.unwrap_or(NetworkId::of_root(repo)), &p.record).await?
        }
    };
    let raw: Vec<(SiteId, git::host::R2)> = to_record
        .content_sites()
        .iter()
        .map(|s| Ok((*s, git::host::R2(env.bucket(&format!("BUCKET_{}", s.0)).map_err(|e| e.to_string())?))))
        .collect::<std::result::Result<_, String>>()?;
    let refs: Vec<(SiteId, &git::host::R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = git::PackStore { sites: &site.sites, buckets: &refs, copies: git::Copies::of(&to_record) };
    let (mut last, mut skipped) = (String::new(), 0);
    let sites = git::promote_sites(&from_record, site.id);
    for (i, at) in sites.iter().copied().enumerate() {
        // The id is fresh per attempt: an attempt whose `Promoted` never committed leaves an unmarked pack, which
        // the sweeper deletes once its `request` row is still missing past `ORPHAN_AFTER`.
        let mut rand = [0u8; 10];
        rand.copy_from_slice(&p.request.0.0.to_be_bytes()[6..]);
        rand[0] ^= i as u8;
        let s = git::Streamed {
            network: to_network,
            id: git::PackId(Ulid::new(Timestamp(now_ms()), rand)),
            meta: git::ObjectMeta { chain: to_chain, request: p.request },
            part: git::PART_SIZE,
        };
        match promote_on(env, &site, p, at, &body, i + 1 < sites.len(), &store, s).await {
            Ok(r) => return r.map(Some),
            Err((SKIPPED, _)) => skipped += 1,
            Err((EMPTY, _)) => return Ok(None),
            Err((status, e)) if git::promote_moves_on(status) => last = e,
            Err((_, e)) => return Err(e),
        }
    }
    if skipped == sites.len() { Ok(None) } else { Err(last) }
}

/// `/promote` and the `/validate` of its pack on one site's shard, the validate on the shard that built the pack. The
/// pack streams from the shard's `/promote` to the buckets in parts and to the validate (`PackStore::place_promoted`),
/// so this isolate holds two parts of it whatever its size, and a range whose first entry is over `PROMOTE_MAX`
/// promotes alone. Every pack comes from its own shard, so a shard that fails mid-pack is passed over as one that
/// failed before it: `Err((status, body))`, as `promote_moves_on` reads it. The inner `Err` is the buckets', the same
/// on every shard. `next`: another site's shard follows, so a shard that is rehydrating answers 503 `warming` at once.
#[allow(clippy::too_many_arguments)]
async fn promote_on(
    env: &Env,
    site: &SiteEnv,
    p: &Promote,
    at: SiteId,
    body: &[u8],
    next: bool,
    store: &git::PackStore<'_, git::host::R2>,
    s: git::Streamed,
) -> std::result::Result<std::result::Result<PackRef, String>, (u16, String)> {
    // A promotion's `wait`: a shard still catching up answers 503 "warming" after it and goes on in the background
    // (`git::promote_sites`), shorter when another site's shard follows (`git::promote_wait_s`). A roll takes no wait
    // or `next`: it is already warm, and its path otherwise follows the same calls.
    let path = if let Some((part, _)) = &p.gc {
        format!("/gc?part={part}&wait={}&", git::promote_wait_s(next))
    } else if p.roll {
        "/roll?".to_string()
    } else {
        format!("/promote?wait={}&{}", git::promote_wait_s(next), if next { "next=1&" } else { "" })
    };
    let body = js_sys::Uint8Array::from(body).into();
    let pack = shard_call(env, site, p, at, &path, Some(body)).await?.stream().map_err(|e| (0, e.to_string()))?;
    let pack = futures_util::StreamExt::map(pack, |c| c.map_err(|e| e.to_string()));
    // `via=0`: the shard that built the pack validates it. Through `fanout` it went to a pool shard, whose
    // catch-up on a hot group is a rehydrate of gigabytes, and archiving stopped (`tests/am1/results/b0-30.md`).
    // `derived=1`: not a push, so it reports no `NetworkLoad` and its CPU stays out of `fanout`'s k (A31).
    let validate = |reader: git::PipeReader| async move {
        let path = format!("/validate?tipsn=0&via=0&derived=1&wait={}&", git::PROMOTE_WAIT_S);
        let chunks = futures_util::StreamExt::map(reader, |c| {
            c.map(|b| js_sys::Uint8Array::from(&b[..]).into()).map_err(|e| wasm_bindgen::JsValue::from_str(&e))
        });
        let body = wasm_streams::ReadableStream::from_stream(chunks).into_raw();
        let ix = shard(env, site, p, at, &path, Some(body.into())).await?;
        serde_json::from_slice::<PackIndex>(&ix).map_err(|e| (0, e.to_string()))
    };
    // Derived: a shard without `/idx` (the previous image) or a failed read stores the pack alone, as before.
    let idx =
        |sum: Digest| async move { shard(env, site, p, at, &format!("/idx?sha256={}&", sum.hex()), None).await.ok() };
    let range = p.range.map(|(f, t)| (Index(f), Index(t)));
    match store.place_promoted(s, pack, validate, idx, range).await {
        Err(e) => Err((0, format!("the shard's pack broke off: {e}"))),
        Ok(Ok(pack)) => Ok(Ok(pack)),
        Ok(Err(git::TeeError::Invalid(e))) => Err(e),
        Ok(Err(git::TeeError::Place(e))) => Ok(Err(e.to_string())),
    }
}

/// Site `at`'s git cache shard of the network, its answer's body: `shard_call`'s.
async fn shard(
    env: &Env,
    site: &SiteEnv,
    p: &Promote,
    at: SiteId,
    path: &str,
    body: Option<wasm_bindgen::JsValue>,
) -> std::result::Result<Vec<u8>, (u16, String)> {
    shard_call(env, site, p, at, path, body).await?.bytes().await.map_err(|e| (0, e.to_string()))
}

/// The status `shard_call` gives a warm call's `skipped` answer (no HTTP status is 1): the shard's container is stopped.
const SKIPPED: u16 = 1;
/// The status `shard_call` gives a GC cruft part the shard answered 204: no object is left, so no pack.
const EMPTY: u16 = 2;

/// Site `at`'s git cache shard of the network, whose catch-up reads the group through the record: its answer, body
/// unread, or `Err((status, body))` for an answer other than 200, status 0 for a failed call and `SKIPPED` for a warm
/// call (`Promote::warm`) to a stopped shard.
async fn shard_call(
    env: &Env,
    site: &SiteEnv,
    p: &Promote,
    at: SiteId,
    path: &str,
    body: Option<wasm_bindgen::JsValue>,
) -> std::result::Result<Response, (u16, String)> {
    let fail = |e: String| (0, e);
    let ChainId::Repo(repo) = p.chain else { return Err(fail("not a repository chain".into())) };
    let net = p.network.unwrap_or(NetworkId::of_root(repo));
    let region = site.sites.get(at).ok_or_else(|| fail(format!("site {} is not in GRAFTYARD_SITES", at.0)))?.region;
    let stub = env
        .durable_object(&format!("SHARD_{}", at.0))
        .and_then(|ns| ns.get_by_name_with_location_hint(&git::first_shard_name(net, at), region.hint()))
        .map_err(|e| fail(e.to_string()))?;
    let rec = serde_json::to_string(&p.record).map_err(|e| fail(e.to_string()))?;
    // A due range's promotion starts a stopped shard but is no client's request (`git::Caller::Start`).
    let warm = if p.warm { "warm=1&" } else { "warm=start&" };
    let url = format!(
        "https://shard{path}{warm}{}&record={}",
        git::shard_query(repo, net),
        js_sys::encode_uri_component(&rec)
    );
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(body);
    let req = Request::new_with_init(&url, &init).map_err(|e| fail(e.to_string()))?;
    let mut r = stub.fetch_with_request(req).await.map_err(|e| fail(e.to_string()))?;
    // A GC run's cruft part with nothing left unreachable: no pack.
    if r.status_code() == 204 && p.gc.is_some() {
        return Err((EMPTY, format!("shard {path}: no object")));
    }
    if r.status_code() != 200 {
        return Err((
            r.status_code(),
            format!("shard {path}: {} {}", r.status_code(), r.text().await.unwrap_or_default()),
        ));
    }
    if r.headers().has("x-graft-skipped").unwrap_or(false) {
        return Err((SKIPPED, format!("shard {path}: stopped")));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use graftyard_git::log_archive;
    use graftyard_git::repo::RepoEvent;
    use graftyard_git::{PackId, PackRef, Promoted};
    use graftyard_raft::{EntryBody, LogEntry, TierSet, codec};
    use graftyard_types::{ChainId, DbId, Digest, Index, RepoId, RequestId, SiteSet, Timestamp, Ulid};
    use smallvec::SmallVec;

    use crate::family::{Family, Repo};

    fn entry(i: u64, events: Vec<RepoEvent>) -> LogEntry<RepoEvent> {
        LogEntry {
            term: graftyard_raft::Term(1),
            index: Index(i),
            prev: Digest([0; 32]),
            format: graftyard_git::repo::REPO_FORMAT_V1,
            tiers: TierSet::CORE,
            at: Timestamp(1_000 * i),
            requests: SmallVec::new(),
            extend: None,
            body: EntryBody::Events(events),
        }
    }

    /// The `Archived` events the alarm records are the ones `Host::truncate` acts on: `Family::archived` reads each
    /// key and range, and each key names the object the alarm put, so a member HEADs the same key in the buckets.
    #[test]
    fn the_alarm_s_archived_events_are_the_ranges_members_truncate_through() {
        let rows: Vec<_> =
            (3..=5).map(|i| (Index(i), Timestamp(1_000 * i), codec::to_bytes(&entry(i, vec![])))).collect();
        let chain = ChainId::Repo(RepoId(DbId(9)));
        let (bytes, a) = log_archive::archive_object(chain, &rows).unwrap();
        assert!(bytes.len() > 3 * rows[0].2.len());
        let key = a.key.to_string();
        assert!(key.starts_with("archive/repo:9/"), "{key}");
        let rows2: Vec<_> =
            (6..=7).map(|i| (Index(i), Timestamp(1_000 * i), codec::to_bytes(&entry(i, vec![])))).collect();
        let (_, a2) = log_archive::archive_object(chain, &rows2).unwrap();
        let key2 = a2.key.to_string();
        // An entry that records several objects names each, in order, so a member truncates through each in turn.
        let r = Repo::archived(&entry(8, vec![RepoEvent::Archived(a), RepoEvent::Archived(a2)]));
        let got: Vec<_> = r.into_iter().map(|r| (r.key, r.from, r.to, r.to_at)).collect();
        assert_eq!(got, [(key, 3, 5, 5_000), (key2, 6, 7, 7_000)]);
    }

    /// The sweeper's `request` row for a `Promoted` names its stored pack, so a marker the alarm failed to put is
    /// repaired and the pack is never taken for an orphan.
    #[test]
    fn a_promoted_entry_s_request_row_names_its_pack() {
        let pack =
            PackRef::Stored { id: PackId(Ulid(7 << 80)), checksum: Digest([7; 32]), bytes: 70, sites: SiteSet(3) };
        let p = Promoted { from: Index(1), to: Index(5), pack: pack.clone() };
        let v = Repo::row_packs(&[RepoEvent::Promoted(p)]);
        let named: Vec<PackRef> = serde_json::from_value(v).unwrap();
        assert_eq!(named, vec![pack.clone()]);
        // A GC run's live and cruft packs, so one whose marker put failed is never swept as an orphan.
        let cruft =
            PackRef::Stored { id: PackId(Ulid(8 << 80)), checksum: Digest([8; 32]), bytes: 80, sites: SiteSet(3) };
        let c = graftyard_git::gc::Collect {
            read_at: Index(4),
            moves: 1,
            consumed: vec![],
            live: pack.clone(),
            cruft: Some(cruft.clone()),
            expire: vec![],
        };
        let v = Repo::row_packs(&[RepoEvent::Gc(graftyard_git::gc::GcEvent::Collect(Box::new(c)))]);
        assert_eq!(serde_json::from_value::<Vec<PackRef>>(v).unwrap(), vec![pack, cruft]);
        // A push's row still names its own pack alone.
        let push = RepoEvent::Refs { push: RequestId(Ulid(1)), actor: None, updates: vec![], pack: None };
        assert_eq!(Repo::row_packs(&[push]), serde_json::json!([]));
    }
}
