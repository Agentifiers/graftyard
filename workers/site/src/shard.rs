//! The git cache shard class on a site script (`design/DESIGN.md`, Shape, "Git cache shards (derived)"): the M1-WP5
//! container behind `graftyard_git::host::ShardHost`, catching up behind its `IngestCursor` from the repository's
//! group before every call. The group is found by the lookup rule from the repository's owner (`RepoOwner` on
//! `Names`) and the owner's record, and read through its leader: `/read` for the core refs, `/entries` for the packs.
//!
//! Routes, each with `?repo=<id>` (a root repository's id is its network's): `POST /validate` (the tips, then the
//! pack), `GET /info-refs`, `POST /upload-pack`, `POST /catchup`, `GET /fsck`, `GET /status`, `POST /teardown`, and
//! `POST /promote` (a JSON list of ingested packs' SHA-256 hex: the home shard's half of `Promoted`), and
//! `POST /merge?base=<oid>&head=<oid>` (the `PrSync` consumer's test merge, `graftyard_git::prsync::MergeAnswer`), and
//! with `method=&heads=&ns=` `GitCacheShard::merge` for a real merge or a queue group
//! (`graftyard_git::merge_cache::ChainAnswer`), and `POST /predict` (`GitCacheShard::predict`, a JSON body, the
//! `Insights` consumer's; `graftyard_git::predict::PredictAnswer`).
//!
//! On a hot group a cold shard's rehydrate reads a log tail that can hold gigabytes of inline packs, which outlasts any
//! caller (`tests/am1/results/b0-30.md`, "Blocked on", 9 to 11). So a catch-up runs inside the object, not inside the
//! call that started it: it goes on after its caller stops waiting, saving every page, and the shard's alarm restarts
//! one an isolate reset cut off. A caller that passes `wait=<s>` waits at most that long and is answered 503
//! `{"warming": true}` after it. A caller with another shard to try (`next=1`) gets that at once while a rehydrate runs
//! here, and so does a pool shard asked to validate a push while it has no cursor; the first shard validates the push
//! itself.

use graftyard_git::group::RefsPage;
use graftyard_git::host::{R2, ShardHost};
use graftyard_git::{ChainLog, Compacted, Head, LogPacks, Promoted, Serve, StoreError};
use graftyard_lookup::Bindings;
use graftyard_types::{ChainId, DbId, Index, NetworkId, PlacementRecord, RepoId, SiteId, Timestamp};
use serde_json::{Value, json};
use worker::*;

use crate::{SiteEnv, now_ms};

thread_local! {
    /// Per (shard object instance, network): the catch-up running in the background, which a caller that stops waiting
    /// leaves running, and the callers waiting for it. Keyed by instance, not object: a reset object (`ctx.abort()`)
    /// can come back in the same isolate, where its old run's future never ends, and keyed by the object id every
    /// catch-up after the reset waited on that run (`tests/am1/results/rehydrate-batch.md`, "Resume, hosted").
    static RUNS: std::cell::RefCell<std::collections::HashMap<(String, i64), Run>> = Default::default();
    /// Per (shard object, network), the log index the latest catch-up reached on each chain it read, for
    /// `x-graft-cursor`, which reports the call's own chain's (`cursor_at`).
    static CURSORS: std::cell::RefCell<std::collections::HashMap<(String, i64), ChainCursors>> = Default::default();
    /// Per (shard object, network), the latest catch-up's report, which `/catchup` answers.
    static REPORTS: std::cell::RefCell<std::collections::HashMap<(String, i64), Value>> = Default::default();
    /// Per network, the k its group's fold held at this isolate's latest catch-up (`ranges`' `fanout`), when this
    /// isolate's first shard of it last reported `NetworkLoad` (`crate::fanout`), and the pool slots its site's
    /// ledger last answered it holds.
    static FANOUT: std::cell::RefCell<std::collections::HashMap<i64, Fan>> = Default::default();
    /// Per (shard object instance, network), when this isolate last told the container that moved load arrived
    /// (`graftyard_git::maint_hold`, at most once per `MAINT_HOLD_EVERY`).
    static MAINT_HELD: std::cell::RefCell<std::collections::HashMap<(String, i64), u64>> = Default::default();
    /// Per pool shard object name, when it last answered a forwarded push `warming` (`graftyard_git::pool_forward`).
    static POOL_COLD: std::cell::RefCell<std::collections::HashMap<String, u64>> = Default::default();
    /// Per (shard object instance, network): the composed-miss chain's step running in the background (`Compose`),
    /// the depth-1 upload-packs waiting for it, and the chain its container last held: the head the builder last put
    /// to the buckets, or the one another shard installed.
    static COMPOSES: std::cell::RefCell<std::collections::HashMap<(String, i64), ComposeRun>> = Default::default();
    /// Per shard object, the stock upload-packs waiting for one of its container's `STOCK_MAX` slots, across every
    /// network, which share the container's memory (`graftyard_git::compose::StockLine`).
    static STOCK: std::cell::RefCell<std::collections::HashMap<String, std::rc::Rc<std::cell::RefCell<graftyard_git::compose::StockLine>>>> = Default::default();
    /// Per shard object, its merge calls to its container in flight and waiting (`graftyard_git::merge_cache::MergeGate`).
    static MERGES: std::cell::RefCell<std::collections::HashMap<String, std::rc::Rc<std::cell::RefCell<graftyard_git::merge_cache::MergeGate>>>> = Default::default();
}

/// A catch-up's log index on each chain it read (`CURSORS`).
type ChainCursors = Vec<(ChainId, u64)>;

/// An upload-pack's deadline when its caller names no `wait` [guess: the edge's `VALIDATE_WAIT_OTHER_S`]. Every wait of
/// one upload-pack (the chain, the running catch-up, a later one, a stock slot) draws on one deadline, so none waits
/// unbounded: m1b34's misses waited out a stuck catch-up 29 to 99 s before their 15 s started (`b034-attr.md`).
const UPLOAD_PACK_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
struct ComposeRun {
    running: bool,
    waiters: Vec<futures_channel::oneshot::Sender<()>>,
    synced: Option<graftyard_git::compose::ChainHead>,
}

/// How long a composable depth-1 upload-pack waits for its shard's chain step before it goes on [guess]: a base of
/// linux took 11 CPU-s to build and is 300 MB to fetch, and past this the container serves stock, as with no chain.
const COMPOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// One network's composed-miss chain on one shard object (`graftyard_git::host::ShardHost::ready_chain`). It is its
/// own step, run in the background after this shard's catch-ups on the builder and before a composable upload-pack
/// everywhere: no validate or catch-up waits for it, only the depth-1 upload-packs that the chain may answer.
#[derive(Clone)]
struct Compose {
    state: std::rc::Rc<State>,
    env: Env,
    obj: String,
    net: NetworkId,
    record: PlacementRecord,
}

impl Compose {
    fn key(&self) -> (String, i64) {
        (self.obj.clone(), self.net.0.0)
    }

    /// Starts a step unless one runs. `miss`: a composable upload-pack asks, so any shard installs the chain; after a
    /// catch-up (`!miss`) only the builder and the chain sites' shards step (`compose::steps_after_catch_up`).
    fn start(&self, miss: bool) {
        let started = COMPOSES.with(|m| {
            let mut m = m.borrow_mut();
            let run = m.entry(self.key()).or_default();
            !std::mem::replace(&mut run.running, true)
        });
        if !started {
            return;
        }
        let me = self.clone();
        self.state.wait_until(async move {
            let synced = COMPOSES.with(|m| m.borrow().get(&me.key()).and_then(|r| r.synced.clone()));
            let r = me.run(miss, synced).await;
            if let Err(e) = &r {
                console_error!("shard compose {}: {e}", me.net.0.0);
            }
            let waiters = COMPOSES.with(|m| {
                let mut m = m.borrow_mut();
                let run = m.entry(me.key()).or_default();
                run.running = false;
                if let Ok(Some(h)) = r {
                    run.synced = Some(h);
                }
                std::mem::take(&mut run.waiters)
            });
            for w in waiters {
                let _ = w.send(());
            }
        });
    }

    /// Waits for a step that starts after this call, at most `COMPOSE_WAIT`, only while this object has seen no chain
    /// on its container: one that has starts the step in the background and goes on, since the container composes
    /// from a chain behind HEAD too.
    async fn ready(&self) {
        if COMPOSES.with(|m| m.borrow().get(&self.key()).is_some_and(|r| r.synced.is_some())) {
            self.start(true);
            return;
        }
        crate::host::within(COMPOSE_WAIT, self.next_step()).await;
    }

    /// Ends when a step that starts after this call ends: the running one first, then this call's own.
    async fn next_step(&self) {
        let ended = || {
            let (tx, rx) = futures_channel::oneshot::channel();
            COMPOSES.with(|m| m.borrow_mut().entry(self.key()).or_default().waiters.push(tx));
            rx
        };
        if COMPOSES.with(|m| m.borrow().get(&self.key()).is_some_and(|r| r.running)) {
            let _ = ended().await;
        }
        let rx = ended();
        self.start(true);
        let _ = rx.await;
    }

    async fn run(
        &self,
        miss: bool,
        synced: Option<graftyard_git::compose::ChainHead>,
    ) -> std::result::Result<Option<graftyard_git::compose::ChainHead>, String> {
        let site = SiteEnv::read(&self.env).map_err(|e| e.to_string())?;
        let region = site.sites.get(site.id).ok_or("this site is not in GRAFTYARD_SITES")?.region;
        let instance = instance(&self.env).map_err(|e| e.to_string())?.0;
        let host = ShardHost {
            state: &self.state,
            region,
            image: image(&self.env, &self.state, site.id),
            instance,
            signal: None,
        };
        let home = self.record.home;
        let ns = self.env.durable_object(&format!("SHARD_{}", site.id.0)).map_err(|e| e.to_string())?;
        let first = ns.id_from_name(&graftyard_git::first_shard_name(self.net, site.id)).map_err(|e| e.to_string())?;
        let builder = site.id == home && first.to_string() == self.state.id().to_string();
        let warm = graftyard_git::chain_buckets(self.net, &self.record);
        // After a catch-up the builder steps and every shard on a chain site installs; any other shard installs the
        // chain when a miss asks for it (`graftyard_git::compose::steps_after_catch_up`, `chain-install`).
        if !miss && !graftyard_git::compose::steps_after_catch_up(self.net, &self.record, site.id, builder) {
            return Ok(None);
        }
        let raw: Vec<(SiteId, R2)> = graftyard_git::catchup::own_first(site.id, buckets(&self.env, &site))
            .into_iter()
            .filter(|(s, _)| warm.contains(s))
            .collect();
        let bs: Vec<&R2> = raw.iter().map(|(_, b)| b).collect();
        // The builder builds the base at warm, on the first catch-up of a network with no chain, at nice 19 in the
        // container, so a cold first miss usually finds a chain rather than waiting out `COMPOSE_WAIT` for stock.
        // The cut the catch-up's own `ranges` read carried: once passed, the builder keeps no chain built before it.
        let now = crate::now_ms();
        let cut = FANOUT.with(|m| m.borrow().get(&self.net.0.0).and_then(|f| f.cut)).filter(|c| now >= *c);
        host.ready_chain(self.net, &bs, builder, synced.as_ref(), cut.map(Timestamp)).await.map_err(|e| e.0)
    }
}

/// One network's `FANOUT` entry in this isolate.
#[derive(Default)]
struct Fan {
    /// The committed k as last read; 0 before any read, which counts as 1.
    k: u8,
    /// When the first shard last reported `NetworkLoad`.
    reported: u64,
    /// The pool slots the site's ledger last answered the network holds.
    slots: Vec<u16>,
    /// The root chain's newest expiring `Collect`'s cut as last read (`graftyard_git::gc::GcRead::expired_cut`), which
    /// the builder keeps no chain from before (`graftyard_git::compose::builder_step`, F313).
    cut: Option<u64>,
}

/// The k `net`'s group committed, as this isolate last read it; 1 before any read.
fn fanout_k(net: NetworkId) -> u8 {
    FANOUT.with(|m| m.borrow().get(&net.0.0).map_or(1, |f| f.k.max(1)))
}

/// The pool slots `net`'s first shard here forwards to: those the site's ledger last answered, at most k - 1.
fn pool_slots(net: NetworkId) -> Vec<u16> {
    FANOUT.with(|m| {
        m.borrow()
            .get(&net.0.0)
            .map_or(Vec::new(), |f| f.slots.iter().take(usize::from(f.k.max(1)) - 1).copied().collect())
    })
}

/// Storage key of the site's `PoolLedger`, on the ledger object (`crate::fanout::ledger_name`).
const LEDGER_KEY: &str = "pool_ledger";

/// Arms the ledger object's alarm for its next heartbeat while it holds a lease. The object has one alarm, which the
/// container's renewal (`ShardHost::on_alarm`) and catch-ups also set, so an earlier one is kept: every alarm runs the
/// beat, and the beat re-arms after it.
async fn arm_beat(s: &Storage, ledger: &graftyard_git::PoolLedger, now: Timestamp) -> Result<()> {
    let Some(at) = ledger.beat_due(now) else { return Ok(()) };
    if s.get_alarm().await.ok().flatten().is_none_or(|a| a > at.0 as i64) {
        s.set_alarm(std::time::Duration::from_millis(at.0 - now.0)).await?;
    }
    Ok(())
}

/// A catch-up in the background, and the callers waiting for it to end.
#[derive(Default)]
struct Run {
    runs: graftyard_git::CatchUps,
    waiters: Vec<futures_channel::oneshot::Sender<std::result::Result<(), String>>>,
}

/// Tries of an `/entries` read that answers no entry, before the catch-up stops on it.
const EMPTY_RETRIES: u32 = 4;
/// While a catch-up runs, the shard's alarm comes this often, so one an isolate reset cut off starts again.
const WARMING_ALARM_MS: u64 = 30_000;
/// The longest an alarm waits for a catch-up it restarted, under the runtime's 15 minutes for an alarm.
const ALARM_HOLDS: std::time::Duration = std::time::Duration::from_secs(600);
/// Storage key: a catch-up is running or was cut off, with the record it reads the group through.
const WARMING_KEY: &str = "warming";
/// The error of a catch-up stopped or refused by `/teardown` (`graftyard_git::CatchUps::tear_down`).
const TORN: &str = "the shard was torn down";
/// The container's read-only routes for the web app (`containers/git/server/ui.go`), forwarded as `/ui/<route>`.
const UI_ROUTES: [&str; 10] =
    ["resolve", "tree", "blame", "diff", "compare", "readme", "commits", "blob", "raw", "object"];

