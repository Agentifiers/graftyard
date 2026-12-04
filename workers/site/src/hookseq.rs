//! `HookSequencer { owner }` hosted (`design/DESIGN.md`, Shape, "Identity"; `design/SHARED.md`, "Event fan-out";
//! `build/BUILD-PLAN.md`, M4-WP1). The pure half is `graftyard_git::sequencer`.
//!
//! - **The consumer** (`on_alarm`, on a repository leader's alarm). It reads the log from the chain's committed
//!   `HookCursor` (`consumer_start`), renders each entry's webhooks once against the leader's fold
//!   (`graftyard_api::webhooks::payload`), and records the rows (`plan`) in the owner's `HookSequencer`. It then commits
//!   `HookCursorCmd` (`cursor_to_commit`) through its own member, at most once a second. One batch runs at a time per
//!   leadership; a reset leader or a new one starts again from the committed cursor.
//! - **Where the store is.** One object per hook owner, `hookseq:<owner>`, on the owner's home site (its record's
//!   `home`). When that site does not answer, the consumer records in the object of the same name on the record's
//!   next site, and tries the home site again every `HOME_RETRY_MS`. A store the consumer has not talked to in this
//!   leadership is first asked what it holds, and one that holds nothing of the chain (new, rebuilt, or lost with its
//!   site) is filled from the committed `replay_from`, which redelivers unfinished deliveries under their GUIDs.
//! - **The object** (`HookSequencer`). It keeps the `Sequencer` in its SQLite (one `core` row and one row per delivery)
//!   and owns order, the cursor halves, and the delivery rows. Its alarm starts attempts (`Sequencer::start`); each
//!   attempt runs as a call from the object to itself (`/attempt`), which builds and signs the request and hands it
//!   to the hook's lane (`lane_post`), the delivery Worker: an object of this class that keeps nothing, POSTs with the
//!   10 s deadline, and answers the result, which the store reports. A report starts the queue's next attempt at once.
//! - **Attempts in flight.** One per (chain, hook) queue and one on the hook's own queue (pings and manual
//!   redeliveries), so at most two per hook and per lane, and at most `HOOK_OWNER_CONCURRENCY` per owner, failing
//!   hooks at most half. The next attempt a report starts keeps its queue's slot; it never takes another queue's.
//! - **Secrets.** A hook secret is unwrapped by `graft-ops` (`/unwrap` over the `OPS` binding) and kept only in this
//!   isolate's memory. A hook whose secret cannot be unwrapped gets a failed attempt, never an unsigned one.
//! - **App deliveries** (R24). Where the site variable `GRAFTYARD_APP_HOOKS` is `1`, the consumer also delivers to each
//!   App installed on the owner (`graftyard_git::sequencer::app_targets`): the owner's installations and each App's
//!   record, read again whenever a round's entries committed after the rows it holds were read, so an App installed
//!   before an entry is a target of it (`rows_serve`, F287). The App's webhook rides the owner's store as
//!   hook `HookId::app`, signed with its own secret, with target type `integration`. A repository with no hook and no
//!   cursor that an App reaches first commits a cursor at its applied entry, so the App gets no older history.
//!
//! No request path calls the Cloudflare API: every call here is a Durable Object or service binding.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use graftyard_api::hosted::{HostedDir, WireReply};
use graftyard_api::view::RepoRef;
use graftyard_api::webhooks::{RouteCtx, payload, request, sequencer_route};
use graftyard_git as git;
use graftyard_git::hooks::{
    ATTEMPT_DEADLINE_MS, Guid, HookCursor, HookCursorCmd, HookId, HookRecord, HookRow, hook_cursor, hook_row, hooks,
};
use graftyard_git::sequencer::{HookDelivery, NewDelivery, Sequencer, Start, consumer_start, cursor_to_commit, plan};
use graftyard_identity::sealed::{HookSecret, Wrapped};
use graftyard_raft::{Index, Role, codec};
use graftyard_types::{AccountId, ChainId, DbId, PlacementRecord, RepoId, SiteId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker::wasm_bindgen_futures::spawn_local;
use worker::*;

use crate::family::Repo;
use crate::host::Host;
use crate::{SiteEnv, now_ms};

/// Entries one batch renders at most [guess].
const BATCH_ENTRIES: u64 = 200;
/// Rendered bytes one batch sends at most [guess: under the 32 MiB a Durable Object request body may be].
const BATCH_BYTES: usize = 4 << 20;
/// The consumer commits its cursor at most this often per chain (BF-57's cursor lag is this plus a commit).
const CURSOR_EVERY_MS: u64 = 1_000;
/// While the store holds unfinished deliveries, the leader asks it again this often, to move `replay_from`.
const POLL_MS: i64 = 1_000;
/// A store call with no answer by then counts as failed [guess].
const STORE_FOR: std::time::Duration = std::time::Duration::from_secs(5);
/// How long one `/attempt` call keeps starting its queue's next attempts (`HookSequencer::attempt`) [guess: under the
/// 30 s `waitUntil` grace of the alarm that started it].
const CHAIN_FOR_MS: u64 = 20_000;
/// After falling back from the home site's store, the consumer tries the home site again this often [guess].
const HOME_RETRY_MS: u64 = 30_000;
/// How long a batch's logins and `Authz` read serve the next batches of the same leadership before a refresh starts
/// beside them [guess]. A round that waited for that refresh stopped bf57b's consumer for 26 s in BF-57 run 4
/// [inference: the stall began about 30 s after the leadership's first read, and nothing else in the round logged].
const DIR_FOR_MS: u64 = 30_000;
/// The store drops finished deliveries past their 3 days at most this often [guess]. `prune` walks every delivery
/// held, about 35 ms of CPU per alarm with BF-57 run 8's 80,000 (graft-m4a), and the alarm ran 4 to 5 times a second:
/// a third of the object's time, which every attempt's report waited behind [measured,
/// `tests/m4/results/m4-wp1-hosted.md`, BF-57 run 8].
const PRUNE_EVERY_MS: u64 = 60_000;
/// Attempt reports are written together, once per this window, not one transaction each [guess]. A Durable Object
/// holds every outgoing fetch until all its earlier writes are confirmed, so an attempt's POST waits for any write still
/// unconfirmed. With one commit per report an attempt took 110 ms at p50 (BF-57 run 9), and with one every 50 ms 223 ms
/// at p50 against 6 ms when no write was pending (run 11) [measured, `tests/m4/results/m4-wp1-hosted.md`]: a window of
/// 50 ms left a write pending almost always. A report lost to a reset inside the window leaves its attempt to be
/// re-sent under its GUID after `RESEND_AFTER_MS`, which the at-least-once contract allows.
const REPORT_SAVE_MS: u64 = 1_000;

/// One leadership's consumer state, in this isolate's memory.
#[derive(Default)]
struct Consumer {
    leadership: (u64, u64),
    busy: bool,
    /// An alarm came while a round ran: the round's end starts the next one at once, rather than after `POLL_MS`, so
    /// an entry committed meanwhile is recorded without waiting a poll.
    again: bool,
    /// The site whose store the consumer records in, and how far that store said it holds the chain (`None` for
    /// nothing). `None` until a store answered in this leadership.
    store: Option<(SiteId, Option<Index>)>,
    /// When the home site's store last failed, so it is tried again after `HOME_RETRY_MS`.
    home_failed_at: u64,
    cursor_at: u64,
    /// Rows recorded since the last cursor commit.
    dirty: bool,
    dir: Option<(u64, HostedDir)>,
    /// A refresh of a stale `dir` is running beside the rounds.
    dir_refreshing: bool,
}

/// One owner's App rows, as `app_targets` reads them: its installations and the records of their Apps.
#[derive(Clone, Default)]
struct OwnerApps {
    installations: BTreeMap<graftyard_identity::InstallationId, graftyard_identity::InstallationState>,
    apps: BTreeMap<graftyard_identity::AppId, graftyard_identity::AppRecord>,
}

impl OwnerApps {
    fn targets(&self, repo: RepoId) -> Vec<git::sequencer::AppTarget> {
        git::sequencer::app_targets(&self.installations, repo, |a| self.apps.get(&a))
    }

    /// Writes the login of every installed App's bot account (`AppId::bot`) into `logins`: `{slug}[bot]`, as the edge
    /// renders it (`decisions/DECISIONS.md`, "`app-bot`").
    fn name_bots(&self, logins: &mut BTreeMap<i64, String>) {
        for (app, r) in &self.apps {
            logins.insert(app.bot().0.0, format!("{}[bot]", r.slug.as_str()));
        }
    }
}

thread_local! {
    static CONSUMERS: RefCell<HashMap<String, Consumer>> = RefCell::default();
    /// Each owner's App rows, with when they were read, and whether a refresh is running.
    static OWNER_APPS: RefCell<HashMap<AccountId, (u64, OwnerApps)>> = RefCell::default();
    static APPS_REFRESHING: RefCell<std::collections::HashSet<AccountId>> = RefCell::default();
    /// Unwrapped hook secrets, by their wrapped bytes.
    static SECRETS: RefCell<HashMap<Vec<u8>, HookSecret>> = RefCell::default();
}

/// `/record`'s body, in the raft codec: `chain`'s rows of entries `from + 1 ..= through`, and the chain's hooks as the
/// fold had them. `replay` says `from` is the committed cursor's `replay_from - 1`, which a store always accepts
/// (`record` adds nothing it holds); any other batch it accepts only if it holds the chain through `from`. A probe
/// (`rows` empty, `from == through == 0`, `replay` false) only asks.
#[derive(Serialize, Deserialize)]
pub struct RecordReq {
    pub chain: ChainId,
    pub from: Index,
    pub through: Index,
    pub replay: bool,
    pub hooks: Vec<(HookId, HookRecord)>,
    pub rows: Vec<NewDelivery>,
    /// The consumer moved to another site's store: this one ends the chain's queued deliveries unattempted, so two
    /// stores never deliver one (chain, hook) at once.
    #[serde(default)]
    pub drop: bool,
}

impl RecordReq {
    fn probe(chain: ChainId) -> RecordReq {
        RecordReq { chain, from: Index(0), through: Index(0), replay: false, hooks: vec![], rows: vec![], drop: false }
    }
}

#[derive(Serialize, Deserialize)]
pub struct RecordRes {
    pub accepted: bool,
    pub recorded: Option<Index>,
    pub cursor: HookCursor,
    pub idle: bool,
}

/// Whether a site day enabled App deliveries and the 32.24 steps they carry (`GRAFTYARD_APP_HOOKS`).
pub fn app_hooks(env: &Env) -> bool {
    env.var("GRAFTYARD_APP_HOOKS").is_ok_and(|v| v.to_string() == "1")
}

/// The owner's installations from its `Authz` fold, and each live installation's App record from its App owner's.
async fn read_owner_apps(
    env: &Env,
    owner: AccountId,
    record: &PlacementRecord,
) -> std::result::Result<OwnerApps, String> {
    let authz = |chain: ChainId, record: PlacementRecord| async move {
        let (v, _) = crate::lookup::call(env, chain, &record, "/read", &json!({ "q": { "dep": true } })).await?;
        let bytes = v.get("value").and_then(Value::as_str).and_then(crate::host::unhex).ok_or("no Authz fold")?;
        codec::from_bytes::<graftyard_identity::AuthzFold>(&bytes).map_err(|e| e.to_string())
    };
    let fold = authz(ChainId::Authz(owner), record.clone()).await?;
    let installations = fold.more.installations.clone();
    let mut apps = BTreeMap::new();
    for app in installations.values().filter_map(|s| s.row.as_ref().map(|r| r.app)) {
        if apps.contains_key(&app) {
            continue;
        }
        let names = ChainId::Names(graftyard_identity::name_shard(&graftyard_identity::NameKey::App(app)));
        let (v, _) = crate::lookup::call(
            env,
            names,
            &crate::release::system_record(env, names).await?,
            "/read",
            &json!({ "q": { "app": app.0.0 } }),
        )
        .await?;
        let Some(o) = v.pointer("/value/app").and_then(Value::as_i64).map(|o| AccountId(DbId(o))) else { continue };
        use graftyard_identity::AuthzRead;
        let f = authz(ChainId::Authz(o), crate::member::owner_record(env, o).await?).await?;
        if let Some(r) = f.app(app) {
            apps.insert(app, r.clone());
        }
    }
    Ok(OwnerApps { installations, apps })
}

/// The App targets of `repo` for a round whose first entry to render committed at `first_at`, and when the rows they
/// come from were read: the rows this isolate holds if read at or after `first_at` (`rows_serve`), otherwise rows the
/// round reads now and waits for, so it never records an entry without its App rows or with rows from before it.
async fn round_apps(
    h: &Rc<Host<Repo>>,
    owner: AccountId,
    record: &PlacementRecord,
    repo: RepoId,
    first_at: u64,
) -> std::result::Result<(Vec<git::sequencer::AppTarget>, u64), String> {
    if let Some(a) = cached_apps(h, owner, record, repo, first_at) {
        return Ok(a);
    }
    let read_at = now_ms();
    let a = crate::host::within(STORE_FOR, read_owner_apps(&h.env, owner, record))
        .await
        .ok_or_else(|| format!("the App read took over {} s", STORE_FOR.as_secs()))??;
    let out = a.targets(repo);
    OWNER_APPS.with(|m| m.borrow_mut().insert(owner, (read_at, a)));
    Ok((out, read_at))
}

/// Whether App rows whose read started at `read_at` may render an entry committed at `entry_at` (F287). An
/// installation that committed before the entry did is in every read that started after the entry, because the read
/// goes through the owner's leader (`fresh`), so such rows name every App installed before the entry. Rows read
/// before the entry may predate an installation: LF-19 r1 rendered a vendor App's first pull request and check run
/// with rows read 2.5 minutes before its installation, and neither reached its hook.
fn rows_serve(read_at: u64, entry_at: u64) -> bool {
    read_at >= entry_at
}

/// The last entry of `from + 1 ..= through` that rows read at `read_at` may render (`rows_serve`), given each entry's
/// commit time: the round records up to it, and the next round reads rows for the rest.
fn rows_cover(read_at: u64, from: Index, through: Index, at: impl Fn(Index) -> Option<u64>) -> Index {
    (from.0 + 1..=through.0)
        .take_while(|i| at(Index(*i)).is_none_or(|t| rows_serve(read_at, t)))
        .last()
        .map_or(from, Index)
}

/// The App targets of `repo` and their read time, from the owner's rows this isolate holds, when read at or after
/// `first_at`; otherwise `None`, and a refresh starts beside the caller so the next round may find rows to serve.
fn cached_apps(
    h: &Rc<Host<Repo>>,
    owner: AccountId,
    record: &PlacementRecord,
    repo: RepoId,
    first_at: u64,
) -> Option<(Vec<git::sequencer::AppTarget>, u64)> {
    let held = OWNER_APPS.with(|m| m.borrow().get(&owner).cloned());
    let fresh = held.as_ref().is_some_and(|(at, _)| rows_serve(*at, first_at));
    if !fresh && APPS_REFRESHING.with(|r| r.borrow_mut().insert(owner)) {
        let (env, record) = (h.env.clone(), record.clone());
        spawn_local(async move {
            let read_at = now_ms();
            match crate::host::within(STORE_FOR, read_owner_apps(&env, owner, &record)).await {
                Some(Ok(a)) => OWNER_APPS.with(|m| {
                    m.borrow_mut().insert(owner, (read_at, a));
                }),
                Some(Err(e)) => console_error!("webhooks apps of {}: {e}", owner.0.0),
                None => console_error!("webhooks apps of {}: no answer in {} s", owner.0.0, STORE_FOR.as_secs()),
            }
            APPS_REFRESHING.with(|r| r.borrow_mut().remove(&owner));
        });
    }
    held.filter(|_| fresh).map(|(at, a)| (a.targets(repo), at))
}

/// The leader's half, on the member's alarm.
pub async fn on_alarm(h: &Rc<Host<Repo>>) {
    let found = {
        let core = h.core.borrow();
        let Some(c) = core.as_ref().filter(|c| c.m.role() == Role::Leader) else { return };
        let ChainId::Repo(repo) = c.join.chain else { return };
        let fold = &c.m.group_fold().fold;
        let cursor = hook_cursor(&fold.core);
        let hooks = hooks(&fold.core);
        let owner = fold.authz_owner().or(c.join.owner);
        let Some(owner) = owner else { return };
        // A repository that never had a hook, and that no App reaches, has nothing to deliver and no cursor to keep.
        // One that an App reaches first starts at its applied entry: it commits that cursor, and the next alarm reads.
        let mut first = None;
        if hooks.is_empty() && cursor == HookCursor::default() {
            let applied = c.m.state().applied;
            if !app_hooks(&h.env)
                || applied == Index(0)
                || cached_apps(h, owner, &c.join.record, repo, now_ms().saturating_sub(DIR_FOR_MS))
                    .is_none_or(|(a, _)| a.is_empty())
            {
                return;
            }
            first = Some(HookCursor { read: applied, replay_from: Index(applied.0 + 1) });
        }
        let leadership = (c.m.term().0, c.m.boot());
        (
            c.join.me.do_name.to_string(),
            leadership,
            repo,
            owner,
            c.join.record.clone(),
            cursor,
            c.m.state().applied,
            first,
        )
    };
    let (key, leadership, repo, owner, record, cursor, applied, first) = found;
    let go = CONSUMERS.with(|m| {
        let mut m = m.borrow_mut();
        let s = m.entry(key.clone()).or_default();
        if s.leadership != leadership {
            *s = Consumer { leadership, ..Consumer::default() };
        }
        if s.busy {
            s.again = true;
            return false;
        }
        s.busy = true;
        true
    });
    if !go {
        return;
    }
    let w = Rc::downgrade(h);
    spawn_local(async move {
        let Some(h) = w.upgrade() else { return };
        // The first cursor commits under the busy flag, so a second alarm cannot commit a later one past entries.
        let r = match first {
            Some(start) => commit_cursor(&h, start).await.map(|()| Some(0)),
            None => round(&h, &key, repo, owner, &record, cursor, applied, leadership).await,
        };
        let again = match &r {
            Ok(again) => *again,
            Err(e) => {
                console_error!("webhooks {}: {e}", repo.0.0);
                Some(POLL_MS * 5)
            }
        };
        let woke = CONSUMERS.with(|m| {
            let mut m = m.borrow_mut();
            let s = m.get_mut(&key).filter(|s| s.leadership == leadership)?;
            s.busy = false;
            Some(std::mem::take(&mut s.again))
        });
        let again = if woke == Some(true) && r.is_ok() { Some(0) } else { again };
        if let Some(ms) = again {
            h.arm_in(ms);
        }
    });
}

/// One round: ask or fill the store, then commit the cursor if due. Answers when the alarm should come back.
#[expect(clippy::too_many_arguments, reason = "what `on_alarm` read from the member under one borrow")]
async fn round(
    h: &Rc<Host<Repo>>,
    key: &str,
    repo: RepoId,
    owner: AccountId,
    record: &PlacementRecord,
    committed: HookCursor,
    applied: Index,
    leadership: (u64, u64),
) -> std::result::Result<Option<i64>, String> {
    let chain = ChainId::Repo(repo);
    let now = now_ms();
    // A directory past `DIR_FOR_MS` still serves while a refresh runs beside the rounds, so its reads (the owner's
    // `Authz` and the logins) never hold a round; only a consumer with none yet waits for one.
    let (store, dir_cached, refresh) = CONSUMERS.with(|m| {
        let mut m = m.borrow_mut();
        let s = m.get_mut(key);
        let stale = s.as_ref().and_then(|s| s.dir.as_ref()).is_some_and(|(at, _)| now >= at + DIR_FOR_MS);
        let refresh = match s {
            Some(s) if stale && !s.dir_refreshing => {
                s.dir_refreshing = true;
                true
            }
            _ => false,
        };
        let s = m.get(key);
        (s.and_then(|s| s.store), s.and_then(|s| s.dir.as_ref()).map(|(_, d)| d.clone()), refresh)
    });
    if refresh {
        let (w, key, record) = (Rc::downgrade(h), key.to_owned(), record.clone());
        spawn_local(async move {
            let Some(h) = w.upgrade() else { return };
            let t0 = now_ms();
            let d = crate::host::within(STORE_FOR, directory(&h, repo, owner, &record)).await;
            console_log!("webhooks dir {} refreshed in {}ms", repo.0.0, now_ms() - t0);
            CONSUMERS.with(|m| {
                if let Some(s) = m.borrow_mut().get_mut(&key) {
                    s.dir_refreshing = false;
                    match d {
                        Some(Ok(d)) => s.dir = Some((now_ms(), d)),
                        Some(Err(e)) => console_error!("webhooks dir {}: {e}", repo.0.0),
                        None => console_error!("webhooks dir {}: no answer in {} s", repo.0.0, STORE_FOR.as_secs()),
                    }
                }
            });
        });
    }
    // The store in use, or the home site's when none answered yet or home is due to be tried again: asked first.
    let home_failed_at = CONSUMERS.with(|m| m.borrow().get(key).map_or(0, |s| s.home_failed_at));
    let home_down = now < home_failed_at + HOME_RETRY_MS;
    let (site, held) = match store {
        Some((s, held)) if s == record.home || home_down => (s, held),
        _ => {
            // While the home site failed lately, the probe starts at the record's next site.
            let first = if home_down {
                record.content_sites().iter().copied().find(|s| *s != record.home).unwrap_or(record.home)
            } else {
                record.home
            };
            let (site, res) = send(h, key, record, owner, first, &RecordReq::probe(chain)).await?;
            (site, res.recorded)
        }
    };
    // A store that holds nothing of the chain is filled from the committed `replay_from`; one that holds it only to
    // before the committed `read` (one the consumer left for another site's and came back to) continues past what it
    // holds, or from `replay_from` if that is later (`consumer_start`). Either batch is a replay: the store takes it
    // even though it holds the chain only to before `from`.
    let start = consumer_start(committed, held);
    let replay = held.is_none_or(|h| h < start);
    let mut through = Index(applied.0.min(start.0 + BATCH_ENTRIES));
    // The Apps installed on the owner ride the store as hooks of their own, from rows read after the entries they
    // render committed (`rows_serve`): the batch stops before the first entry newer than its rows.
    let apps = if app_hooks(&h.env) && through > start {
        let at = |i: Index| entry_time(h, i).map(|t| t.0);
        let (apps, read_at) = round_apps(h, owner, record, repo, at(Index(start.0 + 1)).unwrap_or(0)).await?;
        through = rows_cover(read_at, start, through, at);
        apps
    } else if app_hooks(&h.env) {
        round_apps(h, owner, record, repo, 0).await?.0
    } else {
        Vec::new()
    };
    let app_hooks_now: Vec<(HookId, HookRecord)> = apps.iter().map(|a| (a.hook, a.record.clone())).collect();
    let (rows, mut hooks, through) = if through > start || replay {
        let dir = match dir_cached {
            Some(d) => d,
            None => {
                let d = crate::host::within(STORE_FOR, directory(h, repo, owner, record))
                    .await
                    .ok_or_else(|| format!("the directory read took over {} s", STORE_FOR.as_secs()))??;
                CONSUMERS.with(|m| {
                    if let Some(s) = m.borrow_mut().get_mut(key) {
                        s.dir = Some((now, d.clone()));
                    }
                });
                d
            }
        };
        // The directory may have been read before these entries (`DIR_FOR_MS`), and `directory` names a bot only while
        // a row names it, so a bot assigned when no issue had it rendered as `ghost[bot]` and the controller made no
        // task (F143). Every installed App's bot is named from the App rows the round holds: `decide` assigns no other.
        let mut dir = dir;
        OWNER_APPS.with(|m| {
            if let Some((_, a)) = m.borrow().get(&owner) {
                a.name_bots(&mut dir.logins);
            }
        });
        {
            let core = h.core.borrow();
            let c = core.as_ref().ok_or("not joined")?;
            let first = c.m.group_fold().fold.first_index();
            crate::alarm_steps::note_scan(
                &h.state.storage().sql(),
                key,
                "hookseq",
                start.0.max(first.0.saturating_sub(1)),
                through.0,
                Some(c.m.log_base().index.0),
            );
        }
        // Every delivery GUID includes the install's restore generation, from its genesis (`Genesis::restore_generation`;
        // `decisions/DECISIONS.md`, "`restore-new-install`"), so a restored install never reuses its source's GUIDs.
        let generation = crate::release::restore_generation(&h.env).await?;
        // A payload of a split repository fills its slimmed text from the metadata child (`crate::split`): a render that
        // missed child rows names them, and is built again once they are read, as a member's reply is.
        let mut fetched = 0;
        loop {
            match render(h, repo, &dir, generation, start, through, &apps)? {
                Rendered::Done(r) => break r,
                Rendered::Missed(m) if fetched < 3 => {
                    fetched += 1;
                    crate::split::fetch(h, &m).await.map_err(|e| format!("the metadata child did not answer: {e}"))?;
                }
                Rendered::Missed(_) => return Err("the metadata child's rows still missed after three reads".into()),
            }
        }
    } else {
        // Nothing new to render, but the store still takes the chain's hooks as they are: an empty list would read
        // as every hook deleted.
        let core = h.core.borrow();
        let c = core.as_ref().ok_or("not joined")?;
        (Vec::new(), hooks(&c.m.group_fold().fold.core), start)
    };
    hooks.extend(app_hooks_now);
    let recorded_rows = !rows.is_empty();
    let req = RecordReq { chain, from: start, through, replay, hooks, rows, drop: false };
    let (site, res) = send(h, key, record, owner, site, &req).await?;
    if !res.accepted {
        // The store holds less than this leadership thought (it was rebuilt): ask again from what it holds.
        CONSUMERS.with(|m| {
            if let Some(s) = m.borrow_mut().get_mut(key) {
                s.store = None;
            }
        });
        return Ok(Some(0));
    }
    // Moving from one site's store to another's (to a fallback, or home again): the old one stops delivering the chain.
    if let Some((old, _)) = store.filter(|(old, _)| *old != site) {
        let drop = RecordReq { drop: true, ..RecordReq::probe(chain) };
        if let Err(e) = call(&h.env, owner, old, &codec::to_bytes(&drop)).await {
            console_error!("webhooks store on site {} kept {chain}: {e}", old.0);
        }
    }
    let dirty = CONSUMERS.with(|m| {
        let mut m = m.borrow_mut();
        let s = m.get_mut(key).ok_or("no consumer state")?;
        s.store = Some((site, res.recorded));
        s.dirty |= recorded_rows;
        Ok::<_, String>(s.dirty)
    })?;
    let cursor_at = CONSUMERS.with(|m| m.borrow().get(key).map_or(0, |s| s.cursor_at));
    let due = now_ms() >= cursor_at + CURSOR_EVERY_MS;
    let mut wait = None;
    if let Some(next) = cursor_to_commit(committed, res.cursor, dirty) {
        if due {
            // The commit runs beside the next rounds rather than holding them: a round waited for it, a quorum round
            // trip, before recording the next entries' rows. A failed one marks the rows uncommitted again; a late
            // one is harmless, as `HookCursorCmd` only moves forward.
            CONSUMERS.with(|m| {
                if let Some(s) = m.borrow_mut().get_mut(key) {
                    s.cursor_at = now_ms();
                    s.dirty = false;
                }
            });
            // BF-57's cursor lag: from the commit of the first entry this cursor passes that carries anything but a
            // cursor, to the cursor's own commit. A cursor entry has no webhook, and a lag from one only measures the
            // cursor chasing its own tail (run 9's one 8.6 s lag passed nothing else).
            let first_at = (committed.read.0 + 1..=next.read.0).find_map(|i| event_time(h, Index(i)));
            let (w, key) = (Rc::downgrade(h), key.to_owned());
            spawn_local(async move {
                let Some(h) = w.upgrade() else { return };
                let r = commit_cursor(&h, next).await;
                if let (Ok(()), Some(at)) = (&r, first_at) {
                    console_log!(
                        "webhooks cursor {} read {} lag {}ms",
                        repo.0.0,
                        next.read.0,
                        now_ms().saturating_sub(at.0)
                    );
                }
                if let Err(e) = r {
                    console_error!("webhooks cursor {}: {e}", repo.0.0);
                    CONSUMERS.with(|m| {
                        if let Some(s) = m.borrow_mut().get_mut(&key).filter(|s| s.leadership == leadership) {
                            s.dirty = true;
                        }
                    });
                }
            });
        } else {
            wait = Some((cursor_at + CURSOR_EVERY_MS).saturating_sub(now_ms()) as i64);
        }
    }
    // More of the log to read comes back at once; a store with unfinished deliveries is asked again to move
    // `replay_from`; a store on another site than the home site tries home again.
    let more = res.recorded.unwrap_or_default() < applied;
    Ok(if more {
        Some(0)
    } else if let Some(w) = wait {
        Some(w.max(50))
    } else if !res.idle || site != record.home {
        Some(POLL_MS)
    } else {
        None
    })
}

/// The owner's store on `site`, by name, with the site's location hint.
fn stub(env: &Env, owner: AccountId, site: SiteId) -> Result<Stub> {
    let s = SiteEnv::read(env)?;
    let region = s.sites.get(site).ok_or_else(|| Error::RustError(format!("unknown site {site:?}")))?.region;
    env.durable_object(&format!("HOOKSEQ_{}", site.0))?
        .get_by_name_with_location_hint(&format!("hookseq:{}", owner.0.0), region.hint())
}

/// Sends `req` to the store on `site`, or, when that site does not answer, on the record's next sites in order.
/// Answers the site that took it.
async fn send(
    h: &Rc<Host<Repo>>,
    key: &str,
    record: &PlacementRecord,
    owner: AccountId,
    site: SiteId,
    req: &RecordReq,
) -> std::result::Result<(SiteId, RecordRes), String> {
    let body = codec::to_bytes(req);
    let order: Vec<SiteId> =
        std::iter::once(site).chain(record.content_sites().iter().copied().filter(|s| *s != site)).collect();
    let mut last = String::new();
    for s in order {
        match crate::host::within(STORE_FOR, call(&h.env, owner, s, &body)).await {
            Some(Ok(r)) => return Ok((s, r)),
            Some(Err(e)) => last = format!("site {}: {e}", s.0),
            None => last = format!("site {}: no answer in {} s", s.0, STORE_FOR.as_secs()),
        }
        console_error!("webhooks store {last}");
        if s == record.home {
            CONSUMERS.with(|m| {
                if let Some(c) = m.borrow_mut().get_mut(key) {
                    c.home_failed_at = now_ms();
                }
            });
        }
        // A store on another site holds none of what this one did: ask it from the start.
        if !req.rows.is_empty() || req.replay || req.from > Index(0) {
            CONSUMERS.with(|m| {
                if let Some(c) = m.borrow_mut().get_mut(key) {
                    c.store = None;
                }
            });
            return Err(last);
        }
    }
    Err(format!("no store answered: {last}"))
}

async fn call(env: &Env, owner: AccountId, site: SiteId, body: &[u8]) -> std::result::Result<RecordRes, String> {
    let stub = stub(env, owner, site).map_err(|e| e.to_string())?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(js_sys::Uint8Array::from(body).into()));
    let req = Request::new_with_init("https://hookseq/record", &init).map_err(|e| e.to_string())?;
    let mut r = stub.fetch_with_request(req).await.map_err(|e| e.to_string())?;
    match r.status_code() {
        200 => r.json().await.map_err(|e| e.to_string()),
        s => Err(format!("{s} {}", r.text().await.unwrap_or_default())),
    }
}