/// The shard container's instance type when the site sets no `SHARD_INSTANCE`: the 50-developer tier's
/// (`design/DESIGN.md`, Shape, `HOT_POOL`). A site day sets the tier's size, `standard-4` at 2,000 developers, which
/// journey 9's test-merge budget is sized on.
const DEFAULT_INSTANCE: &str = "standard-2";

/// This site's shard instance type (`SHARD_INSTANCE`), and its vCPU, which `TEST_MERGE_BUDGET` is a share of. A name
/// that is not a Containers instance type is refused rather than budgeted at a guess.
fn instance(env: &Env) -> Result<(&'static str, f32)> {
    let name = env.var("SHARD_INSTANCE").map(|v| v.to_string()).unwrap_or_else(|_| DEFAULT_INSTANCE.to_owned());
    let name: &'static str = ["lite", "basic", "standard-1", "standard-2", "standard-3", "standard-4"]
        .into_iter()
        .find(|n| *n == name)
        .ok_or_else(|| Error::RustError(format!("SHARD_INSTANCE {name:?} is not a Containers instance type")))?;
    let vcpu = graftyard_git::prsync::instance_vcpu(name).expect("listed above");
    Ok((name, vcpu))
}

/// The image map key this shard object starts (`graftyard_git::image_for`): `git` once its site's `ContainerDay` step
/// covers it, `git_prev` before and after that day's rollback (`graftyard_release::gate::shard_day` on the `Release`
/// view, refreshed beside the request when due). A container already running another image is stopped once, at its
/// next fetch or alarm, so it restarts on this one (`restart_on_image`).
fn image(env: &Env, state: &State, site: SiteId) -> &'static str {
    if graftyard_lookup::view::due()
        && let (Some(anchor), Ok(se)) = (crate::release::anchor(env), SiteEnv::read(env))
    {
        graftyard_lookup::view::refresh_beside(env, &se.sites, &anchor, None, true);
    }
    // An install with no `Release` group (a test install's genesis shortcut) has no ContainerDay: every shard on `git`.
    // The test-faults seam's one local server (`running`) has no image map: every shard on `git`.
    if graftyard_lookup::view::with(|r| r.fold.genesis.is_none()) || graftyard_git::host::shard_url().is_some() {
        return "git";
    }
    let step = graftyard_lookup::view::with(|r| graftyard_release::gate::shard_day(&r.fold, site));
    let want = graftyard_git::image_for(site, &state.id().to_string(), step).name();
    // A version whose image map has no `git_prev` (deployed without `--image-prev`) starts `git` for it, so the key
    // compared and stored is the one that starts.
    let has = |k: &str| {
        state.container().is_some_and(|c| {
            js_sys::Reflect::get(c.as_ref(), &"images".into())
                .and_then(|m| js_sys::Reflect::get(&m, &k.into()))
                .is_ok_and(|v| !v.is_undefined())
        })
    };
    if want == "git_prev" && !has("git_prev") { "git" } else { want }
}

/// Whether this object's container runs. Under the test-faults seam (`graftyard_git::host::shard_url`, from the
/// `SHARD_URL` variable) the local `shard-server` stands in for it and always counts as running.
fn running(state: &State) -> bool {
    graftyard_git::host::shard_url().is_some() || state.container().is_some_and(|c| c.running())
}

/// The image a running container was started on, in the object's storage, and a stop when the view names another.
/// The test-faults seam's server is never stopped.
async fn restart_on_image(state: &State, image: &str) -> Result<()> {
    let s = state.storage();
    let ran: Option<String> = s.get("image").await.ok().flatten();
    let running = running(state);
    if running && graftyard_git::host::shard_url().is_none() && ran.as_deref().is_some_and(|r| r != image) {
        console_log!("shard image {} -> {image}: restarting", ran.as_deref().unwrap_or("?"));
        if let Some(c) = state.container() {
            c.destroy(Some("ContainerDay: another image")).await?;
        }
    }
    if ran.as_deref() != Some(image) {
        s.put("image", image).await?;
    }
    Ok(())
}

#[durable_object]
pub struct GitShard {
    state: std::rc::Rc<State>,
    env: Env,
    /// TEST_MERGE_BUDGET of each network whose test merges run here, in this object's memory
    /// (`graftyard_git::prsync::Budgets`).
    budgets: std::cell::RefCell<graftyard_git::prsync::Budgets>,
    /// This object instance's key in `RUNS`, `CURSORS` and `REPORTS`: the object id and a number drawn when it starts.
    run_key: String,
}

struct GroupLog<'a> {
    env: &'a Env,
    sites: &'a graftyard_types::SiteTable,
    /// This site, whose member of the group answers committed pages first.
    me: SiteId,
    chain: ChainId,
    record: PlacementRecord,
    /// The network's fork chains a catch-up also reads, each under its own owner's record (`Forks`).
    forks: Vec<(ChainId, PlacementRecord)>,
    /// Fork chains whose read answered that the chain has no group: a deleted fork, which `Jobs::run` stops reading.
    gone: std::cell::RefCell<Vec<ChainId>>,
}

/// How long a catch-up waits for one read of a fork chain before it leaves that fork out of the run [guess: a
/// lookup's own `LOOKUP_FOR` is 20 s, and a fork never holds the root's readers that long].
const FORK_READ: std::time::Duration = std::time::Duration::from_secs(5);

/// Storage key: the records of a network's chains other than the root's, which only a fork's call writes (`Forks`).
fn forks_key(net: NetworkId) -> String {
    format!("forks:{}", net.0.0)
}

/// What `forks_key` holds: the root's record and each fork chain's, by the fork's id, so the catch-up reads every
/// member chain from its own group (`graftyard_git::fork_ref`). A network that no fork's call reached has none, and
/// its catch-up reads the root chain alone, as before forks.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct Forks {
    root: Option<PlacementRecord>,
    forks: Vec<(i64, PlacementRecord)>,
}

impl GroupLog<'_> {
    /// The record that places `chain`: a fork's own, else the primary's.
    fn record_of(&self, chain: ChainId) -> &PlacementRecord {
        self.forks.iter().find(|(c, _)| *c == chain).map_or(&self.record, |(_, r)| r)
    }

    async fn call(&self, chain: ChainId, path: &str, body: &Value) -> std::result::Result<Value, StoreError> {
        let b = Bindings { env: self.env, sites: self.sites };
        let read = graftyard_lookup::call(&b, chain, self.record_of(chain), path, body);
        let r = self.bounded(chain, read).await?;
        if let Err(e) = &r
            && chain != self.chain
            && graftyard_lookup::is_no_group(e)
        {
            self.gone.borrow_mut().push(chain);
        }
        let (v, _) = r.map_err(StoreError)?;
        Ok(v)
    }

    /// A fork chain's read within `FORK_READ`: a fork's group is another owner's placement, and one that stalls must
    /// not hold the root's catch-up, which leaves the fork out of the run on the error (`catchup::catch_up`).
    async fn bounded<T>(
        &self,
        chain: ChainId,
        f: impl std::future::Future<Output = T>,
    ) -> std::result::Result<T, StoreError> {
        if chain == self.chain {
            return Ok(f.await);
        }
        crate::host::within(FORK_READ, f).await.ok_or_else(|| StoreError(format!("{chain}: no answer in FORK_READ")))
    }

    /// This site's member of the group, by the committed config this isolate holds, else the record's bootstrap name.
    async fn local(&self, chain: ChainId) -> Option<graftyard_lookup::Target> {
        let b = Bindings { env: self.env, sites: self.sites };
        let record = self.record_of(chain);
        graftyard_lookup::learn_voters(&b, chain, record).await;
        graftyard_lookup::known_voters(chain)
            .into_iter()
            .chain(
                record
                    .bootstrap_members(chain)
                    .into_iter()
                    .map(|m| graftyard_lookup::Target { site: m.site, do_name: m.do_name.to_string() }),
            )
            .find(|t| t.site == self.me)
    }

    /// `local_path` on this site's member first, taken when `usable`; else, and when that read misses `deadline`,
    /// `path` and `leader_body` on the leader (`graftyard_lookup::local_first`, `decisions/DECISIONS.md`,
    /// `catchup-local`).
    async fn local_first(
        &self,
        chain: ChainId,
        (path, local_path): (&str, &str),
        body: &[u8],
        deadline: std::time::Duration,
        usable: impl Fn(&Value) -> bool,
        leader_body: &Value,
    ) -> std::result::Result<Value, StoreError> {
        let b = Bindings { env: self.env, sites: self.sites };
        let local = self.local(chain).await;
        let read = graftyard_lookup::local_first(
            chain,
            now_ms,
            local,
            local_path,
            usable,
            |t| async move { graftyard_lookup::post_within(&b, t.site, &t.do_name, local_path, body, deadline).await },
            || async { self.call(chain, path, leader_body).await.map_err(|e| e.0) },
        );
        self.bounded(chain, read).await?.map_err(StoreError)
    }

    /// One `/entries` page: from this site's member of the group when it has committed `from` (committed entries are
    /// the same on every member, and the local one is a call inside the site rather than across regions to the
    /// leader), as a page of up to `ENTRIES_LOCAL_PAGE_BYTES_MAX`; else, or when that read misses the lookup's CALL,
    /// a standard page from the leader.
    async fn page(&self, chain: ChainId, from: Index, to: Index) -> std::result::Result<Value, StoreError> {
        let path = format!("/entries?from={}&to={}", from.0, to.0);
        let local_path = format!("{path}&local=1&bytes={}", crate::host::ENTRIES_LOCAL_PAGE_BYTES_MAX);
        let usable = |v: &Value| graftyard_lookup::local_page_usable(v, from.0);
        self.local_first(chain, (&path, &local_path), b"{}", graftyard_lookup::CALL, usable, &json!({})).await
    }

    /// The fold's last `Promoted` and `Archived` and its first log index, with the read's index: by read-index on this
    /// site's member, which answers at or above the commit index the leader confirmed, within `FOLLOWER_CALL`; else
    /// through `fresh` on the leader.
    async fn ranges(&self, chain: ChainId) -> std::result::Result<Value, StoreError> {
        let body = graftyard_lookup::LOCAL_RANGES.as_bytes();
        let leader = json!({ "q": { "ranges": true } });
        let usable = graftyard_lookup::local_ranges_usable;
        let paths = ("/read", "/read");
        let v = self.local_first(chain, paths, body, graftyard_lookup::FOLLOWER_CALL, usable, &leader).await?;
        let mut r = v["value"].clone();
        if !r.is_object() {
            return Err(StoreError(format!("{chain}: ranges read answered {v}")));
        }
        r["index"] = v["index"].clone();
        Ok(r)
    }
}

impl ChainLog for GroupLog<'_> {
    /// The fold's last `Archived` raises `first` (`RepoFold::first_index`); `applied` is the read's index; and the
    /// `settings` row's default branch, which the shard points HEAD at (G26).
    async fn head(&self, chain: ChainId) -> std::result::Result<Head, StoreError> {
        let v = self.ranges(chain).await?;
        // The network's k is its root chain's (`crate::fanout`); a fork chain's fold steps none.
        if let (ChainId::Repo(r), Some(k), true) = (chain, v["fanout"].as_u64(), chain == self.chain) {
            FANOUT.with(|m| m.borrow_mut().entry(r.0.0).or_default().k = k as u8);
        }
        // An older member's answer has none, read as no GC.
        let gc: Option<graftyard_git::gc::GcRead> = serde_json::from_value(v["gc"].clone()).ok().flatten();
        if let (ChainId::Repo(r), true) = (chain, chain == self.chain) {
            let cut = gc.as_ref().and_then(|g| g.expired_cut()).map(|t| t.0);
            FANOUT.with(|m| m.borrow_mut().entry(r.0.0).or_default().cut = cut);
        }
        Ok(Head {
            first: Index(v["first"].as_u64().unwrap_or(1)),
            applied: Index(v["index"].as_u64().unwrap_or(0)),
            default_branch: v["default_branch"].as_str().map(str::to_owned),
            gc,
        })
    }
    async fn refs_page(
        &self,
        chain: ChainId,
        after: Option<String>,
    ) -> std::result::Result<(RefsPage, Index), StoreError> {
        let q = graftyard_git::group::refs_query(b"", after.as_deref(), graftyard_git::repo::REFS_PAGE_MAX);
        let v = self.call(chain, "/read", &q).await?;
        let page: RefsPage = serde_json::from_value(v["value"].clone()).map_err(|e| {
            StoreError(format!("{}: refs page: {e}: {}", chain, v.to_string().chars().take(200).collect::<String>()))
        })?;
        Ok((page, Index(v["index"].as_u64().unwrap_or(0))))
    }
    /// One page of `from..=to`: what one `/entries` call answers, which a member cuts at `ENTRIES_PAGE_BYTES`. A newly
    /// elected leader whose commit index lags answers short or empty; `graftyard_git::catchup` applies only what came
    /// and asks again from there. An empty page is retried here a few times first, 250 ms apart, so a leader change
    /// costs a moment rather than the call.
    async fn entries(&self, chain: ChainId, from: Index, to: Index) -> std::result::Result<Vec<LogPacks>, StoreError> {
        let mut out: Vec<LogPacks> = Vec::new();
        for attempt in 0..EMPTY_RETRIES {
            if attempt > 0 {
                worker::Delay::from(std::time::Duration::from_millis(250)).await;
            }
            let v = self.page(chain, from, to).await?;
            let page: Vec<Value> =
                serde_json::from_value(v["entries"].clone()).map_err(|e| StoreError(e.to_string()))?;
            for e in page {
                let promoted = e.get("promoted").cloned().unwrap_or(Value::Null);
                // `LogPacks.compacted`: the produced pack loads in the marked phase from its own marker, never by the
                // tail, and no member's `entry_json` names it today.
                let compacted = e.get("compacted").cloned().unwrap_or(Value::Null);
                out.push(LogPacks {
                    index: Index(e["index"].as_u64().unwrap_or(0)),
                    packs: serde_json::from_value(e["packs"].clone()).map_err(|e| StoreError(e.to_string()))?,
                    promoted: serde_json::from_value(promoted).map_err(|e| StoreError(e.to_string()))?,
                    compacted: serde_json::from_value(compacted).map_err(|e| StoreError(e.to_string()))?,
                    consumed: Vec::new(),
                    refs: serde_json::from_value(e.get("refs").cloned().unwrap_or(Value::Null))
                        .map_err(|e| StoreError(e.to_string()))?,
                });
            }
            if !out.is_empty() {
                break;
            }
        }
        Ok(out)
    }
    /// The fold's last `Promoted`. The fold does not keep the index of the entry that carried it, and no caller reads
    /// it (`ShardHost::rehydrate` reads the range), so the index is the read's applied index, an upper bound.
    async fn last_promoted(&self, chain: ChainId) -> std::result::Result<Option<(Index, Promoted)>, StoreError> {
        let v = self.ranges(chain).await?;
        let p: Option<Promoted> =
            serde_json::from_value(v["promoted"].clone()).map_err(|e| StoreError(e.to_string()))?;
        Ok(p.map(|p| (Index(v["index"].as_u64().unwrap_or(0)), p)))
    }
    /// The chain's rolls, oldest first, from the `ranges` read (`repo_read`). An older member's answer has no
    /// `compactions`, read as none, so its consumed packs load as before (`crate::host` catch-up list).
    async fn compactions(&self, chain: ChainId) -> std::result::Result<Vec<Compacted>, StoreError> {
        let v = self.ranges(chain).await?;
        let cs: Vec<Compacted> =
            serde_json::from_value(v.get("compactions").cloned().unwrap_or_else(|| Value::Array(Vec::new())))
                .map_err(|e| StoreError(e.to_string()))?;
        Ok(cs)
    }
}