/// The accounts a batch's payloads name: the owner's `Authz` (permissions, kind, the repository's name) through
/// `fresh`, and the logins of the accounts the tiers name, as the edge reads them (`AccountLogin` rows on each
/// account's `Names` shard, at most `LOGIN_SHARDS_MAX` shards).
pub(crate) async fn directory(
    h: &Rc<Host<Repo>>,
    repo: RepoId,
    owner: AccountId,
    record: &PlacementRecord,
) -> std::result::Result<HostedDir, String> {
    let env = &h.env;
    let (v, _) =
        crate::lookup::call(env, ChainId::Authz(owner), record, "/read", &json!({ "q": { "dep": true } })).await?;
    let bytes = v.get("value").and_then(Value::as_str).and_then(crate::host::unhex).ok_or("no Authz fold")?;
    let authz: graftyard_identity::AuthzFold = codec::from_bytes(&bytes).map_err(|e| e.to_string())?;
    let name = authz.id_name(repo).ok_or("the owner's Authz names no such repository")?.as_str().to_owned();
    let mut named = {
        let core = h.core.borrow();
        let c = core.as_ref().ok_or("not joined")?;
        // The tiers' kept index, not a scan of every naming table (F276: that scan ran a ~422 MB member out of
        // Wasm memory once per hook delivery).
        crate::family::named_accounts(&c.m.group_fold().fold)
    };
    named.insert(owner);
    let mut logins = BTreeMap::new();
    // An App's bot account (`AppId::bot`, F20's assignee) has no login row: its login is `{slug}[bot]`, from the
    // record of an App installed on the owner (`OwnerApps::name_bots`).
    if named.iter().any(|a| graftyard_identity::AppId::of_bot(*a).is_some()) {
        match OWNER_APPS.with(|m| m.borrow().get(&owner).map(|(_, a)| a.clone())) {
            Some(a) => a.name_bots(&mut logins),
            None => read_owner_apps(env, owner, record).await?.name_bots(&mut logins),
        }
    }
    let mut by_shard: BTreeMap<_, Vec<i64>> = BTreeMap::new();
    for a in named.into_iter().filter(|a| graftyard_identity::AppId::of_bot(*a).is_none()) {
        by_shard.entry(graftyard_identity::account_shard(a)).or_default().push(a.0.0);
    }
    let reads = by_shard.into_iter().take(graftyard_api::narrow::LOGIN_SHARDS_MAX).map(|(shard, ids)| async move {
        let chain = ChainId::Names(shard);
        let record = crate::release::system_record(env, chain).await?;
        crate::lookup::call(env, chain, &record, "/read", &json!({ "q": { "accountLogins": ids } })).await
    });
    for (v, _) in futures_util::future::join_all(reads).await.into_iter().flatten() {
        for (id, l) in v.pointer("/value/accountLogins").and_then(Value::as_object).into_iter().flatten() {
            if let (Ok(id), Some(l)) = (id.parse::<i64>(), l.as_str()) {
                logins.insert(id, l.to_owned());
            }
        }
    }
    let login = logins.get(&owner.0.0).cloned().ok_or("the owner has no login row")?;
    let at = RepoRef { id: repo, owner: login, owner_id: owner, name };
    // M7-WP13: `site_admin` on each payload's users, from the install's own `Authz` through `fresh`; a read that fails
    // renders them false, as before, rather than holding the batch.
    let site_admins = match install_authz(env).await {
        Ok(f) => {
            use graftyard_identity::AuthzRead;
            f.members.keys().filter(|u| f.is_admin(**u)).map(|u| u.0.0.0).collect()
        }
        Err(e) => {
            console_warn!("hookseq: the install's Authz did not answer, so site_admin renders false: {e}");
            Default::default()
        }
    };
    Ok(HostedDir { home: Some(at), authz: Some(authz), logins, site_admins, ..HostedDir::default() })
}