/// 503 `{"warming": true}`: the shard's catch-up goes on in the background; ask again.
fn warming() -> Result<Response> {
    Ok(Response::from_json(&json!({ "warming": true }))?.with_status(503))
}

/// One network's catch-ups on one shard object, run in the background (`Run`).
#[derive(Clone)]
struct Jobs {
    state: std::rc::Rc<State>,
    env: Env,
    obj: String,
    net: NetworkId,
    record: PlacementRecord,
}

impl Jobs {
    fn key(&self) -> (String, i64) {
        (self.obj.clone(), self.net.0.0)
    }

    /// Starts a catch-up unless one runs. It runs to its end whoever waits, under `wait_until`, and keeps the
    /// `warming` key while it runs so the shard's alarm can restart it after a reset. It runs in pieces of at most
    /// `graftyard_git::catchup::PIECE`, each toward the head the first read, and wakes every waiter after each piece,
    /// so a held validate or a merge that misses a commit tries again on the disk between pieces (`catchup-pieces`).
    /// The pieces share one `Run`, which carries the room budget and the entries read and not yet applied
    /// (`catchup-lag`).
    fn start(&self) {
        let started = RUNS.with(|r| {
            let mut r = r.borrow_mut();
            r.entry(self.key()).or_default().runs.start()
        });
        if !started {
            return;
        }
        let me = self.clone();
        self.state.wait_until(async move {
            let mut run = graftyard_git::catchup::Run::default();
            let r = loop {
                // A teardown stops the run between pieces: its next piece would start the container again.
                if RUNS.with(|m| m.borrow().get(&me.key()).is_some_and(|run| run.runs.torn)) {
                    break Err(TORN.to_string());
                }
                match me.run(&mut run).await {
                    Ok(true) => me.wake(&Ok(())),
                    Ok(false) => break Ok(()),
                    Err(e) => break Err(e),
                }
            };
            if let Err(e) = &r {
                console_error!("shard catch-up {}: {e}", me.net.0.0);
                // F229: a committed entry's base in neither the disk nor the root's network GC packs is a defect in
                // GC's guards, never a lag (`decisions/DECISIONS.md`, "`network-gc`"): it pages once per isolate.
                if graftyard_git::catchup::rescue_missed(e) {
                    let line = format!("PAGE shard network {}: {e}", me.net.0.0);
                    graftyard_lookup::page_once(&me.env, "site", [(format!("rescue {}", me.net.0.0), line)]);
                }
            }
            RUNS.with(|m| m.borrow_mut().entry(me.key()).or_default().runs.end(r.is_ok()));
            me.wake(&r);
        });
    }

    /// Answers every caller waiting on this network's catch-ups, which each check again what they wait for.
    fn wake(&self, r: &std::result::Result<(), String>) {
        let waiters = RUNS.with(|m| std::mem::take(&mut m.borrow_mut().entry(self.key()).or_default().waiters));
        for w in waiters {
            let _ = w.send(r.clone());
        }
    }

    /// One piece of a run: `run` is what the run's pieces carry, `Run::default()` for the first. `true` when the piece
    /// stopped before the head the first read, so another follows.
    async fn run(&self, run: &mut graftyard_git::catchup::Run) -> std::result::Result<bool, String> {
        let site = SiteEnv::read(&self.env).map_err(|e| e.to_string())?;
        let region = site.sites.get(site.id).ok_or("this site is not in GRAFTYARD_SITES")?.region;
        let instance = instance(&self.env).map_err(|e| e.to_string())?.0;
        let host = ShardHost {
            state: &self.state,
            region,
            image: image(&self.env, &self.state, site.id),
            instance,
            signal: None,
        };
        let chain = ChainId::Repo(self.net.root());
        // Logs this chain's lookup-mark holders in this isolate: B0-35 m57's catch-ups failed "no member answered" for
        // about 2 min after a term change while the group committed (`decisions/OPEN-QUESTIONS.md`, F101).
        graftyard_lookup::trace_marks(chain);
        // Every member chain a fork's call named, root first (`Forks`): one storage read, none for a root-only network.
        let s = self.state.storage();
        let known: Forks = s.get(&forks_key(self.net)).await.ok().flatten().unwrap_or_default();
        let forks: Vec<(ChainId, PlacementRecord)> =
            known.forks.into_iter().map(|(r, rec)| (ChainId::Repo(RepoId(DbId(r))), rec)).collect();
        let chains: Vec<ChainId> = std::iter::once(chain).chain(forks.iter().map(|(c, _)| *c)).collect();
        let log = GroupLog {
            env: &self.env,
            sites: &site.sites,
            me: site.id,
            chain,
            record: self.record.clone(),
            forks,
            gone: Default::default(),
        };
        // This site's bucket first for each stored pack (`graftyard_git::catchup::own_first`).
        let raw = graftyard_git::catchup::own_first(site.id, buckets(&self.env, &site));
        let bs: Vec<(SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
        if run.until.is_none() {
            // Checked again here, after the awaits above: a teardown in between deleted `warming` and the alarm, and
            // putting them back would let the alarm restart the container.
            if RUNS.with(|m| m.borrow().get(&self.key()).is_some_and(|run| run.runs.torn)) {
                return Err(TORN.to_string());
            }
            s.put(WARMING_KEY, (self.net.0.0, &self.record)).await.map_err(|e| e.to_string())?;
            if s.get_alarm().await.ok().flatten().is_none_or(|at| at > (now_ms() + WARMING_ALARM_MS) as i64) {
                let _ = s.set_alarm(std::time::Duration::from_millis(WARMING_ALARM_MS)).await;
            }
        }
        // The page-overlap trace: this object's cursor before the run, as its last run in this isolate left it.
        let before = cursor_at(&self.key(), chain);
        let r = host.catch_up(self.net, &chains, &bs, &log, graftyard_git::catchup::PIECE, run).await;
        // A fork whose chain has no group is gone: this object stops reading it. Its refs stay on the disk, in its
        // namespace, which no other repository's view lists, until the next rehydrate.
        let gone = log.gone.take();
        if !gone.is_empty() {
            let mut known: Forks = s.get(&forks_key(self.net)).await.ok().flatten().unwrap_or_default();
            known.forks.retain(|(r, _)| !gone.contains(&ChainId::Repo(RepoId(DbId(*r)))));
            let _ = s.put(&forks_key(self.net), &known).await;
        }
        // The key stays between a run's pieces: a reset there leaves the alarm to start the run again.
        if !r.as_ref().is_ok_and(|c| c.behind) {
            let _ = s.delete(WARMING_KEY).await;
        }
        let c = r.map_err(|e| e.0)?;
        CURSORS.with(|m| m.borrow_mut().insert(self.key(), c.cursor.chains.iter().map(|(c, i)| (*c, i.0)).collect()));
        let v = serde_json::to_value(&c).unwrap_or(Value::Null);
        if c.rehydrated.is_some() {
            console_log!("shard rehydrate {}: {v}", self.net.0.0);
        } else if c.stored.packs > 0 || c.entries > 0 || c.backstop > 0 {
            // Where a catch-up's stored packs came from, how its time split between their fetch and `index-pack`, and
            // how long its ingests and ref writes waited for the network lock, inline-only catch-ups too. `backstop`: F282's
            // retries after `Unresolved` (`graftyard_git::catchup::Report::backstop`), which a hosted row counts.
            // `obj`, `from`, `to` and `refetched`: which shard object ran it, its cursor before (this isolate's last
            // run, `null` after a reset) and after, and the entries it read that the cursor before already held, so a
            // row splits a site's catch-ups by shard and sees any page read twice (B0-33 m61's 2,348 entries on site a
            // were four shard objects', three pool shards at 740 each, `tests/am1/results/lm1-floor-dump.md`).
            // Logging only.
            let to = c.cursor.at(chain).0;
            let refetched = before.map(|b| (c.entries as u64).saturating_sub(to.saturating_sub(b)));
            console_log!(
                "shard catch-up stored {}: {}",
                self.net.0.0,
                serde_json::json!({ "ms": c.ms, "pages_ms": c.pages_ms, "stored": c.stored, "entries": c.entries, "obj": self.obj,
                    "from": before, "to": to, "refetched": refetched, "behind": c.behind, "room_calls": c.room_calls,
                    "backstop": c.backstop })
            );
        }
        REPORTS.with(|m| m.borrow_mut().insert(self.key(), v));
        if c.behind {
            return Ok(true);
        }
        // The builder takes the composed-miss chain's next step in the background, its base on a network with none,
        // and a shard on the other chain site installs it; the catch-up does not wait for either.
        Compose {
            state: self.state.clone(),
            env: self.env.clone(),
            obj: self.obj.clone(),
            net: self.net,
            record: self.record.clone(),
        }
        .start(false);
        Ok(false)
    }

    /// Waits for a catch-up that started after this call arrived, at most `wait` when given: `Err` with the reply to
    /// send, 503 `warming` past the wait, and 503 when the catch-up failed too: a failed catch-up is this shard's, not
    /// the pack's, so the caller tries another site's shard (`graftyard_git::validate_status`). A catch-up that is
    /// running started before this call: this waits for it, then for the next one.
    async fn wait(&self, wait: Option<std::time::Duration>) -> std::result::Result<(), Result<Response>> {
        let from = self.start_from();
        self.wait_from(from, wait).await
    }

    /// Starts a catch-up unless one runs, and answers the number of the first run to start after this call, which
    /// reads the group's head after anything committed before it (`wait_from`).
    fn start_from(&self) -> u64 {
        let from = RUNS.with(|r| r.borrow().get(&self.key()).map_or(1, |run| run.runs.next()));
        self.start();
        from
    }

    /// Waits until a catch-up numbered `from` or later (`start_from`) has ended without an error, at most `wait`, with
    /// `wait`'s answers past it or on a failed run (`graftyard_git::CatchUps::step`).
    async fn wait_from(
        &self,
        from: u64,
        wait: Option<std::time::Duration>,
    ) -> std::result::Result<(), Result<Response>> {
        use graftyard_git::CatchUpStep;
        let next = async {
            loop {
                let runs = RUNS.with(|r| r.borrow().get(&self.key()).map(|run| run.runs).unwrap_or_default());
                match runs.step(from) {
                    CatchUpStep::Done => return Ok::<(), String>(()),
                    CatchUpStep::Start => self.start(),
                    CatchUpStep::Await => {}
                    CatchUpStep::Stopped => return Err(TORN.to_string()),
                }
                self.woken(from).await?;
            }
        };
        let r = match wait {
            Some(d) => match crate::host::within(d, next).await {
                Some(r) => r,
                None => return Err(warming()),
            },
            None => next.await,
        };
        // A torn-down shard answers as a stopped one, so the caller tries the next site's.
        if matches!(&r, Err(e) if e == TORN) {
            return Err(warming());
        }
        r.map_err(|e| Response::error(e, graftyard_git::validate_status(None)))
    }

    /// Ends once no catch-up of the network runs here, whole runs, not pieces.
    async fn idle(&self) {
        while RUNS.with(|r| r.borrow().get(&self.key()).is_some_and(|run| run.runs.running)) {
            let (tx, rx) = futures_channel::oneshot::channel();
            RUNS.with(|r| r.borrow_mut().entry(self.key()).or_default().waiters.push(tx));
            let _ = rx.await;
        }
    }

    /// The next turn of a caller that needs a catch-up numbered `from` or later (`start_from`): `Ok(true)` once one has
    /// ended without an error, else `Ok(false)` when the running run's next piece ends, so the caller tries again on
    /// the disk between pieces; a failed run's error (`graftyard_git::CatchUps::step`).
    async fn turn(&self, from: u64) -> std::result::Result<bool, String> {
        use graftyard_git::CatchUpStep;
        let runs = RUNS.with(|r| r.borrow().get(&self.key()).map(|run| run.runs).unwrap_or_default());
        match runs.step(from) {
            CatchUpStep::Done => return Ok(true),
            CatchUpStep::Start => self.start(),
            CatchUpStep::Await => {}
            CatchUpStep::Stopped => return Err(TORN.into()),
        }
        self.woken(from).await?;
        let runs = RUNS.with(|r| r.borrow().get(&self.key()).map(|run| run.runs).unwrap_or_default());
        Ok(runs.step(from) == CatchUpStep::Done)
    }

    /// Waits for the next piece or run of this network's catch-ups to end. A failed run is an error only to a caller
    /// it was for, one numbered `from` or later; a caller that arrived while it ran goes on to the next run, as `wait`
    /// did.
    async fn woken(&self, from: u64) -> std::result::Result<(), String> {
        let (tx, rx) = futures_channel::oneshot::channel();
        RUNS.with(|r| r.borrow_mut().entry(self.key()).or_default().waiters.push(tx));
        match rx.await.unwrap_or_else(|_| Err("the catch-up ended".into())) {
            Err(e) if RUNS.with(|r| r.borrow().get(&self.key()).is_some_and(|run| run.runs.started >= from)) => Err(e),
            _ => Ok(()),
        }
    }

    /// The latest catch-up's report here: what it read, ingested, and applied, and how much it held at once.
    fn report(&self) -> Value {
        REPORTS.with(|m| m.borrow().get(&self.key()).cloned().unwrap_or(Value::Null))
    }
}

/// Storage key of a network's test-merge counts on this shard object (`graftyard_git::prsync::BudgetStats`).
fn budget_key(net: NetworkId) -> String {
    format!("budget:{}", net.0.0)
}

impl GitShard {
    /// Re-arms the pool ledger's heartbeat after another writer replaced the object's one alarm. Only the object
    /// that holds a ledger has `LEDGER_KEY`.
    async fn rearm_beat(&self) -> Result<()> {
        let s = self.state.storage();
        match s.get::<graftyard_git::PoolLedger>(LEDGER_KEY).await.ok().flatten() {
            Some(l) => arm_beat(&s, &l, Timestamp(now_ms())).await,
            None => Ok(()),
        }
    }