/// The install's own `Authz` fold, through `fresh`.
async fn install_authz(env: &Env) -> std::result::Result<graftyard_identity::AuthzFold, String> {
    let install = graftyard_identity::install_account();
    let record = crate::member::owner_record(env, install).await?;
    let (v, _) =
        crate::lookup::call(env, ChainId::Authz(install), &record, "/read", &json!({ "q": { "dep": true } })).await?;
    let bytes = v.get("value").and_then(Value::as_str).and_then(crate::host::unhex).ok_or("no Authz fold")?;
    codec::from_bytes(&bytes).map_err(|e| e.to_string())
}

/// A round's rendered rows, its hooks and the last entry rendered; or the metadata child's rows the render missed
/// (`crate::split::since`), which the round reads before it renders again.
enum Rendered {
    Done((Vec<NewDelivery>, Vec<(HookId, HookRecord)>, Index)),
    Missed(Value),
}

/// The rows of entries `from + 1 ..= through`, rendered against the leader's fold, cut at `BATCH_BYTES`; the hooks;
/// and the last entry rendered.
fn render(
    h: &Rc<Host<Repo>>,
    repo: RepoId,
    dir: &HostedDir,
    generation: u64,
    from: Index,
    through: Index,
    apps: &[git::sequencer::AppTarget],
) -> std::result::Result<Rendered, String> {
    let core = h.core.borrow();
    let c = core.as_ref().ok_or("not joined")?;
    let fold = &c.m.group_fold().fold;
    // An issue's payload reads the metadata tier, which a new leader loads lazily.
    if !fold.meta.loaded() {
        return Err("the metadata tier is loading".into());
    }
    let sql = h.state.storage().sql();
    let entry = |i: Index| match c.m.entry_at(i) {
        Some(e) => Some(e.clone()),
        None => crate::host::stored_entry::<Repo>(&sql, i),
    };
    render_fold(&api_host(&h.env), fold, entry, (repo, dir, generation), from, through, apps)
}