    /// The pool ledger's routes. Each reads the ledger, applies one call at the object's clock, and stores it before
    /// answering, so the object's input gate keeps two calls from interleaving.
    async fn pool(&self, req: &mut Request, path: &str, site: &SiteEnv) -> Result<Response> {
        let ns = self.env.durable_object(&format!("SHARD_{}", site.id.0))?;
        let ledger = ns.id_from_name(&crate::fanout::ledger_name(site.id))?;
        if ledger.to_string() != self.state.id().to_string() {
            return Response::error("not this site's pool ledger", 404);
        }
        let s = self.state.storage();
        let now = Timestamp(now_ms());
        #[cfg(feature = "test-faults")]
        if path == "/pool/down" {
            let b: Value = req.json().await?;
            s.put("pool_down_until", now.0 + b["ms"].as_u64().unwrap_or(0)).await?;
            return Response::from_json(&json!({ "down_ms": b["ms"] }));
        }
        #[cfg(feature = "test-faults")]
        if s.get::<u64>("pool_down_until").await.ok().flatten().is_some_and(|t| now.0 < t) {
            return Response::error("pool ledger down (test fault)", 503);
        }
        let mut ledger: graftyard_git::PoolLedger = s.get(LEDGER_KEY).await.ok().flatten().unwrap_or_default();
        if path == "/pool" {
            return Response::from_json(&ledger);
        }
        let b: Value = req.json().await?;
        let net = NetworkId(DbId(b["network"].as_i64().ok_or("network")?));
        let slots = match path {
            "/pool/grant" => {
                let owner = b["owner"].as_u64().ok_or("owner")?;
                let want = b["want"].as_u64().ok_or("want")?.min(u64::from(graftyard_git::FANOUT_MAX)) as u8;
                ledger.ask(net, owner, want, now, graftyard_git::owner_share)
            }
            "/pool/renew" => ledger.renew(net, now),
            _ => return Response::error("no such pool route", 404),
        };
        s.put(LEDGER_KEY, &ledger).await?;
        arm_beat(&s, &ledger, now).await?;
        Response::from_json(&json!({ "slots": slots }))
    }

    /// Notes that `fork` is a member chain of `net`, under its own `record`, so this object's catch-ups read it
    /// (`Forks`), and answers the record that places the network's root chain. The first call for a network reads the
    /// root's owner and record; later ones read only this object's storage.
    async fn fork_seen(&self, net: NetworkId, fork: RepoId, record: &PlacementRecord) -> Result<PlacementRecord> {
        let s = self.state.storage();
        let mut known: Forks = s.get(&forks_key(net)).await.ok().flatten().unwrap_or_default();
        let root = match known.root.clone() {
            Some(r) => r,
            None => {
                let owner = crate::member::repo_owner(&self.env, net.root()).await.map_err(Error::RustError)?;
                crate::member::owner_record(&self.env, owner).await.map_err(Error::RustError)?
            }
        };
        // Only a fork new to this object, or a newer record of it (a move), writes: callers holding older copies of
        // the record during a move would otherwise rewrite the row in turn.
        let old = known.forks.iter().find(|(r, _)| *r == fork.0.0).map(|(_, r)| r.generation);
        if known.root.is_none() || old.is_none_or(|g| g < record.generation) {
            known.root = Some(root.clone());
            known.forks.retain(|(r, _)| *r != fork.0.0);
            known.forks.push((fork.0.0, record.clone()));
            s.put(&forks_key(net), &known).await?;
        }
        Ok(root)
    }

    /// Puts back `net`'s counts this object stored before it last reset, the first time the object sees `net`
    /// (`Budgets::restore`). The object resets about 90 s after its last request, and B0-35's gate reads the counts
    /// after the load (`tests/am1/results/merge-budget-2.md`, design change 5).
    async fn restore_budget(&self, net: NetworkId) {
        if self.budgets.borrow().stats(net).is_some() {
            return;
        }
        if let Ok(Some(stats)) = self.state.storage().get::<graftyard_git::prsync::BudgetStats>(&budget_key(net)).await
        {
            self.budgets.borrow_mut().restore(net, stats, now_ms());
        }
    }

    /// Stores `net`'s counts as they are now, one row per network, before the reply that carries them leaves.
    async fn save_budget(&self, net: NetworkId) {
        let Some(stats) = self.budgets.borrow().stats(net) else { return };
        if let Err(e) = self.state.storage().put(&budget_key(net), stats).await {
            console_error!("shard budget {}: {e}", net.0.0);
        }
    }
}

fn se(e: StoreError) -> Error {
    Error::RustError(e.0)
}

/// A clone-cache miss's log line, `shard miss <net> <CloneKey digest>: <graftyard_git::compose::MissLog::line>`, which
/// the probe that sent it can find by its key. Written once: when its first chunk goes on to the edge, or when the miss
/// ends without one. `None` for any other request.
struct MissLine(String, Option<graftyard_git::compose::MissLog>);

impl MissLine {
    fn note(&mut self, f: impl FnOnce(&mut graftyard_git::compose::MissLog)) {
        if let Some(m) = self.1.as_mut() {
            f(m);
        }
    }

    /// `r`, the miss's answer, noting when its headers came and, through `host::on_first_chunk`, when its first chunk
    /// went on to the edge; the line is written then, or when the body ends without one.
    fn forward(mut self, r: Response) -> Response {
        self.note(|m| m.served = Some((now_ms(), r.status_code(), r.headers().get("x-graft-compose").ok().flatten())));
        if self.1.is_none() {
            return r;
        }
        graftyard_git::host::on_first_chunk(r, move || {
            self.note(|m| m.first = Some(now_ms()));
            self.write();
        })
    }

    fn write(&mut self) {
        if let Some(m) = self.1.take() {
            console_log!("shard miss {}: {}", self.0, m.line());
        }
    }
}

impl Drop for MissLine {
    fn drop(&mut self) {
        self.write();
    }
}

/// The index the latest catch-up of `key`'s (shard object, network) reached on `chain`: `None` before any catch-up,
/// 0 for a chain it did not read.
fn cursor_at(key: &(String, i64), chain: ChainId) -> Option<u64> {
    CURSORS.with(|m| m.borrow().get(key).map(|cs| cs.iter().find(|(c, _)| *c == chain).map_or(0, |(_, i)| *i)))
}

fn q(url: &Url, k: &str) -> Option<String> {
    url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned())
}

/// Every site's bucket, by its `BUCKET_<n>` binding, in site order. The catch-up reorders it own-first for its stored
/// pack reads (`Jobs::run`); its marker listing reads every bucket, so order does not matter there.
fn buckets(env: &Env, site: &SiteEnv) -> Vec<(SiteId, R2)> {
    site.sites.0.iter().filter_map(|s| env.bucket(&format!("BUCKET_{}", s.id.0)).ok().map(|b| (s.id, R2(b)))).collect()
}

impl DurableObject for GitShard {
    fn new(state: State, env: Env) -> Self {
        graftyard_lookup::abort::install();
        // An evaluation install on workerd serves this script's shard objects from the `shard-server` its bundle runs
        // beside workerd at `SHARD_URL` (empty is unset), only under `local_shard_url`'s three conditions: the signed
        // evaluation flag, no container on this object, and a loopback address. A test-faults build waives the flag
        // for a local bed (`tests/capbed`, wrangler dev), because Cloudflare Containers do not run in this orb's local
        // workerd: the egress sidecar needs iptables NAT (`tests/capbed/README.md`).
        let evaluation = cfg!(feature = "test-faults") || crate::release::evaluation(&env);
        let url = env.var("SHARD_URL").map(|v| v.to_string()).ok();
        graftyard_git::host::set_shard_url(
            url.as_deref()
                .and_then(|u| graftyard_git::local_shard_url(u, evaluation, state.container().is_some()))
                .map(str::to_owned),
        );
        // An unknown `SHARD_INSTANCE` budgets nothing here; every route refuses it below.
        let vcpu = instance(&env).map_or(0.0, |(_, v)| v);
        // The inactivity timeout belongs to the object instance that set it, so one that restarts while its
        // container runs sets it again before any event; without it the runtime stopped hot-a's shards about a
        // minute after their last request, each time on a new disk (`tests/am1/results/hot-shards.md`). It sets the
        // value storage names, `PROMOTE_LAPSE` on a shard whose lapse mark no client request followed: 6 h here held
        // a move's warmed shards past their 10 minutes (F168).
        if let Some(c) = state.container().filter(|c| c.running()) {
            let s = state.storage();
            let held = state.block_concurrency_while(async move {
                let d = graftyard_git::host::inactivity_of(&s).await.map_err(|e| Error::RustError(e.0))?;
                graftyard_git::host::set_inactivity(&c, d.as_millis() as u64).await.map_err(|e| Error::RustError(e.0))
            });
            wasm_bindgen_futures::spawn_local(async move {
                if let Err(e) = held.await {
                    console_error!("shard inactivity timeout: {e}");
                }
            });
        }
        let run_key = format!("{}:{}", state.id(), (worker::js_sys::Math::random() * 1e15) as u64);
        GitShard {
            run_key,
            state: std::rc::Rc::new(state),
            env,
            budgets: std::cell::RefCell::new(graftyard_git::prsync::Budgets::new(vcpu)),
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let arrived = now_ms();
        if crate::site_down(&self.env) {
            return Response::error("site down", 503);
        }
        // BM-1's site fault fails this site's container class too, as a region loss would (BM-6: "one site's member and
        // container classes fail for a day"), so the edge's shard reads go on to the other sites. A plan scoped to
        // chains or to Raft calls leaves shards alone. Only requests fail: the alarm keeps its own schedule.
        #[cfg(feature = "test-faults")]
        if crate::faults::site_fault(&self.env, None, false).await.is_some() {
            crate::faults::count("site_fault:shard");
            return Response::error("git shard failing (injected site fault)", 503);
        }
        let url = req.url()?;
        let site = SiteEnv::read(&self.env)?;
        let region = site.sites.get(site.id).ok_or("this site is not in GRAFTYARD_SITES")?.region;
        let img = image(&self.env, &self.state, site.id);
        restart_on_image(&self.state, img).await?;
        // The caller's signal: a container call this request makes ends when its caller goes away (F315).
        let signal = worker::AbortSignal::from(req.inner().signal());
        let host = ShardHost {
            state: &self.state,
            region,
            image: img,
            instance: instance(&self.env)?.0,
            signal: Some(&signal),
        };
        let path = url.path().to_owned();
        // With `?repo=`, also the network's test-merge budget here (`testMerges`, B0-35's instruments) and the
        // container's running git processes and the network's pack counts, all and kept (`procs`).
        if path == "/status" {
            let running = running(&self.state);
            let net =
                q(&url, "net").or_else(|| q(&url, "repo")).and_then(|v| v.parse().ok()).map(|r| NetworkId(DbId(r)));
            if let Some(net) = net {
                self.restore_budget(net).await;
            }
            let budget = net.and_then(|net| self.budgets.borrow().stats(net));
            // A31's instruments: the container's `NetworkLoad` as `fanout` reads it (derived work left out) and the k
            // this isolate last read from the group, so a run shows what each minute's report was and whether k moved.
            let load = match net {
                Some(_) => host.load().await.ok(),
                None => None,
            };
            // Whether a rehydrate's place is kept (`ShardHost::rehydrating`), and the cursor this isolate's latest
            // catch-up reached, so a kill run can show the mark holds until the shard reaches the head.
            let rehydrating = match net {
                Some(n) => Some(host.rehydrating(n).await),
                None => None,
            };
            let cursor = net.and_then(|n| cursor_at(&(self.run_key.clone(), n.0.0), ChainId::Repo(n.root())));
            // The git processes running on the container, so a saturated shard says which one holds its CPU and
            // memory (LM-1 round 24c, where only its signature named the repack).
            let procs = match net {
                Some(n) => host.procs(n).await.ok(),
                None => None,
            };
            return Response::from_json(&json!({
                "running": running,
                "alarm": self.state.storage().get_alarm().await?,
                "testMerges": budget,
                "load": load,
                "k": net.map(fanout_k),
                "pool": net.map(pool_slots),
                "rehydrating": rehydrating,
                "cursor": cursor,
                "procs": procs,
            }));
        }
        // `fanout`: this container's `NetworkLoad`, which the network's first shard reads from each pool shard.
        if path == "/load" {
            return Response::from_json(&host.load().await.map_err(se)?);
        }
        // Test installs: resets this object (`ctx.abort()`) as an isolate reset does, while its container keeps running
        // on the same disk, so a catch-up it cuts off resumes from its saved place when the alarm restarts it. A site
        // redeploy did not cut one: the busy object stayed on its version until its run ended
        // (`tests/am1/results/rehydrate-batch.md`).
        #[cfg(feature = "test-faults")]
        if path == "/abort" {
            crate::host::abort(&self.state, "graftyard shard abort");
            return Response::from_json(&json!({ "aborted": true }));
        }
        // The site's pool ledger (`graftyard_git::PoolLedger`), on its first pool shard only: a network leader's ask
        // (`/pool/grant {network, owner, want}`), a first shard's renewal (`/pool/renew {network}`), and the whole
        // ledger (`/pool`). Storage only: no container starts for these.
        if path.starts_with("/pool") {
            return self.pool(&mut req, &path, &site).await;
        }
        if path == "/teardown" {
            // First, so no catch-up of this object starts or takes another piece while the container stops: on B0-33
            // sab a keep-warm caller still waiting when the kill failed the running run started the next, which put
            // `warming` and armed the alarm again, and the alarm restarted site c's container 3 minutes after the
            // sweep found none running (`tests/am1/results/sync-ab.md`, "Close-out").
            let me = self.run_key.clone();
            RUNS.with(|m| m.borrow_mut().iter_mut().filter(|(k, _)| k.0 == me).for_each(|(_, r)| r.runs.tear_down()));
            host.destroy().await.map_err(se)?;
            // `warming` goes with the alarm: left, the next alarm (a pool ledger's beat) would restart the catch-up.
            self.state.storage().delete(WARMING_KEY).await?;
            self.state.storage().delete_alarm().await?;
            // A pool ledger outlives its shard's container: its heartbeat goes on while it holds a lease.
            self.rearm_beat().await?;
            return Response::from_json(&json!({ "torn_down": true }));
        }
        let repo: i64 = q(&url, "repo").and_then(|v| v.parse().ok()).ok_or("repo")?;
        let repo = RepoId(DbId(repo));
        let net =
            graftyard_git::shard_network(repo, q(&url, "net").and_then(|v| v.parse().ok()).map(|n| NetworkId(DbId(n))));
        // A fork's call names its network (`net`), while its own chain is the group the shard commits to. Catch-up
        // (`Jobs::run`) still reads the network's root chain until multi-chain catch-up (AM3-WP2a head 4).
        let chain = ChainId::Repo(repo);
        let cause = q(&url, "cause")
            .as_deref()
            .and_then(graftyard_git::prsync::MergeCause::parse)
            .unwrap_or(graftyard_git::prsync::MergeCause::HeadPush);
        let n = graftyard_git::issues::IssueNumber(q(&url, "n").and_then(|v| v.parse().ok()).unwrap_or(0));
        let stats = |b: &graftyard_git::prsync::Budgets| -> Result<Headers> {
            let h = Headers::new();
            h.set("x-graft-budget", &serde_json::to_string(&b.stats(net).unwrap_or_default())?)?;
            Ok(h)
        };
        // The counts this object stored before its last reset, before any route below counts or charges.
        if matches!(path.as_str(), "/ask" | "/demand" | "/merge") && q(&url, "method").is_none() {
            self.restore_budget(net).await;
        }
        // B0-35's list-field instrument (A29): the edge's one ask for a list read that rendered `count` pull
        // requests' `mergeable` without a current test merge. Counted, never computed, and no container is woken.
        if path == "/ask" {
            let count: u32 = q(&url, "count").and_then(|v| v.parse().ok()).unwrap_or(1).min(100);
            {
                let mut b = self.budgets.borrow_mut();
                for _ in 0..count {
                    b.of(net, now_ms()).ask(cause, n, now_ms());
                }
            }
            self.save_budget(net).await;
            let h = stats(&self.budgets.borrow())?;
            return Ok(Response::from_json(&json!({ "asked": count }))?.with_headers(h));
        }
        // An on-demand merge's ask (`cause=get` from the edge, `dispatch` from `crate::prsync::demand`) is counted and
        // coalesced before anything else runs, so a GET inside GET_COALESCE_MS costs this answer alone.
        if path == "/demand" && !self.budgets.borrow_mut().of(net, now_ms()).ask(cause, n, now_ms()) {
            self.save_budget(net).await;
            let h = stats(&self.budgets.borrow())?;
            return Ok(Response::from_json(&json!({ "coalesced": true }))?.with_headers(h));
        }
        // The caller's copy of the owner's record saves the two `Names` reads, about 400 ms once the shard's isolate
        // forgot the leaders (`tests/m2/results/m2-wp6.md`, "Merge latency"). A record that no longer finds the
        // group only slows the lookup: `GroupLog`'s reads go to the leader by the lookup rule either way.
        let record = match q(&url, "record").and_then(|r| serde_json::from_str::<PlacementRecord>(&r).ok()) {
            Some(r) => r,
            None => {
                let owner = crate::member::repo_owner(&self.env, repo).await.map_err(Error::RustError)?;
                crate::member::owner_record(&self.env, owner).await.map_err(Error::RustError)?
            }
        };
        let obj = self.run_key.clone();
        // A fork's call: its catch-up reads the root chain under the root's record and this fork's chain under its
        // own (`Forks`), learned once and kept in storage, so later calls and the alarm read both with no lookup.
        // A root's call names the forks this object knows (`RefView::RootBeside`), one local storage read, none of
        // them on a network no fork's call reached, whose calls keep their bytes.
        let fork = graftyard_git::refns(repo, net);
        let (root_record, refns) = match fork {
            None => {
                let known: Forks = self.state.storage().get(&forks_key(net)).await.ok().flatten().unwrap_or_default();
                let ids: Vec<RepoId> = known.forks.iter().map(|(r, _)| RepoId(DbId(*r))).collect();
                let view =
                    if ids.is_empty() { graftyard_git::RefView::Root } else { graftyard_git::RefView::RootBeside(ids) };
                (record.clone(), view)
            }
            Some(f) => (self.fork_seen(net, f, &record).await?, graftyard_git::RefView::Fork(f)),
        };
        let refns = &refns;
        let gone = Default::default();
        let log = GroupLog { env: &self.env, sites: &site.sites, me: site.id, chain, record, forks: Vec::new(), gone };
        // A new leadership's `warm` (`crate::prsync`) and promote-ahead's calls (`crate::archive`) are the callers no
        // client asked for: they run on a running shard, start no stopped one, and never count as its last request.
        // A due range's promotion (`warm=start`) starts one but is no request either, and on a quiet shard it lapses.
        // The network leader's warm of a pool slot its network holds (`warm=pool`, `crate::fanout`) starts a stopped
        // container: a pool shard nobody started never becomes warm.
        let caller = graftyard_git::caller(&path, q(&url, "warm").as_deref());
        // A caller that may start the container lets this network's catch-ups run again after a teardown; a
        // keep-warm call does not (`graftyard_git::CatchUps::resume`).
        if caller != graftyard_git::Caller::Warm {
            RUNS.with(|m| m.borrow_mut().entry((self.run_key.clone(), net.0.0)).or_default().runs.resume());
        }
        let running = running(&self.state);
        match graftyard_git::serve(caller, running) {
            // The header tells a skip from a route's own 200, such as `/promote`'s pack or `/idx`'s bytes.
            Serve::Skip => {
                let h = Headers::new();
                h.set("x-graft-skipped", "stopped")?;
                return Ok(Response::from_json(&json!({ "skipped": "stopped" }))?.with_headers(h));
            }
            Serve::Run { touch: true } => {
                // `touch` sets the renewal alarm an hour out, past a pool ledger's next heartbeat.
                if host.touch(Timestamp(now_ms())).await.map_err(se)? {
                    self.rearm_beat().await?;
                }
            }
            Serve::Run { touch: false } => {
                // A due range's promotion or a move's warm started or found a shard no client used in `WARM_FOR`:
                // it stops `PROMOTE_LAPSE` after this call (`graftyard_git::promote_lapse`). The lapse mark is stored
                // first, at this call's time, so a later promote moves it and every later writer of the timeout (the
                // start each catch-up piece makes, a restart's constructor, the alarm) reads it before the timeout
                // is set (F168): an object that restarts between the two finds the mark and sets the lapse itself.
                let s = self.state.storage();
                let last: Option<u64> = s.get("last_request").await?;
                let now = Timestamp(now_ms());
                if let Some(d) = graftyard_git::promote_lapse(caller, now, last.map(Timestamp)) {
                    s.put(graftyard_git::LAPSED_KEY, now.0).await?;
                    if !running {
                        host.up().await.map_err(se)?;
                    }
                    host.set_inactivity(d.as_millis() as u64).await.map_err(se)?;
                }
            }
        }
        // Moved load (`maint-yield`, `moved-mark`): a client's call the edge sent here after the record's home failed
        // it (`moved=1`) holds the container's maintenance, told off the request's path at most once per
        // `MAINT_HOLD_EVERY`, so the repack, its commit-graph and a roll-up yield the CPU, the repack slot and the midx
        // lock to the lost site's work (`tests/am1/results/b034-mt18.md`).
        let moved = q(&url, "moved").is_some();
        let derived = q(&url, "derived").is_some();
        if graftyard_git::maint_hold(&path, caller, derived, site.id, root_record.home, moved) {
            let due = MAINT_HELD.with(|m| {
                let mut m = m.borrow_mut();
                let last = m.entry((self.run_key.clone(), net.0.0)).or_insert(0);
                let due = now_ms() >= *last + graftyard_git::MAINT_HOLD_EVERY.as_millis() as u64;
                if due {
                    *last = now_ms();
                }
                due
            });
            if due {
                let (state, inst) = (self.state.clone(), instance(&self.env)?.0);
                self.state.wait_until(async move {
                    let host = ShardHost { state: &state, region, image: "git", instance: inst, signal: None };
                    if let Err(e) = host.maint_hold(net).await {
                        console_error!("shard maint hold {}: {e}", net.0.0);
                    }
                });
            }
        }
        // Every catch-up runs in the background on this object (`Jobs`), so one a caller stops waiting for goes on,
        // saving each page, and the next caller finds the shard warmer. Requests that arrive while one runs share the
        // next one: hosted, each catch-up reads the leader, and one each held a network to about 2.7 validates/s
        // (`tests/am1/results/am1-runs.md`, "Diagnosis"). One at a time per network: two at once each rehydrated
        // repo:65536 from nothing, and the later one never finished (`tests/m3/results/wire-fix.md`). `wait=<s>`
        // bounds how long this call waits; past it the call answers 503 `warming`.
        let wait = q(&url, "wait").and_then(|v| v.parse::<u64>().ok()).map(std::time::Duration::from_secs);
        let jobs =
            Jobs { state: self.state.clone(), env: self.env.clone(), obj: obj.clone(), net, record: root_record };
        let caught_up = || jobs.wait(wait);
        // A rehydrate here takes tens of minutes on a hot group, so a caller with another site's shard to try next
        // (`next=1`) is answered 503 `warming` at once, whichever isolate it comes from, rather than waiting out its
        // `wait`. A pool shard forwarded a push (`pool=1`) while it holds no cursor for its disk answers that too: a
        // rehydrate of a hot group's tail outlasts the push (`tests/am1/results/b0-30.md`, "Why it crossed"), and the
        // first shard validates the push itself. Either way the catch-up goes on in the background.
        // `/catchup` too: the edge's probe before a streamed pack (`validate_streamed`) asks it with `next=1`.
        if matches!(path.as_str(), "/validate" | "/info-refs" | "/upload-pack" | "/promote" | "/catchup" | "/gc") {
            let follows = q(&url, "next").is_some();
            let rehydrating = follows && host.rehydrating(net).await;
            let pool_cold = path == "/validate" && q(&url, "pool").is_some() && !host.warm(net).await.unwrap_or(false);
            if graftyard_git::warming_now(follows, rehydrating, pool_cold) {
                jobs.start();
                return warming();
            }
        }
        match path.as_str() {
            "/validate" => {
                // The archive's own promotion (`derived`) is not a push: it reports no load and never forwards.
                let derived = q(&url, "derived").is_some();
                // A push validates against this disk as it stands, with no catch-up first, and the shard catches up
                // only when the container finds a base or ref the disk lacks (`OnDisk`, below). Caught up first, every
                // forwarded push of m3fr5c's B0-32 burst waited out two catch-up runs, the network shard's and the
                // pool shard's, each grown to 4 to 9.5 s by every shard ingesting every burst pack
                // (`tests/am1/results/disk-validate.md`). A catch-up starts either way, in the background, so the disk
                // and the network's k keep moving, and a missing base waits only for one that started after this call
                // arrived, not for the one in progress and then another (`Jobs::wait`). A promotion, or a container
                // this isolate holds no cursor for, catches up first.
                let cursor = CURSORS.with(|m| m.borrow().contains_key(&(obj.clone(), net.0.0)));
                let on_disk = graftyard_git::validate_on(derived, running, cursor) == graftyard_git::ValidateOn::Disk;
                let from = jobs.start_from();
                // A pool shard never waits for a catch-up on a push the first shard forwarded: it answers 409 and the
                // first shard validates it (`graftyard_git::on_catch_up`).
                let back = graftyard_git::on_catch_up(q(&url, "pool").is_some()) == graftyard_git::OnCatchUp::Back;
                let sent_back = || Response::error("validate: this pool shard needs a catch-up first", 409);
                if !on_disk && back {
                    return sent_back();
                }
                if !on_disk && let Err(r) = jobs.wait_from(from, wait).await {
                    return r;
                }
                // The body is never read here: it streams to the container or to the pool shard (LM-1 round 6, where
                // buffered bodies put the shard's isolate over 128 MB). Its first `tipsn` bytes are the tips, then
                // `detailn` bytes of detail lines, then the pack.
                let num = |k: &str| q(&url, k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                let (tipsn, detailn, agent) =
                    (num("tipsn"), num("detailn"), q(&url, "class").as_deref() == Some("agent"));
                let body = || req.inner().body().map(wasm_bindgen::JsValue::from);
                // `fanout`: the network's first shard forwards a push to the one of the k that rendezvous on its id
                // picks (`graftyard_git::push_validator`), which validates it on its own disk. The push id is the
                // pack's trailer, its own SHA-1, the same on every re-send, which the caller names (`trailer`). A pool
                // shard never forwards (`via`). One that cannot answer leaves the push to the first shard: the body
                // is gone with the forward, so the caller sends it again with `via` (`x-graft-fanout-failed`). The
                // first shard is index 0 of a one-shard `count` here: each network has its own first-shard object, so
                // only the pool indices, `1..1 + HOT_POOL`, are pool shards, each leased to one network at a time by
                // the site's ledger.
                let k = fanout_k(net);
                let slots = pool_slots(net);
                // Once a minute, on its own validates, the first shard reports its k shards' combined load to the
                // group's leader, which steps k (`crate::fanout`). A network with no pushes reports nothing.
                let due = FANOUT.with(|m| {
                    let mut m = m.borrow_mut();
                    let e = m.entry(net.0.0).or_default();
                    let due = now_ms() >= e.reported + crate::fanout::REPORT_EVERY_MS;
                    if due {
                        e.reported = now_ms();
                    }
                    due
                });
                if due && q(&url, "via").is_none() && !derived {
                    let own = host.load().await.unwrap_or_default();
                    let (env, sites, me, rec) = (self.env.clone(), site.sites.clone(), site.id, jobs.record.clone());
                    let slots = slots.clone();
                    wasm_bindgen_futures::spawn_local(async move {
                        // The network's lease on this site's ledger, renewed as it is while the network takes pushes,
                        // and the slots it holds. A ledger that does not answer leaves the slots as they were.
                        let mut held = slots.clone();
                        if k > 1 || !slots.is_empty() {
                            let body = json!({ "network": net.0.0 });
                            if let Some(s) = crate::fanout::pool_call(&env, &sites, me, "/pool/renew", &body).await {
                                FANOUT.with(|m| m.borrow_mut().entry(net.0.0).or_default().slots = s.clone());
                                held = s;
                            }
                        }
                        held.truncate(usize::from(k) - 1);
                        let mut loads = vec![own];
                        for s in graftyard_git::shards_for(net, me, 1, &held).iter().skip(1) {
                            let name = graftyard_git::object_name(net, *s, 1);
                            let r = match crate::fanout::stub(&env, &sites, me, &name) {
                                Ok(st) => st.fetch_with_str("https://shard/load").await,
                                Err(e) => Err(e),
                            };
                            if let Ok(mut r) = r
                                && let Ok(l) = r.json::<graftyard_git::NetworkLoad>().await
                            {
                                loads.push(l);
                            }
                        }
                        match crate::fanout::report_from_shard(&env, &sites, me, net, &rec, &loads).await {
                            Ok((k, granted)) => FANOUT.with(|m| {
                                let mut m = m.borrow_mut();
                                let e = m.entry(net.0.0).or_default();
                                e.k = k;
                                if let Some(g) = granted {
                                    e.slots = g;
                                }
                            }),
                            Err(e) => console_error!("fanout report {}: {e}", net.0.0),
                        }
                    });
                }
                let trailer = q(&url, "trailer").and_then(|t| graftyard_git::refs::ObjectId::parse_hex(t.as_bytes()));
                if !slots.is_empty()
                    && q(&url, "via").is_none()
                    && !derived
                    && let Some(trailer) = trailer
                {
                    let pick = graftyard_git::push_validator(net, site.id, 1, &slots, &trailer.0);
                    let name = graftyard_git::object_name(net, pick, 1);
                    let cold_at = POOL_COLD.with(|m| m.borrow().get(&name).copied());
                    if pick.shard != 0 && graftyard_git::pool_forward(cold_at, now_ms()) {
                        let rec = serde_json::to_string(&log.record)?;
                        let mut fwd = url.clone();
                        fwd.query_pairs_mut().append_pair("via", "0").append_pair("pool", "1");
                        if q(&url, "record").is_none() {
                            fwd.query_pairs_mut().append_pair("record", &rec);
                        }
                        let mut init = RequestInit::new();
                        init.with_method(Method::Post).with_body(body());
                        let r = match crate::fanout::stub(&self.env, &site.sites, site.id, &name) {
                            Ok(s) => s.fetch_with_request(Request::new_with_init(fwd.as_str(), &init)?).await,
                            Err(e) => Err(e),
                        };
                        match r {
                            Ok(r) if matches!(r.status_code(), 200 | 422 | 429) => {
                                POOL_COLD.with(|m| m.borrow_mut().remove(&name));
                                return Ok(r);
                            }
                            // A pool shard still catching up gets no pushes for a while (`graftyard_git::pool_forward`);
                            // this one goes back to the caller to send again with `via`, as any failed forward does.
                            Ok(r) if r.status_code() == 503 && r.headers().get("x-graft-body-changed")?.is_none() => {
                                POOL_COLD.with(|m| m.borrow_mut().insert(name.clone(), now_ms()));
                                console_log!(
                                    "fanout: {name} is warming; pushes validate on the first shard for a while"
                                );
                            }
                            // It needs a catch-up for this push (`graftyard_git::on_catch_up`): this push only comes
                            // back, and the pool shard keeps getting the others.
                            Ok(r) if r.status_code() == 409 => {}
                            Ok(mut r) => console_error!(
                                "fanout: {name} answered {} {}; the caller validates on the first shard",
                                r.status_code(),
                                r.text().await.unwrap_or_default().chars().take(200).collect::<String>()
                            ),
                            Err(e) => console_error!("fanout: {name}: {e}; the caller validates on the first shard"),
                        }
                        let h = Headers::new();
                        h.set("x-graft-fanout-failed", "1")?;
                        return Ok(
                            Response::error("the pool shard did not answer; send again with via", 503)?.with_headers(h)
                        );
                    }
                }
                // Only the container's own 4xx (a 429 is `Busy`) is the pack's answer; a call to it that broke (a kill
                // mid-push) is this shard's, a 503 the edge moves past (`graftyard_git::validate_status`).
                use graftyard_git::host::{OnDisk, Validated};
                let disk = if on_disk { OnDisk::AsItStands } else { OnDisk::CaughtUp };
                // The edge's digests of the body (G35), and an agent's slot wait (`slot_ms`, `slot-bound`), only from
                // a caller that sent them and only hex digits; a forward to a pool shard keeps them in its URL.
                let mut sums: Vec<(&str, String)> = ["headsum", "packsum", "slot_ms"]
                    .into_iter()
                    .filter_map(|k| q(&url, k).filter(|v| v.bytes().all(|b| b.is_ascii_hexdigit())).map(|v| (k, v)))
                    .collect();
                // A workspace fork's merge-base ref (`fork-mode`), only as a plain ref name; anything else is dropped
                // and the container takes HEAD, as before.
                sums.extend(
                    q(&url, "basehead").filter(|v| graftyard_git::agent::plain_ref(v)).map(|v| ("basehead", v)),
                );
                // GC's push guard: the cursor this disk held when the validate began, a bound below what it had walked
                // (`graftyard_git::repo::Push::walked`); a held request reads it again before each retry below. For a
                // fork's push it is the disk's cursor on the network's root chain (F229, `network-gc`): the fork's guard
                // compares it with the root's newest expiring network run, never with the fork's own index.
                let guarded = ChainId::Repo(net.root());
                let walked_at = || cursor_at(&(obj.clone(), net.0.0), guarded).unwrap_or(0);
                let mut walked = walked_at();
                let r = match host.validate(net, tipsn, detailn, agent, derived, disk, body(), &sums, refns).await {
                    // The container sweeps the request it kept within the hour.
                    Ok(Validated::MissingBase { .. }) if back => return sent_back(),
                    // The container kept the request: once a catch-up that started after it ran, the same request is
                    // checked again, and every failure then is the pack's, as on a shard caught up first.
                    // Between the pieces of a catch-up still short of that one it is checked again on the disk as
                    // it stands, so a base the next piece brings serves it then, not at the run's end
                    // (`catchup-pieces`). A base still missing keeps it again; a full validate queue leaves it held
                    // for the next piece.
                    Ok(Validated::MissingBase { mut held }) => {
                        let until = wait.map(|d| now_ms() + d.as_millis() as u64);
                        loop {
                            let turn = jobs.turn(from);
                            let caught = match until {
                                Some(u) => match crate::host::within(
                                    std::time::Duration::from_millis(u.saturating_sub(now_ms())),
                                    turn,
                                )
                                .await
                                {
                                    Some(c) => c,
                                    None => return warming(),
                                },
                                None => turn.await,
                            };
                            let caught = match caught {
                                Ok(c) => c,
                                Err(e) => return Response::error(e, graftyard_git::validate_status(None)),
                            };
                            let disk = if caught { OnDisk::Held(&held) } else { OnDisk::HeldOnDisk(&held) };
                            walked = walked_at();
                            match host.validate(net, tipsn, detailn, agent, derived, disk, None, &[], refns).await {
                                Ok(Validated::MissingBase { held: again }) if !caught => held = again,
                                Ok(Validated::Busy { .. }) if !caught => {}
                                r => break r,
                            }
                        }
                    }
                    r => r,
                };
                match r {
                    Ok(Validated::MissingBase { .. }) => Response::error("validate: a held request missed again", 503),
                    Ok(Validated::Done(ix, detail, ms)) => {
                        let r = match ix {
                            Some(ix) if detailn == 0 => Response::from_json(&ix)?,
                            ix => Response::from_json(&json!({ "index": ix, "detail": detail }))?,
                        };
                        // The container's split of the validate, which the edge reads into the push's stages.
                        r.headers().set(
                            "x-graft-validate-timing",
                            &format!("lock_wait;dur={}, index;dur={}, walk;dur={}", ms.lock_wait, ms.index, ms.walk),
                        )?;
                        r.headers().set("x-graft-walked", &walked.to_string())?;
                        Ok(r)
                    }
                    Ok(graftyard_git::host::Validated::Busy { retry_after_s }) => {
                        let h = Headers::new();
                        h.set("retry-after", &retry_after_s.to_string())?;
                        Ok(Response::error(format!("validate queue full; retry after {retry_after_s} s"), 429)?
                            .with_headers(h))
                    }
                    // The container found the body's head or pack changed in transit (`headsum`, G35): this call's
                    // fault, not the pack's, so 503, marked so a first shard that forwarded it does not take this pool
                    // shard for warming, and logged with what came through.
                    Err((Some(502), e)) => {
                        console_error!("validate {}: {}", net.0.0, e.0);
                        let h = Headers::new();
                        h.set("x-graft-body-changed", "1")?;
                        Ok(Response::error(e.0, 503)?.with_headers(h))
                    }
                    Err((status, e)) => Response::error(e.0, graftyard_git::validate_status(status)),
                }
            }
            "/info-refs" | "/upload-pack" => {
                // The one deadline of this upload-pack: every wait below draws on what is left of it.
                let until = arrived + wait.unwrap_or(UPLOAD_PACK_WAIT).as_millis() as u64;
                let left = || std::time::Duration::from_millis(until.saturating_sub(now_ms()));
                let proto = req.headers().get("git-protocol")?.unwrap_or_default();
                let enc = req.headers().get("content-encoding")?.unwrap_or_default();
                let body = if path == "/upload-pack" { Some(req.bytes().await?) } else { None };
                // A clone-cache miss (`fill=<CloneKey digest>`): the container spools the whole answer whether or not
                // the client reads it to the end, and this object puts it to the home bucket, where the edge reads.
                let fill = q(&url, "fill").and_then(|h| graftyard_types::Digest::parse_hex(&h));
                // `tail=1` (`edge-compose`): an edge that streams composed misses from R2 asks for the manifest and tail
                // instead of the composed pack. An edge before it never sends it and gets the pack as before.
                let tail = q(&url, "tail").as_deref() == Some("1");
                // Each miss logs one `shard miss <net> <key>` line: its wait for the chain, the `compose=only` answer,
                // the catch-up before stock, the serving answer's headers (the container's first byte) and its first
                // chunk on to the edge, so a run splits the client's time to first byte between the chain, the
                // container and the transit (`graftyard_git::compose::MissLog`).
                let mut line = MissLine(
                    format!("{} {}", net.0.0, fill.map(|k| k.hex()).unwrap_or_default()),
                    fill.map(|_| graftyard_git::compose::MissLog { arrived, ..Default::default() }),
                );
                // A composed miss under `edge-compose` (`x-graft-compose: tail`): the manifest and tail, read whole (the
                // container caps the tail at 8 MiB), passed to the edge, which streams the chain from the warm bucket,
                // and put to the key's manifest entry after the answer, as a stock fill is. Nothing is spooled, and
                // nothing leaves the container but the tail.
                let tail_fill = |mut r: Response| async move {
                    let bytes = r.bytes().await?;
                    if let Some(k) = fill {
                        let (env, home, put) = (self.env.clone(), jobs.record.home, bytes.clone());
                        self.state.wait_until(async move {
                            let key = graftyard_git::key::R2Key::CloneManifest { network: net, key: k }.to_string();
                            let r = match env.bucket(&format!("BUCKET_{}", home.0)) {
                                Ok(b) => b.put(&key, put).execute().await.map(|_| ()),
                                Err(e) => Err(e),
                            };
                            if let Err(e) = r {
                                console_error!("shard clone-cache manifest {}: {e}", net.0.0);
                            }
                        });
                    }
                    let h = Headers::new();
                    for (k, v) in r.headers().entries() {
                        h.set(&k, &v)?;
                    }
                    Ok::<_, Error>(Response::from_bytes(bytes)?.with_headers(h))
                };
                let is_tail = |r: &Response| {
                    r.status_code() == 200
                        && r.headers().get("x-graft-compose").ok().flatten().as_deref()
                            == Some(graftyard_git::compose::TAIL)
                };
                let filled = |r: &Response| -> Result<()> {
                    let Some(spool) = fill.filter(|_| r.headers().get("x-graft-spool").ok().flatten().is_some()) else {
                        return Ok(());
                    };
                    let key = graftyard_git::key::R2Key::CloneCache { network: net, key: spool, replica: 0 };
                    let (state, env, home) = (self.state.clone(), self.env.clone(), jobs.record.home);
                    let inst = instance(&self.env)?.0;
                    self.state.wait_until(async move {
                        let host = ShardHost { state: &state, region, image: img, instance: inst, signal: None };
                        let Ok(b) = env.bucket(&format!("BUCKET_{}", home.0)).map(R2) else { return };
                        if let Err(e) = host.put_spooled(spool, &[&b], &key.to_string()).await {
                            console_error!("shard clone-cache fill {}: {e}", net.0.0);
                        }
                    });
                    Ok(())
                };
                let reply = |r: Response, at: u64| -> Result<Response> {
                    let h = Headers::new();
                    for (k, v) in r.headers().entries() {
                        h.set(&k, &v)?;
                    }
                    h.set("x-graft-cursor", &at.to_string())?;
                    Ok(r.with_headers(h))
                };
                // A depth-1 fetch the chain may answer waits, bounded, for this shard's chain step, and nothing else
                // does (`Compose`). On a running shard it is asked composed first, before any catch-up: a composed
                // answer needs only the chain and the want, and in round 26 a composed miss's first byte waited 1.3 to
                // 68.7 s, behind catch-ups that ran with every tip move. The container answers 409 when it would serve
                // stock, and only then does the miss wait for a catch-up. The edge sends the body gunzipped.
                // Only a network with no fork is composed: the chain is the root's, and its tip check reads every ref
                // on the disk, a fork's too (`RefView`).
                let composable = *refns == graftyard_git::RefView::Root
                    && body.as_deref().is_some_and(|b| {
                        enc.is_empty()
                            && graftyard_git::smart::parse_v2(b).is_ok_and(|v| graftyard_git::compose::composable(&v))
                    });
                if composable {
                    let compose = Compose {
                        state: self.state.clone(),
                        env: self.env.clone(),
                        obj: obj.clone(),
                        net,
                        record: jobs.record.clone(),
                    };
                    // With another site after this one (`next=1`) the chain gets `CHAIN_WAIT_FORWARDED`, not the whole
                    // deadline: the next site's chain is usually synced. A site whose bucket holds no chain (not a
                    // warm site) waits for none (`graftyard_git::compose::chain_ready`, `chain-site`).
                    let follows = q(&url, "next").is_some();
                    let chain_site = graftyard_git::chain_buckets(net, &jobs.record).contains(&site.id);
                    // Whether this shard holds a chain: synced in this isolate, else asked of a running container,
                    // and only where the answer changes the wait (a forwarded miss on a chain site). A container that
                    // holds none sends a forwarded miss on at once (`builder-install`).
                    let holds = !(follows && chain_site)
                        || COMPOSES.with(|m| m.borrow().get(&compose.key()).is_some_and(|r| r.synced.is_some()))
                        || (running && host.chain(net).await.ok().flatten().is_some());
                    let ready = compose.ready();
                    if !graftyard_git::compose::chain_ready(
                        follows,
                        chain_site,
                        holds,
                        left(),
                        ready,
                        worker::Delay::from,
                    )
                    .await
                    {
                        return Ok(line.forward(warming()?));
                    }
                    line.note(|m| m.ready = Some(now_ms()));
                    if running && let Some(b) = &body {
                        let at = cursor_at(&(obj.clone(), net.0.0), chain).unwrap_or(0);
                        let r = if tail {
                            host.upload_pack_tail(net, b.clone(), &proto, fill).await
                        } else {
                            host.upload_pack_spooled(net, b.clone(), &proto, &enc, fill, true, refns).await
                        }
                        .map_err(se)?;
                        if is_tail(&r) {
                            return Ok(line.forward(reply(tail_fill(r).await?, at)?));
                        }
                        if r.status_code() == 200 {
                            filled(&r)?;
                            return Ok(line.forward(reply(r, at)?));
                        }
                        let why = r.headers().get("x-graft-compose")?;
                        // A container that restarted holds no chain: the next miss waits for the step again.
                        if why.as_deref() == Some("stock: no chain") {
                            COMPOSES.with(|m| m.borrow_mut().entry(compose.key()).or_default().synced = None);
                        }
                        line.note(|m| m.only = Some((now_ms(), r.status_code(), why.clone())));
                        // A tip that just moved: compose again once the catch-up already running ends; a chain far
                        // from the want, once the chain's next step ends too. Then a later catch-up only if that did
                        // not bring it (`graftyard_git::compose::compose_then_catch_up`), all within the deadline.
                        let running_now =
                            RUNS.with(|m| m.borrow().get(&(obj.clone(), net.0.0)).is_some_and(|run| run.runs.running));
                        let again = graftyard_git::compose::compose_then_catch_up(
                            worker::Delay::from(left()),
                            why.as_deref(),
                            running_now,
                            || jobs.idle(),
                            || compose.next_step(),
                            || async {
                                let r = if tail {
                                    host.upload_pack_tail(net, b.clone(), &proto, fill).await.ok()?
                                } else {
                                    host.upload_pack_spooled(net, b.clone(), &proto, &enc, fill, true, refns)
                                        .await
                                        .ok()?
                                };
                                (r.status_code() == 200).then_some(r)
                            },
                        )
                        .await;
                        match again {
                            graftyard_git::compose::AfterCompose::Composed(r) => {
                                line.note(|m| m.caught_up = Some(now_ms()));
                                let at = cursor_at(&(obj.clone(), net.0.0), chain).unwrap_or(0);
                                if is_tail(&r) {
                                    return Ok(line.forward(reply(tail_fill(r).await?, at)?));
                                }
                                filled(&r)?;
                                return Ok(line.forward(reply(r, at)?));
                            }
                            graftyard_git::compose::AfterCompose::Late => return Ok(line.forward(warming()?)),
                            graftyard_git::compose::AfterCompose::CatchUp => {}
                        }
                    }
                }
                if let Err(r) = jobs.wait(Some(left())).await {
                    return Ok(line.forward(r?));
                }
                line.note(|m| m.caught_up = Some(now_ms()));
                let at = cursor_at(&(obj.clone(), net.0.0), chain).unwrap_or(0);
                // A stock fetch past the container's `STOCK_MAX` is answered 429 there and waits here, in arrival
                // order, within the deadline (`graftyard_git::compose::stock_in_line`).
                let stock_line = STOCK.with(|m| m.borrow_mut().entry(self.state.id().to_string()).or_default().clone());
                let full = |r: &Response| {
                    r.status_code() == 429 && r.headers().get("x-graft-stock").ok().flatten().as_deref() == Some("full")
                };
                let info = path == "/info-refs";
                let host = &host;
                let r = graftyard_git::compose::stock_in_line(
                    &stock_line,
                    worker::Delay::from(left()),
                    || {
                        let b = body.clone();
                        let (proto, enc) = (proto.clone(), enc.clone());
                        async move {
                            let r = match (fill, b) {
                                (Some(_), Some(b)) => {
                                    host.upload_pack_spooled(net, b, &proto, &enc, fill, false, refns).await
                                }
                                (_, b) => host.upload_pack(net, info, b, &proto, &enc, refns).await,
                            };
                            match r {
                                Ok(r) if full(&r) => None,
                                r => Some(r),
                            }
                        }
                    },
                    || worker::Delay::from(graftyard_git::compose::STOCK_POLL),
                )
                .await;
                let Some(r) = r else { return Ok(line.forward(warming()?)) };
                let r = r.map_err(se)?;
                if fill.is_some() {
                    filled(&r)?;
                }
                Ok(line.forward(reply(r, at)?))
            }
            // The network leader's pool warm (`crate::fanout`, `warm_slot`) asks whether this slot may be stepped to,
            // and is answered at once (`graftyard_git::catchup_answer`); any other caller waits for a catch-up. A new
            // leadership's `warm` (`crate::prsync`) comes here too; a merge that arrives meanwhile waits for it.
            "/catchup" => {
                let pool = caller == graftyard_git::Caller::PoolWarm;
                let (cursor, rehydrating) = if pool {
                    (host.warm(net).await.unwrap_or(false), host.rehydrating(net).await)
                } else {
                    (false, false)
                };
                match graftyard_git::catchup_answer(caller, running, cursor, rehydrating) {
                    graftyard_git::CatchupAnswer::WaitForCatchUp => match caught_up().await {
                        Ok(()) => Response::from_json(&jobs.report()),
                        Err(r) => r,
                    },
                    graftyard_git::CatchupAnswer::Warm => {
                        jobs.start();
                        Response::from_json(&jobs.report())
                    }
                    graftyard_git::CatchupAnswer::Cold => {
                        jobs.start();
                        warming()
                    }
                }
            }
            "/promote" => {
                if let Err(r) = caught_up().await {
                    return r;
                }
                let sums: Vec<String> = req.json().await?;
                let sums: Vec<graftyard_types::Digest> = sums
                    .iter()
                    .map(|h| graftyard_types::Digest::parse_hex(h).ok_or_else(|| Error::RustError(format!("sum {h}"))))
                    .collect::<Result<_>>()?;
                // The container's pack streams through to the archive's promotion, which tees it to the buckets
                // in parts: buffered here, a promotion held the whole pack in this isolate.
                host.promote(net, &sums).await.map_err(se)
            }
            // A roll of stored promoted packs (`decisions/DECISIONS.md`, `roll-up`): one hex checksum per line,
            // oldest first. No catch-up: its inputs are promotions the shard already loaded, and the container
            // answers 409 for one it does not hold, so the archive tries the next site.
            "/roll" => {
                let body = req.text().await?;
                let sums: Vec<graftyard_types::Digest> = body
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|h| {
                        graftyard_types::Digest::parse_hex(h.trim()).ok_or_else(|| Error::RustError(format!("sum {h}")))
                    })
                    .collect::<Result<_>>()?;
                host.roll(net, &sums).await.map_err(se)
            }
            // A GC run's two packs (`graftyard_git::gc`): `?part=live|cruft`, the body `RunInputs::shard_body`'s, after
            // a catch-up past the run's read. 204 for a cruft part with no object.
            "/gc" => {
                if let Err(r) = caught_up().await {
                    return r;
                }
                let part = q(&url, "part").unwrap_or_default();
                let body = req.text().await?;
                match host.gc(net, &part, body).await.map_err(se)? {
                    Some(r) => Ok(r),
                    None => Response::empty().map(|r| r.with_status(204)),
                }
            }
            "/fsck" => Response::from_json(&host.fsck(net).await.map_err(se)?),
            // The `.idx` of a pack this shard's `/validate` kept aside, for the archive's promotion to store with it.
            // No catch-up: the promotion's own validate just wrote it.
            "/idx" => {
                let sum = q(&url, "sha256")
                    .and_then(|h| graftyard_types::Digest::parse_hex(&h))
                    .ok_or_else(|| Error::RustError("sha256".into()))?;
                match host.validated_idx(net, sum).await.map_err(se)? {
                    Some(b) => Response::from_bytes(b),
                    None => Response::error("no validated pack", 404),
                }
            }
            // `GitCacheShard::merge` for a real merge or a merge-queue group (`method`), after catching up.
            "/merge" if q(&url, "method").is_some() => {
                let oid = |v: &str| {
                    graftyard_git::refs::ObjectId::parse_hex(v.as_bytes()).ok_or_else(|| Error::RustError(v.into()))
                };
                let base = oid(&q(&url, "base").unwrap_or_default())?;
                let ns = q(&url, "ns").unwrap_or_default();
                let heads = q(&url, "heads").unwrap_or_default();
                let chain: Vec<_> = ns
                    .split(',')
                    .zip(heads.split(','))
                    .map(|(n, h)| Ok((graftyard_git::issues::IssueNumber(n.parse().map_err(|_| "ns")?), oid(h)?)))
                    .collect::<Result<_>>()?;
                let method = match q(&url, "method").as_deref() {
                    Some("squash") => graftyard_git::issues::MergeMethod::Squash,
                    Some("rebase") => graftyard_git::issues::MergeMethod::Rebase,
                    _ => graftyard_git::issues::MergeMethod::Merge,
                };
                // A head in a fork of the network (`headfork`, under its owner's `headrecord`): this object learns
                // the fork's chain first, so the catch-up below reads it even when no call of that fork came here.
                let headfork = q(&url, "headfork").and_then(|v| v.parse().ok()).map(|r| RepoId(DbId(r)));
                let headrecord = q(&url, "headrecord").and_then(|r| serde_json::from_str::<PlacementRecord>(&r).ok());
                if let (Some(f), Some(rec)) = (headfork, headrecord)
                    && f != net.root()
                {
                    self.fork_seen(net, f, &rec).await?;
                }
                // A fork head's merge packs the fork's objects the base lacks (OPEN-QUESTIONS F282).
                let fork = headfork.is_some_and(|f| f != net.root());
                let t0 = now_ms();
                let caught = std::cell::Cell::new(0);
                let waited = std::cell::Cell::new(0);
                let warming_too = std::cell::Cell::new(false);
                // A miss waits for this network's catch-ups a piece at a time and merges again after each piece:
                // `waited` while the run in flight at the miss goes on, `catchup` for runs that started after it.
                let from = std::cell::Cell::new(None);
                // At most MERGE_IN_FLIGHT of this object's merges call the container at once; the rest wait their
                // turn within MERGE_WAIT (F315's backstop).
                let gate = MERGES.with(|m| m.borrow_mut().entry(self.state.id().to_string()).or_default().clone());
                let a = graftyard_git::merge_cache::merge_then_catch_up(
                    worker::Delay::from(graftyard_git::merge_cache::MERGE_WAIT),
                    || async { host.up().await.map(|_| ()) },
                    || async {
                        let _slot = graftyard_git::merge_cache::merge_slot(&gate).await;
                        host.merge_chain(net, base, &chain, method, fork).await
                    },
                    || {
                        let from = from.get().unwrap_or_else(|| {
                            let f = RUNS.with(|r| r.borrow().get(&jobs.key()).map_or(1, |run| run.runs.next()));
                            from.set(Some(f));
                            f
                        });
                        let (waited, caught, warming_too, jobs) = (&waited, &caught, &warming_too, &jobs);
                        async move {
                            let w0 = now_ms();
                            let after =
                                RUNS.with(|r| r.borrow().get(&jobs.key()).is_some_and(|run| run.runs.started >= from));
                            let r = jobs.turn(from).await;
                            let cell = if after { caught } else { waited };
                            cell.set(cell.get() + now_ms() - w0);
                            r.map_err(|_| {
                                warming_too.set(true);
                                graftyard_git::StoreError("warming".into())
                            })
                        }
                    },
                )
                .await;
                let r = match a {
                    Ok(a) => Response::from_json(&a)?,
                    Err(e) if warming_too.get() || e.0 == graftyard_git::merge_cache::WARMING => warming()?,
                    Err(e) => Response::error(e.0, 422)?,
                };
                // Where a merge plan's time went: the whole, and the catch-up's if it ran one.
                let timing =
                    format!("merge;dur={}, waited;dur={}, catchup;dur={}", now_ms() - t0, waited.get(), caught.get());
                let h = Headers::new();
                h.set("x-graft-timing", &timing)?;
                Ok(r.with_headers(h))
            }
            // `GitCacheShard::predict` for the `Insights` consumer (`graftyard_git::predict`): body
            // `{"base","head","against":[[ref, oid]..]}`, answered with the container's `PredictAnswer`. It merges on
            // the disk first and waits on this network's catch-ups only for a commit the disk lacks, as a real
            // merge does, and answers `warming` past MERGE_WAIT. The caller has already checked that this site
            // predicts for the network and does not lead it.
            "/predict" => {
                #[derive(serde::Deserialize)]
                struct Ask {
                    base: graftyard_git::refs::ObjectId,
                    head: graftyard_git::refs::ObjectId,
                    against: Vec<(graftyard_git::refs::RefName, graftyard_git::refs::ObjectId)>,
                }
                let text = req.text().await?;
                let ask: Ask = serde_json::from_str(&text).map_err(|e| Error::RustError(e.to_string()))?;
                if ask.against.len() > graftyard_git::predict::PREDICT_PAIRS {
                    return Response::error("more than PREDICT_PAIRS refs", 400);
                }
                // Predictions spread over the network's k shards here, as pushes do (`design/DESIGN.md`, Shape,
                // `fanout`): the first shard sends the job to the one rendezvous on the head picks among its pool
                // slots (`via` marks a forwarded job, which is never forwarded again). A pool shard that does not
                // answer leaves the job to this one.
                let slots = pool_slots(net);
                if !slots.is_empty() && q(&url, "via").is_none() {
                    let pick = graftyard_git::push_validator(net, site.id, 1, &slots, &ask.head.0);
                    if pick.shard != 0 {
                        let name = graftyard_git::object_name(net, pick, 1);
                        let mut fwd = url.clone();
                        fwd.query_pairs_mut().append_pair("via", "0");
                        if q(&url, "record").is_none() {
                            fwd.query_pairs_mut().append_pair("record", &serde_json::to_string(&log.record)?);
                        }
                        let mut init = RequestInit::new();
                        init.with_method(Method::Post).with_body(Some(wasm_bindgen::JsValue::from_str(&text)));
                        if let Ok(st) = crate::fanout::stub(&self.env, &site.sites, site.id, &name)
                            && let Ok(r) = st.fetch_with_request(Request::new_with_init(fwd.as_str(), &init)?).await
                            && r.status_code() == 200
                        {
                            return Ok(r);
                        }
                    }
                }
                let from = std::cell::Cell::new(None);
                let a = graftyard_git::merge_cache::merge_then_catch_up(
                    worker::Delay::from(graftyard_git::merge_cache::MERGE_WAIT),
                    || async { host.up().await.map(|_| ()) },
                    || host.predict(net, ask.base, ask.head, &ask.against),
                    || {
                        let from = from.get().unwrap_or_else(|| {
                            let f = jobs.start_from();
                            from.set(Some(f));
                            f
                        });
                        let jobs = &jobs;
                        async move { jobs.turn(from).await.map_err(|_| graftyard_git::StoreError("warming".into())) }
                    },
                )
                .await;
                match a {
                    Ok(a) => Response::from_json(&a),
                    Err(e) if e.0 == graftyard_git::merge_cache::WARMING => warming(),
                    Err(e) => Response::error(e.0, 422),
                }
            }
            // The `PrSync` consumer's test merge (`/merge`, a head push's unless `cause` names another) and an
            // on-demand one (`/demand`, whose ask passed above), under TEST_MERGE_BUDGET. Shed, `{"shed": true}`, with
            // no merge, and with no catch-up unless the budget refused it only after one. Otherwise it catches up so both
            // commits are here, merges in its turn, and is charged the merge's CPU (`graftyard_git::prsync::asked`).
            // `/demand` commits what it computed itself, as a `PrSync` with no cursor (`on_demand`). Either way
            // `x-graft-budget` carries the network's counts.
            "/merge" | "/demand" => {
                let oid = |k: &str| {
                    q(&url, k)
                        .and_then(|v| graftyard_git::refs::ObjectId::parse_hex(v.as_bytes()))
                        .ok_or_else(|| Error::RustError(k.to_owned()))
                };
                let (base, head) = (oid("base")?, oid("head")?);
                // Both commits are named, so a disk that holds them answers as a caught-up one would: the merge runs
                // on the disk first and catches up only when the container answers that one is not here
                // (`graftyard_git::read_on`, `disk-first-reads`). The catch-up still starts, in the background.
                let cursor = CURSORS.with(|m| m.borrow().contains_key(&(obj.clone(), net.0.0)));
                let rehydrating = host.rehydrating(net).await;
                let on_disk = graftyard_git::read_on(running, cursor, rehydrating) == graftyard_git::ValidateOn::Disk;
                if on_disk {
                    jobs.start();
                }
                let a = graftyard_git::prsync::merge_disk_first(
                    &self.budgets,
                    net,
                    cause,
                    n,
                    now_ms,
                    on_disk,
                    || async { caught_up().await.map_err(|_| graftyard_git::StoreError("warming".into())) },
                    || host.merge(net, base, head),
                )
                .await;
                self.save_budget(net).await;
                let a = match a {
                    Err(e) if e.0 == "warming" => return warming(),
                    a => a.map_err(se)?,
                }
                .unwrap_or(graftyard_git::prsync::MergeAnswer::Shed { shed: true });
                let h = stats(&self.budgets.borrow())?;
                if path == "/merge" {
                    return Ok(Response::from_json(&a)?.with_headers(h));
                }
                let shed = matches!(a, graftyard_git::prsync::MergeAnswer::Shed { .. });
                let Some(c) = graftyard_git::prsync::on_demand(n, base, head, a) else {
                    return Ok(Response::from_json(&json!({ "shed": shed, "committed": false }))?.with_headers(h));
                };
                let b = Bindings { env: &self.env, sites: &site.sites };
                let cmd = serde_json::to_value(graftyard_git::repo::RepoCmd::Sync(c.clone()))?;
                let done = graftyard_lookup::commit_as(&b, chain, &log.record, c.request, cmd)
                    .await
                    .map_err(Error::RustError)?;
                let events = done.pointer("/ok/out/Sync/events").and_then(Value::as_u64);
                Ok(Response::from_json(&json!({ "computed": true, "committed": events.is_some(), "events": events }))?
                    .with_headers(h))
            }
            // `rest:git`'s write (`POST /objects`): disk first, as the `rest:git` reads, and again after a catch-up only
            // when the container answers that an object the write names is not here (a previous write's, whose pack
            // the chain's log brings). The merge rules' facts (`POST /rules`, M7-WP11) name a base and a head, and read
            // the same way.
            "/objects" | "/rules" => {
                let body = req.bytes().await?;
                let cursor = CURSORS.with(|m| m.borrow().contains_key(&(obj.clone(), net.0.0)));
                let rehydrating = host.rehydrating(net).await;
                let on_disk = graftyard_git::read_on(running, cursor, rehydrating) == graftyard_git::ValidateOn::Disk;
                if on_disk {
                    jobs.start();
                }
                let (body, shard, caught_up, rules) = (&body, &host, &caught_up, path == "/rules");
                let r = graftyard_git::read_disk_first(on_disk, |catch_up| async move {
                    if catch_up {
                        caught_up().await?;
                    }
                    let answer = async {
                        let mut r = if rules {
                            shard.rules(net, body.clone()).await
                        } else {
                            shard.objects(net, body.clone()).await
                        }
                        .map_err(se)?;
                        let status = r.status_code();
                        let text = r.text().await?;
                        let missing = graftyard_git::ui_missing(status, &text);
                        let h = Headers::new();
                        h.set("content-type", if status == 200 { "application/json" } else { "text/plain" })?;
                        Ok((Response::ok(text)?.with_status(status).with_headers(h), missing))
                    };
                    answer.await.map_err(Err)
                })
                .await;
                r.map(Ok).unwrap_or_else(|e| e)
            }
            // `git archive` of a commit the cache holds once it caught up (`codeload-archives`).
            "/archive" => {
                if let Err(r) = caught_up().await {
                    return r;
                }
                let q: String = url
                    .query_pairs()
                    .filter(|(k, _)| k != "repo")
                    .map(|(k, v)| format!("{k}={}", js_sys::encode_uri_component(&v)))
                    .collect::<Vec<_>>()
                    .join("&");
                host.archive(net, &q).await.map_err(se)
            }
            // The web app's private reads (`design/SHARED.md`, "Frontend and native app", the `/_t/ui/*` API): a
            // tree, blame, diff, compare, README, or ref resolution of a commit the cache holds once it caught up.
            // A tree, a blob, a raw file (`raw-content`) at a named commit, or a `rest:git` object by id answers
            // from the disk first and waits for a catch-up only when the container answers that the commit is not
            // here (`graftyard_git::read_on`, `disk-first-reads`): Actions dispatch reads a push's workflows this
            // way, and on B0-35 m57 every one waited out a catch-up whose lookup found no leader. The other routes
            // resolve refs or are the web app's, and catch up first.
            p if p.strip_prefix("/ui/").is_some_and(|r| UI_ROUTES.contains(&r)) => {
                let q: String = url
                    .query_pairs()
                    .filter(|(k, _)| !matches!(&**k, "repo" | "wait" | "next"))
                    .map(|(k, v)| format!("{k}={}", js_sys::encode_uri_component(&v)))
                    .chain(fork.map(|f| format!("refns={}", f.0.0)))
                    .collect::<Vec<_>>()
                    .join("&");
                if !matches!(&p[4..], "tree" | "blob" | "raw" | "object") {
                    if let Err(r) = caught_up().await {
                        return r;
                    }
                    return host.ui(net, &p[4..], &q).await.map_err(se);
                }
                let cursor = CURSORS.with(|m| m.borrow().contains_key(&(obj.clone(), net.0.0)));
                let rehydrating = host.rehydrating(net).await;
                let on_disk = graftyard_git::read_on(running, cursor, rehydrating) == graftyard_git::ValidateOn::Disk;
                if on_disk {
                    jobs.start();
                }
                let (route, q, shard, caught_up) = (&p[4..], &q, &host, &caught_up);
                // The error is the reply to send: `warming` from the catch-up, or the container's failure.
                let r = graftyard_git::read_disk_first(on_disk, |catch_up| async move {
                    if catch_up {
                        caught_up().await?;
                    }
                    let answer = async {
                        let mut r = shard.ui(net, route, q).await.map_err(se)?;
                        let status = r.status_code();
                        // `raw`'s and `object`'s 200 is bytes with the container's headers beside them (a blob id
                        // and binary flag, or an object's type), passed on as the container sent them.
                        if matches!(route, "raw" | "object") && status == 200 {
                            return Ok((r, false));
                        }
                        let body = r.text().await?;
                        let missing = graftyard_git::ui_missing(status, &body);
                        let h = Headers::new();
                        h.set("content-type", if status == 200 { "application/json" } else { "text/plain" })?;
                        Ok((Response::ok(body)?.with_status(status).with_headers(h), missing))
                    };
                    answer.await.map_err(Err)
                })
                .await;
                r.map(Ok).unwrap_or_else(|e| e)
            }
            _ => Response::error("not found", 404),
        }
    }

    async fn alarm(&self) -> Result<Response> {
        if crate::site_down(&self.env) {
            return Response::empty();
        }
        let site = SiteEnv::read(&self.env)?;
        let region = site.sites.get(site.id).ok_or("this site is not in GRAFTYARD_SITES")?.region;
        let img = image(&self.env, &self.state, site.id);
        restart_on_image(&self.state, img).await?;
        let host = ShardHost { state: &self.state, region, image: img, instance: instance(&self.env)?.0, signal: None };
        let renewed = host.on_alarm(Timestamp(now_ms())).await.map_err(se);
        // Once a day, the disk's networks with their bytes and last fetch, push, and catch-up, which measure the daily
        // working set (`decisions/OPEN-QUESTIONS.md`, G1). It never fails the alarm.
        if let Err(e) = host.log_stats(Timestamp(now_ms())).await {
            console_error!("shard stats: {}", e.0);
        }
        // The pool ledger's heartbeat (`graftyard_git::PoolLedger::beat`), on the one object that holds a ledger. It
        // runs after the container's renewal, which replaces the object's alarm, so its nearer one is armed last, and
        // whether or not the renewal failed. A test-faults outage skips the beat, as a down object would.
        let s = self.state.storage();
        if let Some(mut ledger) = s.get::<graftyard_git::PoolLedger>(LEDGER_KEY).await.ok().flatten() {
            let now = Timestamp(now_ms());
            #[cfg(feature = "test-faults")]
            let down = s.get::<u64>("pool_down_until").await.ok().flatten().is_some_and(|t| now.0 < t);
            #[cfg(not(feature = "test-faults"))]
            let down = false;
            let mut idle = Vec::new();
            if !down {
                idle = ledger.beat(now);
                s.put(LEDGER_KEY, &ledger).await?;
            }
            arm_beat(&s, &ledger, now).await?;
            // Slots no lease holds any more are torn down, so the pool runs only for networks hot in the last
            // `LOAD_STALE` (`graftyard_git::PoolLedger::beat`). Slot 0 is this object's own container.
            for slot in idle {
                let r = if slot == 0 {
                    host.destroy().await.map_err(se)
                } else {
                    let name = format!("git#{}#pool:{}", site.id.0, 1 + slot);
                    match crate::fanout::stub(&self.env, &site.sites, site.id, &name) {
                        Ok(st) => {
                            let mut init = RequestInit::new();
                            init.with_method(Method::Post);
                            st.fetch_with_request(Request::new_with_init("https://shard/teardown", &init)?)
                                .await
                                .map(|_| ())
                        }
                        Err(e) => Err(e),
                    }
                };
                match r {
                    Ok(()) => console_log!("pool slot {slot} on site {} torn down: no lease holds it", site.id.0),
                    Err(e) => console_error!("pool slot {slot} teardown: {e}"),
                }
            }
        }
        renewed?;
        // A catch-up an isolate reset cut off (its `warming` key outlived it) starts again here, from its saved page,
        // and the alarm waits for it, so an object with no request in flight stays up while it runs.
        let s = self.state.storage();
        if let Some((net, record)) = s.get::<(i64, PlacementRecord)>(WARMING_KEY).await.ok().flatten() {
            s.set_alarm(std::time::Duration::from_millis(WARMING_ALARM_MS)).await?;
            let net = NetworkId(DbId(net));
            let obj = self.run_key.clone();
            let jobs = Jobs { state: self.state.clone(), env: self.env.clone(), obj, net, record };
            jobs.start();
            crate::host::within(ALARM_HOLDS, jobs.idle()).await;
        }
        Response::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `x-graft-cursor` names the call's own chain: a fork's fetch reports the fork chain's index, not the root's, and a
    /// chain the catch-up did not read reports 0 while the network has a cursor.
    #[test]
    fn a_forks_cursor_header_is_its_own_chains_index() {
        let key = ("obj".to_string(), 7);
        let (root, fork) = (ChainId::Repo(RepoId(DbId(7))), ChainId::Repo(RepoId(DbId(8))));
        assert_eq!(cursor_at(&key, root), None, "no catch-up yet");
        CURSORS.with(|m| m.borrow_mut().insert(key.clone(), vec![(root, 40), (fork, 12)]));
        assert_eq!(cursor_at(&key, root), Some(40));
        assert_eq!(cursor_at(&key, fork), Some(12));
        assert_eq!(cursor_at(&key, ChainId::Repo(RepoId(DbId(9)))), Some(0));
    }
}