/// `render` over `fold`, its metadata tier read as a reply reads it (`crate::split::with_filled`), with `entry` the log
/// entry at an index.
#[allow(clippy::too_many_arguments)]
fn render_fold(
    api_host: &str,
    fold: &git::repo::RepoFold,
    entry: impl Fn(Index) -> Option<graftyard_raft::LogEntry<git::repo::RepoEvent>>,
    (repo, dir, generation): (RepoId, &HostedDir, u64),
    from: Index,
    through: Index,
    apps: &[git::sequencer::AppTarget],
) -> std::result::Result<Rendered, String> {
    let m0 = crate::split::mark();
    let r = crate::split::with_filled(fold, |meta| {
        let host = graftyard_api::wire::Host::new(api_host, false).map_err(|e| e.to_string())?;
        render_over(&host, fold, meta, entry, (repo, dir, generation), from, through, apps)
    })?;
    Ok(match crate::split::since(m0) {
        Some(m) => Rendered::Missed(m),
        None => Rendered::Done(r),
    })
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn render_over(
    host: &graftyard_api::wire::Host,
    fold: &git::repo::RepoFold,
    meta: &dyn graftyard_fold::Read,
    entry: impl Fn(Index) -> Option<graftyard_raft::LogEntry<git::repo::RepoEvent>>,
    (repo, dir, generation): (RepoId, &HostedDir, u64),
    from: Index,
    through: Index,
    apps: &[git::sequencer::AppTarget],
) -> std::result::Result<(Vec<NewDelivery>, Vec<(HookId, HookRecord)>, Index), String> {
    let at = dir.home.clone().ok_or("no repository")?;
    let view = graftyard_api::view::Repo { host, at, core: &fold.core, meta, dir };
    let first = fold.first_index();
    let mut rows = Vec::new();
    let mut bytes = 0;
    let mut last = from;
    for i in from.0 + 1..=through.0 {
        // Entries archived before the hook existed predate it; `plan` skips them by the hook's creation time anyway.
        if Index(i) < first {
            last = Index(i);
            continue;
        }
        let e = entry(Index(i)).ok_or_else(|| format!("entry {i} is in neither the member nor the stored log"))?;
        let planned = plan(&fold.core, repo, generation, &e, apps, |w, installation| {
            let row = w.target.and_then(|t| hook_row(&fold.core, t).map(|r| (t, r)));
            let v = payload(&view, w, row.as_ref().map(|(t, r)| (*t, r)), e.at)?;
            let v = match installation {
                Some(i) => graftyard_api::webhooks::with_installation(v, i),
                None => v,
            };
            serde_json::to_vec(&v).ok()
        });
        bytes += planned.iter().map(|r| r.body.len()).sum::<usize>();
        rows.extend(planned);
        last = Index(i);
        if bytes >= BATCH_BYTES {
            break;
        }
    }
    Ok((rows, hooks(&fold.core), last))
}

/// The API host payload URLs name: the edge's `HOST`, which the site scripts get as `GRAFTYARD_HOST`.
pub(crate) fn api_host(env: &Env) -> String {
    env.var("GRAFTYARD_HOST").map(|v| v.to_string()).unwrap_or_else(|_| "graftyard.dev".into())
}

/// When the entry at `i` was appended, by the leader's clock, from the member's log or the stored log.
fn entry_time(h: &Rc<Host<Repo>>, i: Index) -> Option<Timestamp> {
    let core = h.core.borrow();
    let c = core.as_ref()?;
    match c.m.entry_at(i) {
        Some(e) => Some(e.at),
        None => crate::host::stored_entry::<Repo>(&h.state.storage().sql(), i).map(|e| e.at),
    }
}

/// When the entry at `i` was appended, by the leader's clock, if it carries an event other than `HookCursor`; from the
/// member's log or the stored log.
fn event_time(h: &Rc<Host<Repo>>, i: Index) -> Option<Timestamp> {
    let core = h.core.borrow();
    let c = core.as_ref()?;
    let e = match c.m.entry_at(i) {
        Some(e) => e.clone(),
        None => crate::host::stored_entry::<Repo>(&h.state.storage().sql(), i)?,
    };
    match &e.body {
        graftyard_raft::EntryBody::Events(evs)
            if evs.iter().any(|v| !matches!(v, git::repo::RepoEvent::HookCursor(_))) =>
        {
            Some(e.at)
        }
        _ => None,
    }
}

/// `HookCursorCmd` through this member, waiting for its outcome.
async fn commit_cursor(h: &Rc<Host<Repo>>, cursor: HookCursor) -> std::result::Result<(), String> {
    let rid = graftyard_lookup::request_id();
    let cmd = git::repo::RepoCmd::HookCursor(HookCursorCmd { cursor, request: rid });
    let admitted = h.input(|m, t| m.commit(t, rid, cmd)).map_err(|e| e.to_string())?;
    let a = admitted.map_err(|e| crate::host::call_error_json(&e).to_string())?;
    h.served();
    match crate::host::within(std::time::Duration::from_secs(10), h.wait_ticket(a.ticket, None)).await {
        Some(Ok(_)) => Ok(()),
        Some(Err(_)) => Err("member reset".into()),
        None => Err("the cursor did not commit in 10 s".into()),
    }
}

// ---- the object ----

#[durable_object(alarm)]
pub struct HookSequencer {
    state: Rc<State>,
    env: Env,
    seq: Rc<RefCell<Option<Sequencer>>>,
    pruned_at: std::cell::Cell<u64>,
    /// A `save` of attempt reports is scheduled (`save_soon`).
    save_due: Rc<std::cell::Cell<bool>>,
}

/// A delivery's payload is kept in `body`, apart from its `delivery` row, and the object holds in memory only the
/// bodies of deliveries not yet done: on graft-m4a at 10 events/s over 50 hooks, a store that held every 11.7 KB body
/// in its rows and in memory reached about 7,300 deliveries (85 MB of bodies) in 30 s, and its isolate then failed
/// inside `transactionSync` ("Critical", "Reinitializing Wasm application") 21 times in 13 minutes, losing the
/// attempts it was running each time [measured, `tests/m4/results/m4-wp1-hosted.md`, BF-57 run 2]. A done delivery's
/// body is read back from SQLite only for `GET .../deliveries/{id}` and a manual redelivery.
const SCHEMA: [&str; 5] = [
    "CREATE TABLE IF NOT EXISTS core (k INTEGER PRIMARY KEY CHECK (k = 0), v BLOB NOT NULL)",
    "CREATE TABLE IF NOT EXISTS delivery (guid BLOB PRIMARY KEY, row BLOB NOT NULL)",
    "CREATE TABLE IF NOT EXISTS born (k INTEGER PRIMARY KEY CHECK (k = 0), at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS body (guid BLOB PRIMARY KEY, b BLOB NOT NULL)",
    // One body per entry and slot, which every hook of that webhook shares (`body_key`), kept while the store holds a
    // delivery of it. The per-delivery `body` table above is read only for rows written before it.
    "CREATE TABLE IF NOT EXISTS shared_body (k BLOB PRIMARY KEY, b BLOB NOT NULL)",
];

impl DurableObject for HookSequencer {
    fn new(state: State, env: Env) -> Self {
        graftyard_lookup::abort::install();
        // A lane keeps nothing (`lane_post`).
        if !state.id().name().is_some_and(|n| n.starts_with(LANE_PREFIX)) {
            let sql = state.storage().sql();
            for s in SCHEMA {
                sql.exec(s, None).expect("hookseq schema");
            }
        }
        HookSequencer {
            state: Rc::new(state),
            env,
            seq: Rc::default(),
            pruned_at: std::cell::Cell::new(0),
            save_due: Rc::default(),
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        if crate::site_down(&self.env) {
            return Response::error("site down", 503);
        }
        let url = req.url()?;
        if req.method() == Method::Post && url.path() == format!("/lane/{LANE_WIRE}") {
            let run: Vec<Lane> = codec::from_bytes(&req.bytes().await?).map_err(|e| Error::RustError(e.to_string()))?;
            return Response::from_bytes(codec::to_bytes(&lane_run(&run).await));
        }
        self.load()?;
        match (req.method(), url.path()) {
            (Method::Post, "/record") => {
                let r: RecordReq =
                    codec::from_bytes(&req.bytes().await?).map_err(|e| Error::RustError(e.to_string()))?;
                let res = self.record(r)?;
                Response::from_json(&res)
            }
            (Method::Post, "/attempt") => {
                let s: StartWire = req.json().await?;
                self.attempt(s.start()).await?;
                Response::empty()
            }
            (Method::Post, "/route") => {
                let r: RouteReq = req.json().await?;
                let now = Timestamp(now_ms());
                let mut random = [0u8; 16];
                for b in random.iter_mut() {
                    *b = (js_sys::Math::random() * 256.0) as u8;
                }
                let tail: Vec<&str> = r.tail.iter().map(String::as_str).collect();
                // One delivery's page shows its payload, which a done delivery keeps only in SQLite.
                let one = match tail.as_slice() {
                    ["deliveries", n] => n
                        .parse::<u64>()
                        .ok()
                        .and_then(|n| self.seq.borrow().as_ref().and_then(|s| s.get(r.id, n).map(|(d, _)| d.guid))),
                    _ => None,
                };
                if let Some(g) = one {
                    self.ensure_body(&g)?;
                }
                let reply = {
                    let mut g = self.seq.borrow_mut();
                    let seq = g.as_mut().expect("loaded");
                    sequencer_route(seq, &r.cx, r.id, &r.row, &r.method, &tail, &r.query, now, random)
                };
                self.save()?;
                self.kick();
                match reply {
                    Some(reply) => Response::from_json(&WireReply::of(&reply)),
                    None => Response::error("not a sequencer route", 404),
                }
            }
            _ => Response::error("not found", 404),
        }
    }

    async fn alarm(&self) -> Result<Response> {
        if crate::site_down(&self.env) {
            return Response::empty();
        }
        self.load()?;
        self.run().await?;
        Response::empty()
    }
}

/// A `Start` as `/attempt`'s body.
#[derive(Serialize, Deserialize)]
struct StartWire {
    guid: String,
    hook: i64,
    attempt: u64,
    redelivery: bool,
}

impl StartWire {
    fn of(s: &Start) -> StartWire {
        StartWire { guid: s.guid.to_string(), hook: s.hook.0.0, attempt: s.attempt, redelivery: s.redelivery }
    }
    fn start(&self) -> Start {
        Start {
            guid: Guid::parse(&self.guid).unwrap_or(Guid([0; 16])),
            hook: HookId(DbId(self.hook)),
            attempt: self.attempt,
            redelivery: self.redelivery,
        }
    }
}

/// `/route`'s body, from the edge: the sequencer route and what it needs of the repository.
#[derive(Serialize, Deserialize)]
pub struct RouteReq {
    pub cx: RouteCtx,
    pub id: HookId,
    pub row: HookRow,
    pub method: String,
    pub tail: Vec<String>,
    pub query: String,
}

impl HookSequencer {
    fn owner(&self) -> AccountId {
        let name = self.state.id().name().unwrap_or_default();
        AccountId(DbId(name.strip_prefix("hookseq:").and_then(|n| n.parse().ok()).unwrap_or(0)))
    }

    /// Reads the store from SQLite once per isolate. A store born before `GRAFTYARD_HOOKSEQ_RESET_BEFORE` (ms, a site
    /// variable a site day sets) starts empty: the operator's way to discard a site's stores as if lost with it, after
    /// which each consumer refills its chain from the committed `replay_from`.
    fn load(&self) -> Result<()> {
        if self.seq.borrow().is_some() {
            return Ok(());
        }
        let sql = self.state.storage().sql();
        let now = now_ms();
        let reset_before: u64 =
            self.env.var("GRAFTYARD_HOOKSEQ_RESET_BEFORE").ok().and_then(|v| v.to_string().parse().ok()).unwrap_or(0);
        let born = crate::host::rows(&sql, "SELECT at FROM born WHERE k = 0", vec![])?
            .first()
            .map(|r| crate::host::int(&r[0]))
            .transpose()?;
        if born.is_none_or(|b| (b as u64) < reset_before) {
            crate::host::commit_tx(
                &self.state.storage(),
                vec![
                    ("DELETE FROM core", vec![]),
                    ("DELETE FROM delivery", vec![]),
                    ("DELETE FROM body", vec![]),
                    ("DELETE FROM shared_body", vec![]),
                    ("INSERT OR REPLACE INTO born (k, at) VALUES (0, ?)", vec![crate::host::i(now)]),
                ],
            )
            .map_err(Error::RustError)?;
        }
        let core = crate::host::rows(&sql, "SELECT v FROM core WHERE k = 0", vec![])?;
        let seq = match core.first() {
            Some(r) => {
                let c: Sequencer =
                    codec::from_bytes(crate::host::blob(&r[0])?).map_err(|e| Error::RustError(e.to_string()))?;
                // One row at a time, keeping no done delivery's body: rows written before bodies had their own table
                // carry theirs inline, and reading every one at once kept the store's isolate failing in `save` in
                // BF-57's run 3, with about 14,000 of them from runs 1 and 2.
                let mut ds: Vec<HookDelivery> = Vec::new();
                for r in sql.exec("SELECT row FROM delivery", None)?.raw() {
                    let r = r?;
                    let mut d: HookDelivery =
                        codec::from_bytes(crate::host::blob(&r[0])?).map_err(|e| Error::RustError(e.to_string()))?;
                    if d.done {
                        d.body = Box::default();
                    }
                    ds.push(d);
                }
                let undone: Vec<(Guid, Vec<u8>)> =
                    ds.iter().filter(|d| !d.done).map(|d| (d.guid, body_key(d))).collect();
                let mut seq = Sequencer::restore(c, ds);
                for (g, k) in undone {
                    if let Some(b) = read_body(&sql, &g, k)? {
                        seq.set_body(&g, b);
                    }
                }
                seq
            }
            None => Sequencer::new(self.owner(), Timestamp(now)),
        };
        *self.seq.borrow_mut() = Some(seq);
        Ok(())
    }

    /// Writes the core row and the deliveries that changed, in one transaction.
    fn save(&self) -> Result<()> {
        save_seq(&self.state, &self.seq).map_err(Error::RustError)
    }

    fn record(&self, r: RecordReq) -> Result<RecordRes> {
        let now = Timestamp(now_ms());
        let res = {
            let mut g = self.seq.borrow_mut();
            let s = g.as_mut().expect("loaded");
            if r.drop {
                s.drop_chain(r.chain);
            }
            let held = s.recorded(r.chain);
            let probe = r.drop || (r.rows.is_empty() && r.from == Index(0) && r.through == Index(0) && !r.replay);
            let accepted = !probe && (r.replay || held.is_some_and(|h| h >= r.from));
            if accepted {
                s.set_chain_targets(r.chain, &r.hooks);
                s.record(r.chain, r.through, r.rows, now);
            }
            RecordRes {
                accepted: accepted || probe,
                recorded: s.recorded(r.chain),
                cursor: s.cursor(r.chain),
                idle: s.idle(),
            }
        };
        self.save()?;
        self.kick();
        Ok(res)
    }

    /// Asks for the alarm at once, which starts attempts. Attempts start only from the alarm, never from a request's
    /// handler: a Durable Object's calls are charged to the newest request it received, so an attempt started from the
    /// previous attempt's report would run one hop deeper each time, and the runtime refuses a call past its depth
    /// limit (`tests/m3/results/m3-wp5.md`, "Where the depth comes from").
    fn kick(&self) {
        let state = self.state.clone();
        spawn_local(async move {
            let s = state.storage();
            let due = s.get_alarm().await.ok().flatten();
            if due.is_none_or(|d| d > now_ms() as i64) {
                let _ = s.set_alarm(std::time::Duration::from_millis(0)).await;
            }
        });
    }

    /// The alarm's work: starts what the sequencer hands out, each as a call to this object's own `/attempt` that the
    /// alarm does not wait for, and comes back in a second while anything runs (retries and re-sends), or in an hour
    /// to prune finished deliveries.
    async fn run(&self) -> Result<()> {
        let now = Timestamp(now_ms());
        let starts = {
            let mut g = self.seq.borrow_mut();
            let Some(s) = g.as_mut() else { return Ok(()) };
            if now.0 >= self.pruned_at.get() + PRUNE_EVERY_MS {
                self.pruned_at.set(now.0);
                s.prune(now);
                // A shared body goes once the store holds none of its deliveries.
                let held: std::collections::HashSet<Vec<u8>> = s.deliveries().map(body_key).collect();
                let sql = self.state.storage().sql();
                let mut gone: Vec<Vec<u8>> = Vec::new();
                for r in sql.exec("SELECT k FROM shared_body", None)?.raw() {
                    let k = crate::host::blob(&r?[0])?.to_vec();
                    if !held.contains(&k) {
                        gone.push(k);
                    }
                }
                for k in gone {
                    sql.exec("DELETE FROM shared_body WHERE k = ?", vec![k.into()])?;
                }
            }
            s.start(now)
        };
        self.save()?;
        let site = SiteEnv::read(&self.env)?.id.0;
        let name = self.state.id().name().unwrap_or_default();
        for s in starts {
            let env = self.env.clone();
            let name = name.clone();
            self.state.wait_until(async move {
                let r = async {
                    let stub = env.durable_object(&format!("HOOKSEQ_{site}"))?.get_by_name(&name)?;
                    let mut init = RequestInit::new();
                    let body = serde_json::to_string(&StartWire::of(&s))?;
                    init.with_method(Method::Post).with_body(Some(body.into()));
                    stub.fetch_with_request(Request::new_with_init("https://hookseq/attempt", &init)?).await
                };
                if let Err(e) = r.await {
                    // Unreported, the attempt is re-sent under its GUID after `RESEND_AFTER_MS`.
                    console_error!("hookseq attempt {}: {e}", s.attempt);
                }
            });
        }
        let (idle, empty) = self.seq.borrow().as_ref().map_or((true, true), |s| (s.idle(), s.is_empty()));
        let ms = if !idle {
            1_000
        } else if !empty {
            3_600_000
        } else {
            return Ok(());
        };
        let s = self.state.storage();
        if s.get_alarm().await?.is_none_or(|d| d > now_ms() as i64 + ms) {
            s.set_alarm(std::time::Duration::from_millis(ms as u64)).await?;
        }
        Ok(())
    }

    /// One attempt and its run: the request for the delivery's hook as it is now, and for up to `RUN_MAX` deliveries
    /// queued behind it (`Sequencer::queued_after`), sent in order through the hook's lane in one call, then reported.
    /// Then, while the sequencer hands this queue its next attempt (`Sequencer::next_in_queue`), runs that one too in
    /// the same call: a queue busy with one event after another no longer waits a whole `start` round between its
    /// attempts, which held healthy first attempts to a p99 of 6.8 s in BF-57's run 2, nor a lane round trip per
    /// attempt, which held them to 2.1 s in run 14.
    /// A call chains for at most `CHAIN_FOR_MS`, so the alarm invocation that started it never holds it for long; a
    /// call cut short leaves its attempt to be re-sent under its GUID after `RESEND_AFTER_MS`.
    async fn attempt(&self, first: Start) -> Result<()> {
        let t0 = now_ms();
        let mut next = Some(first);
        while let Some(s) = next.take() {
            let last = self.attempt_run(s).await?;
            if now_ms() >= t0 + CHAIN_FOR_MS {
                break;
            }
            next = self.seq.borrow_mut().as_mut().expect("loaded").next_in_queue(&last, Timestamp(now_ms()));
        }
        self.kick();
        Ok(())
    }

    /// `s` and the run behind it, sent and reported; answers the last attempt reported.
    async fn attempt_run(&self, s: Start) -> Result<Start> {
        let behind = self.seq.borrow().as_ref().expect("loaded").queued_after(&s, RUN_MAX);
        let mut guids = Vec::new();
        let mut reqs = Vec::new();
        let mut failed = None;
        for g in std::iter::once(s.guid).chain(behind) {
            match self.lane_request(&g, s.hook).await? {
                Ok(r) => {
                    guids.push(g);
                    reqs.push(r);
                }
                // The head's failure is its report; a later one ends the run before it.
                Err(e) => {
                    if reqs.is_empty() {
                        guids.push(g);
                        failed = Some(e);
                    }
                    break;
                }
            }
        }
        let call_at = now_ms();
        let results = match failed {
            Some(e) => vec![Sent { at_ms: 0, ms: 0, status: None, timed_out: false, response: Some(e) }],
            None => lane_post(&self.env, s.hook, &reqs).await,
        };
        let mut prev = s.clone();
        let mut last = s;
        for (k, (g, r)) in guids.iter().zip(results).enumerate() {
            let sent_at = call_at + r.at_ms;
            let cur = if k == 0 {
                prev.clone()
            } else {
                // The run sent it after `prev`; it is recorded as that queue's attempt, or left to be sent again.
                let Some(c) =
                    self.seq.borrow_mut().as_mut().expect("loaded").next_in_run(&prev, *g, Timestamp(sent_at))
                else {
                    break;
                };
                c
            };
            self.seq.borrow_mut().as_mut().expect("loaded").report(
                cur.attempt,
                Timestamp(sent_at + r.ms),
                r.status,
                r.timed_out,
                r.response.as_deref(),
            );
            console_log!(
                "hookseq {} {} hook {} attempt {} {:?} {}ms",
                self.owner().0.0,
                cur.guid,
                cur.hook.0.0,
                cur.attempt,
                r.status,
                now_ms().saturating_sub(sent_at)
            );
            last = cur.clone();
            prev = cur;
        }
        self.save_soon();
        Ok(last)
    }

    /// The request for delivery `guid` to `hook` as the hook is now, signed; `Err` with the reason it cannot be sent
    /// (the delivery or hook is gone, or the secret could not be unwrapped: never an unsigned attempt).
    async fn lane_request(&self, guid: &Guid, hook: HookId) -> Result<std::result::Result<Lane, String>> {
        self.ensure_body(guid)?;
        let built = {
            let g = self.seq.borrow();
            let seq = g.as_ref().expect("loaded");
            match (seq.delivery(guid), seq.target(hook)) {
                (Some(d), Some(t)) => Some((d.clone(), t.clone())),
                _ => None,
            }
        };
        let Some((d, t)) = built else { return Ok(Err("the delivery or its hook is gone".to_owned())) };
        let secret = match self.secret(&t).await {
            Ok(s) => s,
            Err(e) => return Ok(Err(format!("the hook secret could not be unwrapped: {e}"))),
        };
        let target = match hook.as_app() {
            Some(app) => ("integration", app.0.0),
            None => ("repository", d.repo.map_or(0, |r| r.0.0)),
        };
        let r = request(&api_host(&self.env), &d, &t, target, secret.as_ref());
        Ok(Ok(Lane {
            url: r.url,
            headers: r.headers.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
            body: r.body,
        }))
    }

    /// Writes what changed within `REPORT_SAVE_MS`, in one transaction with every other report of the window.
    fn save_soon(&self) {
        if self.save_due.replace(true) {
            return;
        }
        let (state, seq, due) = (self.state.clone(), self.seq.clone(), self.save_due.clone());
        spawn_local(async move {
            worker::Delay::from(std::time::Duration::from_millis(REPORT_SAVE_MS)).await;
            due.set(false);
            if let Err(e) = save_seq(&state, &seq) {
                console_error!("hookseq save: {e}");
                // The writes failed: reset the object, as a failed synchronous `save` does through its error.
                crate::host::abort(&state, "graftyard hookseq storage write failed");
            }
        });
    }

    /// Puts a delivery's body back in memory from `body` when it is not there: a done delivery's, for a manual
    /// redelivery or `GET .../deliveries/{id}`.
    fn ensure_body(&self, guid: &Guid) -> Result<()> {
        let mut g = self.seq.borrow_mut();
        let seq = g.as_mut().expect("loaded");
        let key = seq.delivery(guid).filter(|d| d.body.is_empty()).map(body_key);
        if let Some(k) = key
            && let Some(b) = read_body(&self.state.storage().sql(), guid, k)?
        {
            seq.set_body(guid, b);
        }
        Ok(())
    }

    /// The hook's secret, unwrapped by `graft-ops` once per isolate.
    async fn secret(&self, t: &HookRecord) -> std::result::Result<Option<HookSecret>, String> {
        let Some(w) = &t.secret else { return Ok(None) };
        let key = codec::to_bytes(w);
        if let Some(s) = SECRETS.with(|m| m.borrow().get(&key).cloned()) {
            return Ok(Some(s));
        }
        let s = unwrap(&self.env, w).await?;
        SECRETS.with(|m| m.borrow_mut().insert(key, s.clone()));
        Ok(Some(s))
    }
}

/// `HookSequencer::save`: the core row and the deliveries that changed, in one transaction.
fn save_seq(state: &State, seq: &RefCell<Option<Sequencer>>) -> std::result::Result<(), String> {
    let mut g = seq.borrow_mut();
    let Some(s) = g.as_mut() else { return Ok(()) };
    let mut stmts: Vec<crate::family::Stmt> = Vec::new();
    let mut done = Vec::new();
    for (guid, d) in s.take_dirty() {
        let key: SqlStorageValue = guid.0.to_vec().into();
        match d {
            Some(d) => {
                // A delivery's first write carries its body, which goes to `shared_body` once per entry and slot; the
                // row never does.
                if d.attempts.is_empty() && !d.body.is_empty() {
                    stmts.push((
                        "INSERT OR IGNORE INTO shared_body (k, b) VALUES (?, ?)",
                        vec![body_key(d).into(), d.body.to_vec().into()],
                    ));
                }
                let row = HookDelivery { body: Box::default(), ..d.clone() };
                stmts.push((
                    "INSERT OR REPLACE INTO delivery (guid, row) VALUES (?, ?)",
                    vec![key, codec::to_bytes(&row).into()],
                ));
                if d.done {
                    done.push(guid);
                }
            }
            None => {
                stmts.push(("DELETE FROM delivery WHERE guid = ?", vec![key.clone()]));
                stmts.push(("DELETE FROM body WHERE guid = ?", vec![key]));
            }
        }
    }
    for g in done {
        s.take_body(&g);
    }
    stmts.push(("INSERT OR REPLACE INTO core (k, v) VALUES (0, ?)", vec![codec::to_bytes(&*s).into()]));
    crate::host::commit_tx(&state.storage(), stmts)
}

/// Where a delivery's body is kept in `shared_body`: its (chain, index, slot), which every hook of one webhook shares,
/// or a ping's own GUID. One copy per entry and slot: graft-m4a's bf57b wrote 20 copies of each 11.7 KB payload, about
/// 234 KB an entry, and an attempt whose POST the output gate held behind such a `/record` write took 114 ms at p50
/// against 36 ms with none (BF-57 run 10, `tests/m4/results/m4-wp1-hosted.md`) [measured].
fn body_key(d: &HookDelivery) -> Vec<u8> {
    match d.entry {
        Some(e) => codec::to_bytes(&e),
        None => d.guid.0.to_vec(),
    }
}

/// A delivery's body: from `shared_body` by `key`; for one written before that table, from `body`, or from before
/// that, the row itself.
fn read_body(sql: &SqlStorage, guid: &Guid, key: Vec<u8>) -> Result<Option<Box<[u8]>>> {
    let rows = crate::host::rows(sql, "SELECT b FROM shared_body WHERE k = ?", vec![key.into()])?;
    if let Some(r) = rows.first() {
        return Ok(Some(crate::host::blob(&r[0])?.into()));
    }
    let key: SqlStorageValue = guid.0.to_vec().into();
    let rows = crate::host::rows(sql, "SELECT b FROM body WHERE guid = ?", vec![key.clone()])?;
    if let Some(r) = rows.first() {
        return Ok(Some(crate::host::blob(&r[0])?.into()));
    }
    let rows = crate::host::rows(sql, "SELECT row FROM delivery WHERE guid = ?", vec![key])?;
    let Some(r) = rows.first() else { return Ok(None) };
    let d: HookDelivery = codec::from_bytes(crate::host::blob(&r[0])?).map_err(|e| Error::RustError(e.to_string()))?;
    Ok((!d.body.is_empty()).then_some(d.body))
}

async fn unwrap(env: &Env, w: &Wrapped) -> std::result::Result<HookSecret, String> {
    let ops = env.service("OPS").map_err(|_| "no graft-ops binding")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(serde_json::to_string(w).map_err(|e| e.to_string())?.into()));
    let mut r = ops.fetch("https://graft-ops/unwrap", Some(init)).await.map_err(|e| e.to_string())?;
    if r.status_code() != 200 {
        return Err(format!("graft-ops answered {}", r.status_code()));
    }
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    let hex = v["secret"].as_str().ok_or("no secret")?;
    Ok(HookSecret(crate::host::unhex(hex).ok_or("not hex")?.into()))
}

/// POSTs one attempt under `ATTEMPT_DEADLINE_MS`: the status, whether it timed out, and the response body's start.
async fn post(r: &Lane) -> (Option<u16>, bool, Option<String>) {
    let headers = Headers::new();
    for (k, v) in &r.headers {
        let _ = headers.set(k, v);
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_headers(headers).with_body(Some(js_sys::Uint8Array::from(&r.body[..]).into()));
    let req = match Request::new_with_init(&r.url, &init) {
        Ok(q) => q,
        Err(e) => return (None, false, Some(e.to_string())),
    };
    let ctrl = AbortController::default();
    let signal = ctrl.signal();
    let deadline = std::time::Duration::from_millis(ATTEMPT_DEADLINE_MS);
    let sent = async {
        let mut res = Fetch::Request(req).send_with_signal(&signal).await?;
        let status = res.status_code();
        let text = res.text().await.unwrap_or_default();
        Ok::<_, Error>((status, text))
    };
    match crate::host::within(deadline, sent).await {
        Some(Ok((status, text))) => (Some(status), false, Some(text.chars().take(1024).collect())),
        Some(Err(e)) => (None, false, Some(e.to_string())),
        None => {
            ctrl.abort();
            (None, true, None)
        }
    }
}

/// A lane: an object of this class named `hooklane:<hook>` on the store's site, which keeps nothing and only sends
/// the requests the store hands it (`/lane`) and answers each result. The POST runs outside the store object, whose
/// own outgoing fetches waited behind its other work: with 49 busy queues a POST took 205 to 301 ms at p50 from inside
/// one object, the same from a stateless invocation of the site script over its own `SITE` binding (which runs beside
/// its caller), and 7 ms from a separate object [measured, probes `graft-m4-probe-sb5` and `-sb8`, 2026-11-13,
/// `tests/m4/results/m4-wp1-hosted.md`, BF-57 run 13]. Calls go one way, store to lane, so no call cycle forms
/// (`tests/m3/results/m3-wp5.md`, "Where the depth comes from"). One lane per hook: it carries at most that hook's two
/// queues' attempts at once.
const LANE_PREFIX: &str = "hooklane:";
/// The lane wire's version, in the lane's name and route. A running object keeps its old code until it restarts, so
/// after site day 17 a new store's calls reached lanes still on day 16's code, and every attempt for about 90 s failed
/// to decode ("Hit the end of buffer", BF-57 run 15) [measured]. A new wire takes the next version: new lanes, which
/// only ever ran it. Bump it with any change to `Lane` or `Sent` or what a lane does.
const LANE_WIRE: u32 = 2;

/// One attempt's request, signed by the store, so a lane never holds the hook's secret.
#[derive(Serialize, Deserialize)]
struct Lane {
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// One request's result from a lane: when it was sent (ms after the lane was called) and how long it took.
#[derive(Serialize, Deserialize)]
struct Sent {
    at_ms: u64,
    ms: u64,
    status: Option<u16>,
    timed_out: bool,
    response: Option<String>,
}

/// The deliveries one lane call sends after its head at most [guess].
const RUN_MAX: usize = 8;
/// A lane starts no request of a run past this long after the run began [guess], so one call lasts at most this and
/// one attempt deadline.
const RUN_FOR_MS: u64 = 2_000;

/// A lane's run: the requests in order, one at a time, stopping at the first that is not answered 2xx (a hook with
/// `retry` holds its queue on a failure, and a run must not pass it) and at `RUN_FOR_MS`.
async fn lane_run(run: &[Lane]) -> Vec<Sent> {
    let t0 = now_ms();
    let mut out = Vec::new();
    for r in run {
        if !out.is_empty() && now_ms() >= t0 + RUN_FOR_MS {
            break;
        }
        let at = now_ms();
        let (status, timed_out, response) = post(r).await;
        let ok = status.is_some_and(|s| (200..300).contains(&s));
        out.push(Sent { at_ms: at - t0, ms: now_ms() - at, status, timed_out, response });
        if !ok {
            break;
        }
    }
    out
}

/// `lane_run` through `hook`'s lane on this site. A lane that does not answer in time counts as one failed (timed
/// out) attempt of the run's head; the rest stay queued.
async fn lane_post(env: &Env, hook: HookId, run: &[Lane]) -> Vec<Sent> {
    let call = async {
        let site = SiteEnv::read(env)?;
        let region = site.sites.get(site.id).ok_or("this site is not in GRAFTYARD_SITES")?.region;
        let stub = env
            .durable_object(&format!("HOOKSEQ_{}", site.id.0))?
            .get_by_name_with_location_hint(&format!("{LANE_PREFIX}{LANE_WIRE}:{}", hook.0.0), region.hint())?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post).with_body(Some(js_sys::Uint8Array::from(&codec::to_bytes(run)[..]).into()));
        let mut res = stub
            .fetch_with_request(Request::new_with_init(&format!("https://hookseq/lane/{LANE_WIRE}"), &init)?)
            .await?;
        if res.status_code() != 200 {
            return Err(Error::RustError(format!("lane answered {}", res.status_code())));
        }
        codec::from_bytes::<Vec<Sent>>(&res.bytes().await?).map_err(|e| Error::RustError(e.to_string()))
    };
    let deadline = std::time::Duration::from_millis(ATTEMPT_DEADLINE_MS + RUN_FOR_MS + 5_000);
    let failed =
        |timed_out: bool, response: Option<String>| vec![Sent { at_ms: 0, ms: 0, status: None, timed_out, response }];
    match crate::host::within(deadline, call).await {
        Some(Ok(r)) if !r.is_empty() => r,
        Some(Ok(_)) => failed(false, Some("the delivery lane sent nothing".into())),
        Some(Err(e)) => failed(false, Some(format!("the delivery lane failed: {e}"))),
        None => failed(true, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graftyard_identity::{AppId, AppRecord, ClientId, PermissionSet, Slug};

    fn app(id: i64, slug: &str) -> (AppId, AppRecord) {
        let a = AppId(DbId(id));
        let rec = AppRecord {
            id: a,
            slug: Slug::parse(slug).unwrap(),
            name: slug.into(),
            client: ClientId::for_app(a),
            keys: Default::default(),
            permissions: PermissionSet::default(),
            events: Default::default(),
            webhook: None,
            webhook_secret: None,
            client_secrets: Default::default(),
            callbacks: Default::default(),
            public: false,
        };
        (a, rec)
    }

    /// F287: rows read before an entry committed do not render it, so an App installed just before the entry is
    /// read in, however young the held rows; rows read after it do, and a batch stops before its first entry newer
    /// than its rows.
    #[test]
    fn app_rows_render_only_entries_committed_before_they_were_read() {
        // LF-19 r1: rows read at 01:48:29, the vendor App installed at 01:50:50, its pull request at 01:51:08.
        let (read, installed, pr) = (1_796_348_909_000, 1_796_349_050_000, 1_796_349_068_000);
        assert!(installed < pr);
        assert!(!rows_serve(read, pr), "rows from before the installation never render the pull request");
        assert!(!rows_serve(pr - 1, pr), "rows a moment older than the entry are read again");
        assert!(rows_serve(pr, pr) && rows_serve(pr + 400, pr), "rows read after the entry render it");

        let times = [pr - 3_000, pr, pr + 1_000, pr + 2_000];
        let at = |i: Index| times.get(i.0 as usize - 11).copied();
        assert_eq!(rows_cover(pr + 500, Index(10), Index(14), at), Index(12), "stops before the first newer entry");
        assert_eq!(rows_cover(pr + 5_000, Index(10), Index(14), at), Index(14));
        assert_eq!(
            rows_cover(pr - 1, Index(11), Index(14), at),
            Index(11),
            "nothing past rows older than the next entry"
        );

        // The rows read after the installation name the vendor App as a target of the repository.
        let repo = RepoId(DbId(65_654));
        assert!(OwnerApps::default().targets(repo).is_empty());
        let (vendor, mut rec) = app(7_143_424, "claude-lf19-r1");
        rec.events = smallvec::smallvec![graftyard_identity::EventKind("pull_request".into())];
        rec.webhook = Some(graftyard_identity::Url("https://sink.example/hooks/claude".into()));
        let row = graftyard_identity::InstallationRow {
            app: vendor,
            repos: graftyard_identity::RepoScope::Selected(smallvec::smallvec![repo]),
            permissions: PermissionSet::default(),
        };
        let state = graftyard_identity::InstallationState { row: Some(row), not_before: Timestamp(0) };
        let read = OwnerApps {
            installations: [(graftyard_identity::InstallationId(DbId(7_190_007)), state)].into(),
            apps: [(vendor, rec)].into(),
        };
        assert_eq!(read.targets(repo).iter().map(|t| t.hook).collect::<Vec<_>>(), [HookId::app(vendor)]);
    }

    /// F143's first assignment: the round's directory was read before any row named `graftyard-agent`'s bot, so it
    /// holds the owner's login and no bot's. With the App rows the round holds, the assignee renders as
    /// `graftyard-agent[bot]` with the App's id; a bot whose App is not installed on the owner still reads `ghost[bot]`.
    #[test]
    fn a_directory_read_before_the_bot_was_named_renders_it_from_the_app_rows() {
        let owner = AccountId(DbId(7_100_001));
        let (agent, rec) = app(3_801_088, "graftyard-agent");
        let apps = OwnerApps { apps: [(agent, rec)].into(), ..OwnerApps::default() };
        let mut dir = HostedDir { logins: [(owner.0.0, "m3org".to_owned())].into(), ..HostedDir::default() };
        let host = graftyard_api::wire::Host::new("ghes.example.com", false).unwrap();
        let user = |d: &HostedDir, a: AccountId| graftyard_api::wire::simple_user(&host, d, Some(a));

        assert_eq!(user(&dir, agent.bot())["login"], "ghost[bot]", "the directory as read: F143's payload");
        apps.name_bots(&mut dir.logins);
        let who = user(&dir, agent.bot());
        assert_eq!(
            (&who["login"], &who["id"], &who["type"]),
            (&json!("graftyard-agent[bot]"), &json!(3_801_088), &json!("Bot"))
        );
        assert_eq!(user(&dir, owner)["login"], "m3org");
        assert_eq!(user(&dir, AppId(DbId(42)).bot())["login"], "ghost[bot]");
    }
}

/// Webhook payloads over a split parent (`crate::split`): a body written before the seed is filled from the child.
#[cfg(test)]
mod split_tests {
    use super::*;
    use graftyard_fold::Val;
    use graftyard_git::hooks::HookContentType;
    use graftyard_git::issues::{IssueCapture, IssueChange, IssueNumber, StateReason};
    use graftyard_git::repo::{RepoEvent, RepoFold};
    use graftyard_git::split::{REPO_FORMAT_SPLIT, SLIMMED, SplitEntry};
    use graftyard_git::tiers::get_rec;
    use graftyard_identity::EventKind;
    use graftyard_raft::{EntryBody, Fold as _, LogEntry, PREV_ZERO, TierSet, digest};
    use graftyard_types::Tier;
    use smallvec::SmallVec;

    const REPO: RepoId = RepoId(DbId(43));
    const OWNER: AccountId = AccountId(DbId(9));

    /// Entries 1 to 4: a hook, issue #1 opened with its body, then `MetaSplit` and a metadata snapshot at 3 (the seed),
    /// then the seed, the drop, the whole slim pass, and #1 closed after it.
    fn append(f: &mut RepoFold, log: &mut Vec<LogEntry<RepoEvent>>, body: EntryBody<RepoEvent>) {
        let tiers = match &body {
            EntryBody::Events(v) => graftyard_git::tiers::tier_of(&v[0]).union(TierSet::CORE),
            _ => TierSet::CORE,
        };
        let e = LogEntry {
            term: graftyard_raft::Term(1),
            index: Index(log.len() as u64 + 1),
            prev: log.last().map_or(PREV_ZERO, digest),
            format: REPO_FORMAT_SPLIT,
            tiers,
            at: Timestamp(1_700_000_000_000 + log.len() as u64),
            requests: SmallVec::new(),
            extend: None,
            body,
        };
        f.apply_entry(&e);
        log.push(e);
    }

    /// Entries: an id block, a hook, issue #1 opened with its body (the seed's snapshot is at this index), then
    /// `MetaSplit`, `MetaSeed`, `MetaDropped`, the whole slim pass, and #1 closed after it. With `split` false, the same
    /// chain without its split entries.
    fn chain(split: bool) -> (RepoFold, Vec<LogEntry<RepoEvent>>) {
        let (mut f, mut log) = (RepoFold::new(REPO, OWNER), Vec::new());
        let ev = |e: RepoEvent| EntryBody::Events(vec![e]);
        append(&mut f, &mut log, EntryBody::IdBlock(graftyard_types::IdBlock::whole(0, 1).unwrap()));
        let record = HookRecord {
            url: graftyard_identity::Url("https://ci.example/hook".into()),
            events: smallvec::smallvec![EventKind("*".into())],
            content_type: HookContentType::Json,
            active: true,
            insecure_ssl: false,
            secret: None,
            retry: false,
        };
        let hook = RepoEvent::Hook { id: HookId(DbId(5)), record: Some(record), actor: Some(OWNER), created: true };
        append(&mut f, &mut log, ev(hook));
        let capture = IssueCapture {
            id: DbId(70),
            author: Some(OWNER),
            title: "it breaks".into(),
            body: "steps to reproduce".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        };
        append(&mut f, &mut log, ev(RepoEvent::IssueOpened { n: IssueNumber(1), capture }));
        if split {
            let seed = Index(log.len() as u64);
            append(&mut f, &mut log, ev(RepoEvent::Split(SplitEntry::MetaSplit { child: ChainId::RepoMeta(REPO) })));
            let key = graftyard_git::key::R2Key::Snapshot {
                chain: ChainId::Repo(REPO),
                tier: Tier::Metadata,
                from: Index(0),
                to: seed,
                digest: graftyard_types::Digest([1; 32]),
            };
            append(&mut f, &mut log, ev(RepoEvent::Split(SplitEntry::MetaSeed { at: seed, key })));
            append(&mut f, &mut log, ev(RepoEvent::Split(SplitEntry::MetaDropped { seed })));
            append(&mut f, &mut log, ev(RepoEvent::Split(SplitEntry::MetaSlim)));
        }
        let close = IssueChange::State { open: false, reason: Some(StateReason::Completed) };
        append(&mut f, &mut log, ev(RepoEvent::IssueChanged { n: IssueNumber(1), change: close, actor: Some(OWNER) }));
        (f, log)
    }

    /// The `issues.closed` delivery of the last entry, rendered as `render` renders it, or the child rows it missed.
    fn closed(f: &RepoFold, log: &[LogEntry<RepoEvent>]) -> (Option<Value>, Option<Value>) {
        let mut dir = HostedDir {
            home: Some(RepoRef { id: REPO, owner: "m3org".into(), owner_id: OWNER, name: "r".into() }),
            ..HostedDir::default()
        };
        dir.logins.insert(OWNER.0.0, "m3org".into());
        let last = Index(log.len() as u64);
        let entry = |i: Index| log.get(i.0 as usize - 1).cloned();
        let (rows, _, through) =
            match render_fold("ghes.example.com", f, entry, (REPO, &dir, 1), Index(last.0 - 1), last, &[]).unwrap() {
                Rendered::Done(r) => r,
                Rendered::Missed(m) => return (None, Some(m)),
            };
        assert_eq!(through, last);
        let miss = None;
        let body = rows.iter().find(|r| r.event.as_ref() == "issues").map(|r| serde_json::from_slice(&r.body).unwrap());
        (body, miss)
    }

    /// F268's regression: a pre-seed issue closed after the split. Before the child's row is read, the render names
    /// the row it missed; once held, `issue.body` is the opening body, byte for byte as before the split, and never
    /// `SLIMMED`.
    #[test]
    fn a_pre_seed_issues_closed_payload_carries_the_childs_body() {
        let (f, log) = chain(true);
        let row = get_rec::<graftyard_git::tiers::IssueRow>(&f.meta, "issue", &[Val::Int(1)]).unwrap();
        assert_eq!(&*row.body, SLIMMED, "the parent's row was slimmed");
        let (_, miss) = closed(&f, &log);
        assert_eq!(miss, Some(json!({ "missedChild": [[REPO, "issue", [Val::Int(1)]]] })));

        // The child's row is the parent's at the seed: the same row with its body.
        let mut child = row.clone();
        child.body = "steps to reproduce".into();
        let cols = vec![Val::Blob(postcard::to_allocvec(&child).unwrap().into())];
        crate::split::keep_for_test(REPO, "issue", vec![Val::Int(1)], Some(cols));
        let (body, miss) = closed(&f, &log);
        assert_eq!(miss, None);
        let body = body.expect("an issues delivery");
        assert_eq!(body["action"], "closed");
        assert_eq!(body["issue"]["body"], "steps to reproduce", "{body}");

        // The same payload, byte for byte, as the chain without the split renders it.
        let (whole, log) = chain(false);
        let (want, _) = closed(&whole, &log);
        assert_eq!(serde_json::to_vec(&body).unwrap(), serde_json::to_vec(&want.unwrap()).unwrap());
    }
}
