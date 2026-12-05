//! Object GC on a repository chain (`design/SHARED.md`, "Refs and pushes", "GC is the only deleter of objects";
//! `design/DESIGN.md`, Shape, `RESTORE_WINDOW`; `decisions/DECISIONS.md`, "`object-gc`"), its fold half.
//!
//! - **`GcEvent::Start`** turns GC on for the chain. From the entry after it, every ref move writes the value it
//!   replaced to the core `ref_log` table, keyed by ref and the index that replaced it. A chain without `Start` writes
//!   no `ref_log` row, so every entry committed before this release folds as it did (the activation point: the fold's
//!   own `gc_start` row, not the entry's format).
//! - **`GcEvent::Collect`** is one GC run. The leader read the roots (`ref` plus `ref_log`) at `read_at`, which names
//!   the chain's ref-move count at that read (`moves`), wrote the live objects into `live` and the unreachable ones
//!   into the next cruft generation `cruft`, and drops the packs in `consumed` from the pack set. `verify` refuses it
//!   when a ref moved after the read (`moves` is not the fold's count), when it consumes a pack outside the chain's
//!   pack set, and when `expire` names a cruft generation that is not yet `CRUFT_KEEP` past the run that wrote it, or
//!   any generation before `Start` plus `RESTORE_WINDOW`.
//! - `ref_log` prunes a value once `RESTORE_WINDOW` has passed since the entry that replaced it, and records per ref
//!   the newest index it pruned (`ref_log_pruned`), so a restore below it refuses rather than read an absent ref.
//!
//! Objects stay readable until the sweeper deletes a consumed pack, and it does that only once every shard holding
//! the network is past the `Collect` (`crate::sweep::consumed_deletable`). An `expire` that drops objects needs the
//! push side of the guard too (`REPO_FORMAT_GC`'s `walked`, `Push::walked`), and a network with more than one member chain
//! never expires (F229).

use graftyard_fold::{Read, Rows, Val};
use graftyard_types::{Index, Timestamp};
use serde::{Deserialize, Serialize};

use graftyard_raft::Format;

use crate::pack::{PackId, PackRef};
use crate::refs::{ObjectId, RefName};
use crate::tiers::{get_rec, int, put_rec, ref_key};

/// M7-WP12's object GC: `RepoEvent::Gc` (tag 52), which only a leader of this release records itself, and the push
/// form that carries `walked` (`crate::repo::Push::walked`). Versions follow merge order: this takes main's newest
/// repository format plus one when it merges (`format-order`), so the number lives only here, in `fold_corpus.rs`'s
/// `first_version` and in the golden rows; 32.42, first booked for GC, was retired unused, as 27 was. An edge sends the
/// push form only once `FormatsEnable` has enabled it, and a leader records `Gc` only on a site
/// whose `GRAFTYARD_GC` a site day set after that.
pub const REPO_FORMAT_GC: Format = Format { family: 0x20, version: 45 };

/// GC's second format (the lead's ruling of 2026-12-03): `GcEvent::Windows`, the test-faults window hook, the
/// `gc_runs` rows of a `Collect`, and the push form that carries `walked`. `verify` refuses a `Windows` in an entry
/// below it, so a release that reads only 32.45 never meets variant 2 inside an entry it reads. Its version is main's
/// newest repository format plus one when it merges (`format-order`): 32.53 over main a51b09d4, renumbered on rebase.
pub const REPO_FORMAT_GC_GUARD: Format = Format { family: 0x20, version: 53 };

/// F229's network GC (`decisions/DECISIONS.md`, "`network-gc`"): `GcCmd` (`RepoCmd::Gc`), its `GcEvent::Network`,
/// `GcEvent::Confirm` and `GcEvent::Seen`, the `root_seen` row they raise, and a fork push's guard against the root's
/// newest expiring network `Collect`. Main's newest repository format plus one at its merge (`format-order`, the
/// lead's ruling (a) of 2026-12-04): 32.60 over 8195087f. Only a leader of this release sends a `GcCmd`, and only
/// once a site day set `GRAFTYARD_GC_EXPIRE_NETWORK`.
pub const REPO_FORMAT_GC_NETWORK: Format = Format { family: 0x20, version: 60 };

/// An unreachable object leaves the pack set this long after the GC run that first found it unreachable
/// (`design/SHARED.md`, "GC is the only deleter of objects": "14 days after the object leaves that set").
pub const CRUFT_KEEP_MS: u64 = 14 * 86_400_000;
/// `ref_log` keeps a replaced value this long after the entry that replaced it (`graftyard_fold::RESTORE_WINDOW`).
pub const REF_LOG_KEEP_MS: u64 = 35 * 86_400_000;

/// Wire tags: postcard stores the variants by position. Add a variant only at the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GcEvent {
    /// GC starts on this chain: `ref_log` records from the next entry.
    Start,
    Collect(Box<Collect>),
    /// The test-faults GC window hook (BF-84, BF-87): this chain's windows, each shorter than its constant, so a
    /// hosted row waits them out in minutes rather than weeks. Only a test-faults site records one
    /// (`/bench_seed {"gcWindows": ..}`); `verify` refuses it below `REPO_FORMAT_GC_GUARD`, and any window of 0 or
    /// over its constant, so no entry can lengthen a window or turn one off.
    Windows(Windows),
    /// F229: one GC run for a network with forks, committed on the root chain by `GcCmd::Collect` (`network-gc`).
    Network(Box<NetworkCollect>),
    /// A member chain read the root through its `Repo(root)` dep (`GcCmd::Seen`) and found `root`, the root's newest
    /// expiring network run (`net_expired`): the `root_seen` row, raised only.
    Seen {
        root: Index,
    },
}

/// One member chain as the root's network run read it: its `gc_moves` and the index of its newest `Seen` entry
/// (`seen_at`) when the run read its roots, and the member packs the run consumes. `decide` refuses the run when any
/// of these moved (`GcCmd::Collect`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRead {
    pub repo: graftyard_types::RepoId,
    /// The member's applied index at its roots' read.
    pub read_at: Index,
    pub moves: u64,
    pub consumed: Vec<PackId>,
}

/// A network run (`GcEvent::Network`): the root's own `Collect`, every member it read, and `confirms`, the expiring
/// network run whose consumed packs this run's walk confirms (`network-gc`, the confirming run). A run that confirms
/// none is `None`. A run that expires anything is confirmed by a later run before the sweeper deletes what it
/// consumed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkCollect {
    pub collect: Collect,
    pub members: Vec<MemberRead>,
    pub confirms: Option<Index>,
}

/// A chain's GC windows in ms: `CRUFT_KEEP_MS`, `REF_LOG_KEEP_MS` (`RESTORE_WINDOW`), `crate::sweep::CONSUMED_KEEP`
/// and `GC_EVERY_MS` unless a `GcEvent::Windows` set the core `gc_windows` row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Windows {
    pub cruft_keep_ms: u64,
    pub ref_log_keep_ms: u64,
    pub consumed_keep_ms: u64,
    pub every_ms: u64,
}

impl Default for Windows {
    fn default() -> Windows {
        Windows::DEFAULT
    }
}

impl Windows {
    pub const DEFAULT: Windows = Windows {
        cruft_keep_ms: CRUFT_KEEP_MS,
        ref_log_keep_ms: REF_LOG_KEEP_MS,
        consumed_keep_ms: crate::sweep::CONSUMED_KEEP,
        every_ms: GC_EVERY_MS,
    };

    /// Each window is above 0 and at most its constant.
    pub fn check(&self) -> Result<(), Box<str>> {
        let d = Windows::DEFAULT;
        let each = [
            ("cruft_keep_ms", self.cruft_keep_ms, d.cruft_keep_ms),
            ("ref_log_keep_ms", self.ref_log_keep_ms, d.ref_log_keep_ms),
            ("consumed_keep_ms", self.consumed_keep_ms, d.consumed_keep_ms),
            ("every_ms", self.every_ms, d.every_ms),
        ];
        match each.into_iter().find(|(_, v, max)| *v == 0 || v > max) {
            Some((name, v, max)) => {
                Err(format!("GC window {name} is {v}: it must be above 0 and at most {max}").into())
            }
            None => Ok(()),
        }
    }
}

/// The chain's windows: the `gc_windows` row, or the constants. A product install never holds the row (`Windows`).
pub fn windows(core: &(impl Read + ?Sized)) -> Windows {
    get_rec(core, "gc_windows", &[]).unwrap_or(Windows::DEFAULT)
}

/// One GC run's result. `consumed` are the chain's live packs the run read, which `live` and `cruft` replace; `cruft`
/// is `None` when nothing was unreachable. `expire` lists earlier cruft generations, by the index of the `Collect`
/// that wrote them, whose objects this run left out because they stayed unreachable for `CRUFT_KEEP_MS`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collect {
    pub read_at: Index,
    /// The fold's `gc_moves` at `read_at`: how many ref moves the chain had applied since `Start`.
    pub moves: u64,
    pub consumed: Vec<PackId>,
    pub live: PackRef,
    pub cruft: Option<PackRef>,
    pub expire: Vec<Index>,
}

/// The core `gc_start` row: when GC started on this chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcStart {
    pub index: Index,
    pub at: Timestamp,
}

/// One cruft generation, keyed by the index of the `Collect` that wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CruftRow {
    pub at: Timestamp,
    pub pack: PackRef,
}

pub fn start(core: &(impl Read + ?Sized)) -> Option<GcStart> {
    get_rec(core, "gc_start", &[])
}

/// The ref moves applied since `Start`, which a `Collect` names to prove no ref moved after its read.
pub fn moves(core: &(impl Read + ?Sized)) -> u64 {
    get_rec(core, "gc_moves", &[]).unwrap_or(0)
}

/// The packs the last `Collect` placed (`live` and its cruft generations): with the packs pushed or promoted since,
/// GC's next read. Empty before the first `Collect`.
pub fn cruft(core: &(impl Read + ?Sized)) -> Vec<(Index, CruftRow)> {
    core.scan("gc_cruft", &[], usize::MAX)
        .into_iter()
        .filter_map(|(k, row)| match (k.first(), row.first()) {
            (Some(Val::Int(i)), Some(Val::Blob(b))) => Some((Index(*i as u64), postcard::from_bytes(b).ok()?)),
            _ => None,
        })
        .collect()
}

/// Every value `name` held before a move inside the kept window, newest first, as `(replaced at, old value)`.
pub fn ref_log(core: &(impl Read + ?Sized), name: &RefName) -> Vec<(Index, Option<ObjectId>)> {
    let mut v: Vec<(Index, Option<ObjectId>)> = core
        .prefix("ref_log", &[ref_key(name)])
        .into_iter()
        .filter_map(|(k, row)| match (k.get(1), row.first()) {
            (Some(Val::Int(i)), Some(Val::Blob(b))) => Some((Index(*i as u64), postcard::from_bytes(b).ok()?)),
            _ => None,
        })
        .collect();
    v.reverse();
    v
}

/// The newest index `ref_log` pruned for `name`, 0 when none: a restore to an index at or below it cannot know the
/// ref's value and refuses.
pub fn ref_log_pruned(core: &(impl Read + ?Sized), name: &RefName) -> Index {
    get_rec(core, "ref_log_pruned", &[ref_key(name)]).unwrap_or_default()
}

/// Every object id `ref_log` holds: with the `ref` table, GC's roots.
pub fn ref_log_roots(core: &(impl Read + ?Sized)) -> Vec<ObjectId> {
    let mut out: Vec<ObjectId> = core
        .scan("ref_log", &[], usize::MAX)
        .into_iter()
        .filter_map(|(_, row)| match row.first() {
            Some(Val::Blob(b)) => postcard::from_bytes::<Option<ObjectId>>(b).ok().flatten(),
            _ => None,
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The index of the entry being applied. `Tiered::write` takes the entry's time only, and the tier's writer stamps
/// every row it puts with the entry's index (`Rows::written`), so this reads it back from the `gc_index` row. A
/// `decide` scratch view keeps no index and reads 0; no command decides against a GC row of its own entry.
fn entry_index(w: &mut dyn Rows) -> Index {
    w.put("gc_index", Vec::new(), Vec::new());
    w.written("gc_index", &[]).unwrap_or_default()
}

/// A ref move, as `apply` writes it, after `Start`: the value it replaced into `ref_log` under the entry's index, its
/// prune row, and one more move. Before `Start` it writes nothing, so committed history folds as before.
pub fn log_move(w: &mut dyn Rows, at: Timestamp, name: &RefName, old: Option<ObjectId>) {
    if start(w).is_none() {
        return;
    }
    let index = entry_index(w);
    put_rec(w, "ref_log", vec![ref_key(name), int(index.0 as i64)], &old);
    w.put("ref_log_at", vec![int(at.0 as i64), int(index.0 as i64), ref_key(name)], vec![ref_key(name)]);
    let n = moves(w) + 1;
    put_rec(w, "gc_moves", Vec::new(), &n);
}

/// `on_entry`'s prune, after `Start`: every `ref_log` value replaced `REF_LOG_KEEP_MS` or more before `at`, oldest
/// first by its `ref_log_at` row, and each pruned ref's watermark.
pub fn prune(w: &mut dyn Rows, at: Timestamp) {
    if start(w).is_none() {
        return;
    }
    let keep = windows(w).ref_log_keep_ms;
    let cutoff = at.0.saturating_sub(keep);
    loop {
        let batch = w.scan("ref_log_at", &[], 256);
        let mut any = false;
        for (k, row) in &batch {
            let (Some(Val::Int(t)), Some(Val::Int(i)), Some(Val::Blob(name))) = (k.first(), k.get(1), row.first())
            else {
                panic!("ref_log_at row");
            };
            if *t as u64 > cutoff || at.0 < keep {
                return;
            }
            any = true;
            w.delete("ref_log", &[Val::Blob(name.clone()), Val::Int(*i)]);
            w.put(
                "ref_log_pruned",
                vec![Val::Blob(name.clone())],
                vec![Val::Blob(postcard::to_allocvec(&Index(*i as u64)).expect("an index encodes").into())],
            );
            w.delete("ref_log_at", k);
        }
        if !any || batch.len() < 256 {
            return;
        }
    }
}

/// The newest index `ref_log` pruned on any ref, 0 when none.
pub fn pruned(core: &(impl Read + ?Sized)) -> Index {
    core.scan("ref_log_pruned", &[], usize::MAX)
        .into_iter()
        .filter_map(|(_, row)| match row.first() {
            Some(Val::Blob(b)) => postcard::from_bytes::<Index>(b).ok(),
            _ => None,
        })
        .max()
        .unwrap_or_default()
}

/// What one `GcEvent` in an entry of `format` writes to the core tier at time `at`. A `Collect` writes its `gc_runs`
/// row only from `REPO_FORMAT_GC_GUARD`, so a 32.45 `Collect` folds as 32.45 wrote it.
pub fn write(w: &mut dyn Rows, ev: &GcEvent, at: Timestamp, format: Format) {
    let index = entry_index(w);
    match ev {
        GcEvent::Start => {
            if start(w).is_none() {
                put_rec(w, "gc_start", Vec::new(), &GcStart { index, at });
            }
        }
        GcEvent::Seen { root } => {
            if root_seen(w).is_none_or(|(r, _)| *root > r) {
                put_rec(w, "gc_root_seen", Vec::new(), &(*root, index));
            }
        }
        GcEvent::Network(n) => {
            write_collect(w, &n.collect, index, at, format);
            // The run's `gc_runs` row keeps its stored form; what only a network run has goes in its own row, which
            // the sweeper reads for the members' packs (`GcRead::network`). It lives as long as the run's row.
            let row = NetworkRun {
                expired: !n.collect.expire.is_empty(),
                confirms: n.confirms,
                members: n.members.iter().map(|m| (m.repo, m.consumed.clone())).collect(),
            };
            put_rec(w, "gc_network", vec![int(index.0 as i64)], &row);
            for (k, _) in w.scan("gc_network", &[], usize::MAX) {
                if matches!(k.first(), Some(Val::Int(i)) if w.get("gc_runs", &[Val::Int(*i)]).is_none()) {
                    w.delete("gc_network", &k);
                }
            }
            if let Some(e) = n.confirms {
                put_rec(w, "gc_confirmed", Vec::new(), &e);
            }
            if !n.collect.expire.is_empty() {
                put_rec(w, "gc_net_expired", Vec::new(), &index);
            }
        }
        GcEvent::Collect(c) => write_collect(w, c, index, at, format),
        GcEvent::Windows(x) => put_rec(w, "gc_windows", Vec::new(), x),
    }
}

fn write_collect(w: &mut dyn Rows, c: &Collect, index: Index, at: Timestamp, format: Format) {
    {
        {
            for i in &c.expire {
                w.delete("gc_cruft", &[int(i.0 as i64)]);
            }
            if let Some(p) = &c.cruft {
                put_rec(w, "gc_cruft", vec![int(index.0 as i64)], &CruftRow { at, pack: p.clone() });
            }
            for id in &c.consumed {
                w.put("gc_gone", vec![Val::Text(id.to_string().into())], Vec::new());
            }
            if !c.expire.is_empty() {
                put_rec(w, "gc_expired", Vec::new(), &index);
            }
            put_rec(w, "gc_live", Vec::new(), &c.live);
            put_rec(w, "gc_last", Vec::new(), &(index, at));
            if format < REPO_FORMAT_GC_GUARD {
                return;
            }
            let keep: Vec<PackId> = std::iter::once(&c.live)
                .chain(cruft(w).iter().map(|(_, r)| &r.pack))
                .filter_map(PackRef::stored_id)
                .collect();
            let covered = get_rec::<crate::pack::Promoted>(w, "promoted", &[]).map_or(Index(0), |p| p.to);
            let run = GcRun {
                index,
                at,
                read_at: c.read_at,
                moves: c.moves,
                pruned: pruned(w),
                covered,
                keep,
                consumed: c.consumed.clone(),
            };
            put_rec(w, "gc_runs", vec![int(index.0 as i64)], &run);
            // A run's deletions are due `consumed_keep_ms` after it; one `RUNS_KEPT` times that old is dropped, so a
            // sweeper or shard that lags longer leaves its packs in the buckets, never deletes early.
            let horizon = windows(w).consumed_keep_ms.saturating_mul(RUNS_KEPT);
            for r in runs(w).into_iter().filter(|r| r.index != index && at.0 >= r.at.0.saturating_add(horizon)) {
                w.delete("gc_runs", &[int(r.index.0 as i64)]);
            }
        }
    }
}

/// The last `Collect`'s live pack, and that run's index and time.
pub fn last(core: &(impl Read + ?Sized)) -> Option<(PackRef, Index, Timestamp)> {
    let live: PackRef = get_rec(core, "gc_live", &[])?;
    let (i, t): (Index, Timestamp) = get_rec(core, "gc_last", &[])?;
    Some((live, i, t))
}

/// One committed `Collect` as the sweeper and a rehydrate read it (`gc_runs`): its index and time, the index its roots
/// were read at, and the stored packs the set held after it (its live pack and every kept cruft generation). Every
/// pack of the chain whose `Committed` marker is at or below `read_at` and not in `keep` is in none of the run's
/// packs' stead: the run read it, or the promotion the run consumed covered it, since a GC run promotes until no pack
/// is left above the last promotion (`crate::log_archive`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcRun {
    pub index: Index,
    pub at: Timestamp,
    pub read_at: Index,
    /// The run's `Collect::moves`, and the newest `ref_log` index pruned on any ref when it applied: the plan skips a
    /// run that would read the same roots over the same packs (`plan`).
    pub moves: u64,
    pub pruned: Index,
    /// The last promotion's `to` when the run committed: every stored pack a push named at or below it is in a
    /// promotion, and so in the run's packs or in a promotion it left in the set.
    pub covered: Index,
    pub keep: Vec<PackId>,
    pub consumed: Vec<PackId>,
}

/// What a network run adds to its `gc_runs` row (`gc_network`, keyed by the run's index): whether it expired
/// anything, the run it confirms, and each member's consumed packs, which leave the network's set through it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRun {
    pub expired: bool,
    pub confirms: Option<Index>,
    pub members: Vec<(graftyard_types::RepoId, Vec<PackId>)>,
}

/// The network runs whose `gc_runs` rows are kept, oldest first, by index.
pub fn network_runs(core: &(impl Read + ?Sized)) -> Vec<(Index, NetworkRun)> {
    core.scan("gc_network", &[], usize::MAX)
        .into_iter()
        .filter_map(|(k, row)| match (k.first(), row.first()) {
            (Some(Val::Int(i)), Some(Val::Blob(b))) => Some((Index(*i as u64), postcard::from_bytes(b).ok()?)),
            _ => None,
        })
        .collect()
}

/// The newest expiring network run a later network run confirmed (`NetworkCollect::confirms`).
pub fn confirmed(core: &(impl Read + ?Sized)) -> Option<Index> {
    get_rec(core, "gc_confirmed", &[])
}

/// The root's newest expiring network run (`GcEvent::Network` with an `expire`): what a fork's push must have walked
/// past (`fork_guard`). Never pruned, and never set by a single-chain `Collect`, so a root that expired objects before
/// it had forks guards no fork push with it.
pub fn net_expired(core: &(impl Read + ?Sized)) -> Option<Index> {
    get_rec(core, "gc_net_expired", &[])
}

/// A member chain's newest `Seen`: the root's newest expiring network run it read (`net_expired`) and the index of
/// the entry that first recorded it.
pub fn root_seen(core: &(impl Read + ?Sized)) -> Option<(Index, Index)> {
    get_rec(core, "gc_root_seen", &[])
}

/// A `gc_runs` row is kept this many `consumed_keep_ms` after its run [guess].
pub const RUNS_KEPT: u64 = 4;

/// The kept runs, oldest first.
pub fn runs(core: &(impl Read + ?Sized)) -> Vec<GcRun> {
    core.scan("gc_runs", &[], usize::MAX)
        .into_iter()
        .filter_map(|(_, row)| match row.first() {
            Some(Val::Blob(b)) => postcard::from_bytes(b).ok(),
            _ => None,
        })
        .collect()
}

/// What a shard and the sweeper read of a chain's GC (`ChainLog::gc`, the fold's `ranges` read): the kept runs, the
/// packs the set holds now (the last run's live pack and kept cruft, which a rehydrate loads first), and the windows.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcRead {
    pub runs: Vec<GcRun>,
    pub keep: Vec<PackRef>,
    pub windows: Windows,
    /// The newest `Collect` that expired a generation (`expired_at`).
    #[serde(default)]
    pub expired: Option<Index>,
    /// F229: the kept network runs (`network_runs`) and the newest expiring one a later run confirmed (`confirmed`).
    /// Empty on every chain but a root that ran network GC.
    #[serde(default)]
    pub network: Vec<(Index, NetworkRun)>,
    #[serde(default)]
    pub confirmed: Option<Index>,
}

/// `None` before the first `Collect`.
pub fn read(core: &(impl Read + ?Sized)) -> Option<GcRead> {
    let rs = runs(core);
    rs.last()?;
    let (live, _, _) = last(core)?;
    let keep = std::iter::once(live).chain(cruft(core).into_iter().map(|(_, r)| r.pack)).collect();
    Some(GcRead {
        runs: rs,
        keep,
        windows: windows(core),
        expired: expired_at(core),
        network: network_runs(core),
        confirmed: confirmed(core),
    })
}

impl GcRead {
    /// The kept runs that replaced pack `id` of this chain, whose `Committed` marker names entry `marked`: one that
    /// consumed it, or covered it (marked at or below the run's `covered`) without keeping it, while the set does not
    /// keep it now. Its objects are in that run's packs or in the packs a later run kept, less those a run expired.
    fn replacing(&self, id: PackId, marked: Index) -> impl Iterator<Item = &GcRun> {
        let kept = self.keep.iter().any(|p| p.stored_id() == Some(id));
        self.runs
            .iter()
            .filter(move |r| !kept && (r.consumed.contains(&id) || (marked <= r.covered && !r.keep.contains(&id))))
    }

    /// Whether a rehydrate that loads every `keep` pack leaves pack `id` out (`crate::catchup`).
    pub fn replaced(&self, id: PackId, marked: Index) -> bool {
        self.replacing(id, marked).next().is_some()
    }

    /// Whether the sweeper may delete pack `id` at `now`: a run that replaced it is `consumed_keep_ms` old. No shard
    /// reads it by then: a disk behind that run rehydrates from `keep` from half the window on (`rehydrates`). A
    /// network run that expired anything replaces nothing until a later network run confirms it (`held`).
    pub fn deletable(&self, id: PackId, marked: Index, now: Timestamp) -> bool {
        let keep_ms = self.windows.consumed_keep_ms;
        self.replacing(id, marked).any(|r| !self.held(r.index) && now.0 >= r.at.0.saturating_add(keep_ms))
    }

    /// F229: whether the network run at `run` expired anything and no later network run has confirmed it yet: its
    /// consumed packs stay, since a fork push decided on a root read from before it may still commit and reach an
    /// object it dropped (`network-gc`). They are the ingest's rescue source (`rescue`).
    pub fn held(&self, run: Index) -> bool {
        self.network.iter().any(|(i, r)| *i == run && r.expired) && self.confirmed.is_none_or(|c| c < run)
    }

    /// The network run of this root that consumed member pack `id`, if a kept one did.
    fn member_run(&self, id: PackId) -> Option<Index> {
        self.network.iter().find(|(_, r)| r.members.iter().any(|(_, ps)| ps.contains(&id))).map(|(i, _)| *i)
    }

    /// Whether a member chain's pack `id` is one a kept network run of this root consumed: a rehydrate that loads the
    /// root's `keep` leaves it out, as it leaves the root's own replaced packs.
    pub fn member_replaced(&self, id: PackId) -> bool {
        self.member_run(id).is_some()
    }

    /// Whether the sweeper may delete member pack `id` at `now`: as `deletable`, by the run that consumed it.
    pub fn member_deletable(&self, id: PackId, now: Timestamp) -> bool {
        let Some(i) = self.member_run(id) else { return false };
        let keep_ms = self.windows.consumed_keep_ms;
        !self.held(i) && self.runs.iter().any(|r| r.index == i && now.0 >= r.at.0.saturating_add(keep_ms))
    }

    /// The stored packs an ingest of a committed entry may complete a thin pack from (`index-pack --fix-thin`, never
    /// a validate): every pack an unconfirmed expiring network run consumed, while one is held, then the packs the set
    /// keeps now, the confirming run's live pack among them (`network-gc`, the lead's amendments of 2026-12-04). A
    /// committed push that reaches an object makes it live, so it belongs on the disk; a base in neither is a defect,
    /// which the shard pages.
    pub fn rescue(&self) -> Vec<PackId> {
        let held: Vec<Index> = self.network.iter().map(|(i, _)| *i).filter(|i| self.held(*i)).collect();
        let mut out: Vec<PackId> = self
            .runs
            .iter()
            .filter(|r| held.contains(&r.index))
            .flat_map(|r| r.consumed.iter().copied())
            .chain(
                self.network
                    .iter()
                    .filter(|(i, _)| held.contains(i))
                    .flat_map(|(_, r)| r.members.iter().flat_map(|(_, ps)| ps.iter().copied()).collect::<Vec<_>>()),
            )
            .chain(self.keep.iter().filter_map(PackRef::stored_id))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// The time of the newest expiring `Collect`, while its `gc_runs` row is kept: a derived cache entry the network's
    /// buckets hold from before it may carry an object it expired (`answers_cut`, F290).
    pub fn expired_run_at(&self) -> Option<Timestamp> {
        let e = self.expired?;
        self.runs.iter().find(|r| r.index == e).map(|r| r.at)
    }

    /// When the newest expiring `Collect`'s replaced packs may go, its time plus `consumed_keep_ms`, while its
    /// `gc_runs` row is kept: from then no derived object built before it may serve, since it may hold an object the
    /// run expired. The builder drops a composed-miss chain built before it (`crate::compose::builder_step`, F313).
    pub fn expired_cut(&self) -> Option<Timestamp> {
        Some(Timestamp(self.expired_run_at()?.0.saturating_add(self.windows.consumed_keep_ms)))
    }

    /// The upload time before which the sweeper deletes the network's derived answers (`R2Key::answer_prefixes`: the
    /// clone cache, the archive cache and the composed-miss chain) at `now`, unless the network's `R2Key::AnswersCut`
    /// record says this run's cut was purged (F290, F313). An entry built while the newest expiring `Collect`'s
    /// objects were still kept may hold one it expired, and BF-84's unpinned clone was served the expired blob from
    /// one after every pack holding it was gone. While the run's row is kept the cut is `expired_cut`, so an object
    /// leaves the caches in the sweep it leaves the packs, never inside its window; an entry built after it is clean,
    /// since the leader's keep-warm catches up every running shard once the `Collect` applies, a disk behind it
    /// rehydrates (`rehydrates`), and the builder drops a chain built before it. Once the row is gone the run's time
    /// is unknown, so the cut is `now`: every derived answer goes once, and the record then covers the run. `None`
    /// before the cut and for a chain whose runs expired nothing. No upper bound: GC-on's sweep reached the network 42
    /// minutes after the cut, past the earlier window of `RUNS_KEPT - 1` keeps, and its cached answers stayed.
    pub fn answers_cut(&self, now: Timestamp) -> Option<Timestamp> {
        self.expired?;
        match self.expired_cut() {
            Some(cut) => (now >= cut).then_some(cut),
            None => Some(now),
        }
    }

    /// Whether a disk whose cursor on the chain is `cursor` rehydrates rather than catch up to `applied` at `now`
    /// (`crate::catchup`): an expiring `Collect` lies past the cursor, so the disk would keep the objects it expired
    /// and validate a push against them, or a run past the cursor is half `consumed_keep_ms` old, so the entries after
    /// the cursor may name packs the sweeper deletes before the catch-up reads them.
    pub fn rehydrates(&self, cursor: Index, applied: Index, now: Timestamp) -> bool {
        let half = self.windows.consumed_keep_ms / 2;
        self.expired.is_some_and(|e| cursor < e && e <= applied)
            || self.runs.iter().any(|r| cursor < r.index && now.0 >= r.at.0.saturating_add(half))
    }
}

/// Whether an earlier `Collect` consumed `id`: it is no longer in the pack set.
pub fn gone(core: &(impl Read + ?Sized), id: PackId) -> bool {
    core.get("gc_gone", &[Val::Text(id.to_string().into())]).is_some()
}

/// The newest `Collect` that expired a generation: the index a push's `walked` must reach (`Push::walked`). `None`
/// while no run has expired anything.
pub fn expired_at(core: &(impl Read + ?Sized)) -> Option<Index> {
    get_rec(core, "gc_expired", &[])
}

/// `verify`'s rule for a `GcEvent` at time `at`. `packs` is the chain's stored pack set the run may consume: its
/// promotions no roll consumed, its rolls' produced packs and the last `Collect`'s live pack, minus every pack an
/// earlier `Collect` consumed (`RepoFold::gc_packs`).
/// `format` is the entry's (`Scratch::set_format`), `None` where no entry is known yet: a `Windows` needs
/// `REPO_FORMAT_GC_GUARD`, since a release that reads only 32.45 cannot decode it.
pub fn check(
    core: &(impl Read + ?Sized),
    ev: &GcEvent,
    at: Timestamp,
    format: Option<Format>,
    packs: &[PackId],
) -> Result<(), Box<str>> {
    let c = match ev {
        GcEvent::Start => return Ok(()),
        GcEvent::Windows(x) => {
            if format.is_none_or(|f| f < REPO_FORMAT_GC_GUARD) {
                return Err(format!("GC windows need format {REPO_FORMAT_GC_GUARD:?}, the entry is {format:?}").into());
            }
            return x.check();
        }
        GcEvent::Seen { .. } => return network_format(format),
        GcEvent::Network(n) => {
            network_format(format)?;
            // The root checks what its own fold holds: its own part as any `Collect`, and that a run it confirms is a
            // kept expiring network run not yet confirmed. The members' parts are what `GcCmd::Collect`'s `decide`
            // checked against the members' folds, read once through `fresh`, as every `deps` rule is.
            if let Some(e) = n.confirms {
                let runs = network_runs(core);
                if !runs.iter().any(|(i, r)| *i == e && r.expired) {
                    return Err(format!("no kept expiring network run at {e:?} to confirm").into());
                }
                if confirmed(core).is_some_and(|c| c >= e) {
                    return Err(format!("network run {e:?} is already confirmed").into());
                }
            }
            &n.collect
        }
        GcEvent::Collect(c) => c,
    };
    let Some(s) = start(core) else { return Err("GC has not started on this chain".into()) };
    let win = windows(core);
    if c.read_at < s.index {
        return Err(format!("the run read its roots at {:?}, before GC started at {:?}", c.read_at, s.index).into());
    }
    if c.moves != moves(core) {
        return Err(format!(
            "a ref moved after the run read its roots: it read {} moves, the chain has {}",
            c.moves,
            moves(core)
        )
        .into());
    }
    if !matches!(c.live, PackRef::Stored { .. })
        || c.cruft.as_ref().is_some_and(|p| !matches!(p, PackRef::Stored { .. }))
    {
        return Err("GC's packs are always stored".into());
    }
    if let Some(id) = c.consumed.iter().find(|id| !packs.contains(id)) {
        return Err(format!("pack {id} is not in the chain's pack set").into());
    }
    let gens = cruft(core);
    // A cruft generation leaves the pack set only by expiring: consumed without `expire`, its objects would lose their
    // time and be re-packed younger; expired without being consumed, its pack would stay read with no row.
    for (i, row) in &gens {
        let consumed = row.pack.stored_id().is_some_and(|id| c.consumed.contains(&id));
        if consumed != c.expire.contains(i) {
            return Err(format!("cruft generation {i:?} must be consumed exactly when it expires").into());
        }
    }
    for i in &c.expire {
        let Some((_, row)) = gens.iter().find(|(g, _)| g == i) else {
            return Err(format!("no cruft generation at {i:?}").into());
        };
        if at.0 < row.at.0.saturating_add(win.cruft_keep_ms) {
            return Err(format!("cruft generation {i:?} is not {} ms old", win.cruft_keep_ms).into());
        }
        if at.0 < s.at.0.saturating_add(win.ref_log_keep_ms) {
            return Err("no cruft expires before GC has kept ref_log for RESTORE_WINDOW".into());
        }
    }
    Ok(())
}

fn network_format(format: Option<Format>) -> Result<(), Box<str>> {
    if format.is_none_or(|f| f < REPO_FORMAT_GC_NETWORK) {
        return Err(format!("network GC needs format {REPO_FORMAT_GC_NETWORK:?}, the entry is {format:?}").into());
    }
    Ok(())
}

/// How often the leader's GC runs on one chain [guess: daily, as `tests/m0/results/m0-wp8.md` ran it].
pub const GC_EVERY_MS: u64 = 86_400_000;

/// What the next GC run on a chain may do (`plan`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing yet: GC has not started, or the last run is younger than `GC_EVERY_MS`.
    Wait,
    /// Record `GcEvent::Start`: the site turned GC on and this chain has no `gc_start` row.
    Start,
    /// Run: read the roots and the pack set, repack, and expire these generations.
    Run { expire: Vec<Index> },
}

/// The leader's plan at `now` for a chain whose fold is `core`. `enabled` is the site's switch (`GRAFTYARD_GC`).
/// `members` is how many member chains the chain's network has; a network with more than one keeps every cruft
/// generation, because its forks' packs are thin against the root's objects and no cross-chain guard exists yet (F229).
/// `expiry` is whether this release may expire objects at all: only once `REPO_FORMAT_GC`'s push guard is enabled
/// (`Push::walked`), so a thin push validated on a stale disk is refused rather than committed.
pub fn plan(core: &(impl Read + ?Sized), now: Timestamp, enabled: bool, members: usize, expiry: bool) -> Plan {
    if !enabled {
        return Plan::Wait;
    }
    let Some(s) = start(core) else { return Plan::Start };
    let win = windows(core);
    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(win.every_ms)) {
        return Plan::Wait;
    }
    let may_expire = expiry && members == 1 && now.0 >= s.at.0.saturating_add(win.ref_log_keep_ms);
    let expire: Vec<Index> = if may_expire {
        let keep = win.cruft_keep_ms;
        cruft(core).into_iter().filter(|(_, r)| now.0 >= r.at.0.saturating_add(keep)).map(|(i, _)| i).collect()
    } else {
        Vec::new()
    };
    // The same roots over the same packs would write the same live pack again: a quiet chain is not repacked daily.
    let same = runs(core).last().is_some_and(|r| {
        r.moves == moves(core)
            && r.pruned == pruned(core)
            && crate::repo::gc_packs(core).iter().all(|p| r.keep.contains(p))
    });
    if same && expire.is_empty() {
        return Plan::Wait;
    }
    Plan::Run { expire }
}

/// A blob the repository no longer names (no `lfs_object` row and no release asset holds its oid) is deleted from the
/// buckets only `RESTORE_WINDOW` after the sweeper first found it unreferenced (`first_unreferenced`), and never while
/// a reference returns: the sweeper drops its row when it is named again (`design/DESIGN.md`, Failure modes, pack
/// buckets; M2-WP4's "not yet").
/// `keep_ms` is the repository's `windows(..).ref_log_keep_ms`.
pub fn blob_deletable(first_unreferenced: Timestamp, now: Timestamp, referenced: bool, keep_ms: u64) -> bool {
    !referenced && now.0 >= first_unreferenced.0.saturating_add(keep_ms)
}

/// The blob oids among `oids` that the repository's metadata tier still names: an `lfs_object` row, a release
/// asset's `BlobRef`, or an imported attachment's `attachment` row (F254) (`blob_sweep`'s `referenced`).
pub fn blobs_named(meta: &(impl Read + ?Sized), oids: &[graftyard_types::Digest]) -> Vec<graftyard_types::Digest> {
    let assets: std::collections::BTreeSet<graftyard_types::Digest> = meta
        .scan("asset", &[], usize::MAX)
        .into_iter()
        .filter_map(|(_, row)| match row.first() {
            Some(Val::Blob(b)) => postcard::from_bytes::<crate::tiers::AssetRow>(b).ok().map(|a| a.rec.blob.oid),
            _ => None,
        })
        .collect();
    oids.iter()
        .filter(|o| {
            assets.contains(o)
                || meta.get("lfs_object", &[crate::tiers::lfs_key(o)]).is_some()
                || !meta.prefix("attachment", &[crate::tiers::lfs_key(o)]).is_empty()
        })
        .copied()
        .collect()
}

/// One repository's blob sweep (`blob_deletable`): each marked blob no row names gets a first-unreferenced time, a
/// named one loses it, and one unreferenced for `keep_ms` is deleted with its markers from every bucket. An unmarked
/// blob (an upload whose command never committed) is left alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlobSweep {
    /// Keys to delete, per site: each blob's object and its marker.
    pub deletes: Vec<(graftyard_types::SiteId, String)>,
    /// First-unreferenced times to store, and rows to drop (named again, or deleted).
    pub first: Vec<(graftyard_types::Digest, Timestamp)>,
    pub drop: Vec<graftyard_types::Digest>,
}

/// One repository's blobs in the buckets, by oid: each site's blob key and marker key that its listing holds.
pub type BlobsHeld =
    std::collections::BTreeMap<graftyard_types::Digest, Vec<(graftyard_types::SiteId, Option<String>, Option<String>)>>;

/// `held`: every bucket's listing of the repository's blobs and blob markers. `referenced`: the oids `blobs_named`
/// answered. `first`: the stored first-unreferenced times.
pub fn blob_sweep(
    held: &BlobsHeld,
    referenced: &std::collections::BTreeSet<graftyard_types::Digest>,
    first: &std::collections::BTreeMap<graftyard_types::Digest, Timestamp>,
    now: Timestamp,
    keep_ms: u64,
) -> BlobSweep {
    let mut out = BlobSweep::default();
    for (oid, at) in held {
        let marked = at.iter().any(|(_, _, m)| m.is_some());
        if referenced.contains(oid) || !marked {
            if first.contains_key(oid) {
                out.drop.push(*oid);
            }
            continue;
        }
        let Some(since) = first.get(oid) else {
            out.first.push((*oid, now));
            continue;
        };
        if blob_deletable(*since, now, false, keep_ms) {
            for (site, blob, marker) in at {
                out.deletes.extend(blob.iter().chain(marker).map(|k| (*site, k.clone())));
            }
            out.drop.push(*oid);
        }
    }
    // A stored time whose blob no bucket lists any more is dropped.
    out.drop.extend(first.keys().filter(|o| !held.contains_key(o)).copied());
    out
}

/// One GC run's request to the shard and its `Collect`, read from the fold at `read_at` (`plan`'s `Run`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunInputs {
    pub read_at: Index,
    pub moves: u64,
    /// The `ref` values and every `ref_log` value: what the live pack holds.
    pub roots: Vec<ObjectId>,
    /// The kept cruft generations' checksums, whose objects keep their age, and the expiring ones', whose objects go.
    pub gens: Vec<graftyard_types::Digest>,
    pub drops: Vec<graftyard_types::Digest>,
    /// The chain's stored pack set (`crate::repo::gc_packs`) less the kept generations.
    pub consumed: Vec<PackId>,
    pub expire: Vec<Index>,
}

impl RunInputs {
    /// `read_at` is the fold's applied index and `refs` its ref values.
    pub fn read(
        core: &(impl Read + ?Sized),
        read_at: Index,
        refs: impl IntoIterator<Item = ObjectId>,
        expire: Vec<Index>,
    ) -> RunInputs {
        let mut roots: Vec<ObjectId> = refs.into_iter().chain(ref_log_roots(core)).collect();
        roots.sort();
        roots.dedup();
        let (mut gens, mut drops, mut kept) = (Vec::new(), Vec::new(), Vec::new());
        for (i, row) in cruft(core) {
            let PackRef::Stored { id, checksum, .. } = row.pack else { continue };
            if expire.contains(&i) {
                drops.push(checksum);
            } else {
                gens.push(checksum);
                kept.push(id);
            }
        }
        let consumed = crate::repo::gc_packs(core).into_iter().filter(|p| !kept.contains(p)).collect();
        RunInputs { read_at, moves: moves(core), roots, gens, drops, consumed, expire }
    }

    /// The container's `/gc` body (`containers/git/server/gc.go`): `root`, `gen` and `drop` lines.
    pub fn shard_body(&self) -> String {
        let mut out = String::new();
        for r in &self.roots {
            out.push_str(&format!("root {}\n", r.hex()));
        }
        for g in &self.gens {
            out.push_str(&format!("gen {}\n", g.hex()));
        }
        for d in &self.drops {
            out.push_str(&format!("drop {}\n", d.hex()));
        }
        out
    }

    /// The `Collect` of the shard's two packs.
    pub fn collect(&self, live: PackRef, cruft: Option<PackRef>) -> GcEvent {
        GcEvent::Collect(Box::new(Collect {
            read_at: self.read_at,
            moves: self.moves,
            consumed: self.consumed.clone(),
            live,
            cruft,
            expire: self.expire.clone(),
        }))
    }
}

/// Whether a site day turned GC on: the site variable `GRAFTYARD_GC` is exactly `1`, set only after `FormatsEnable`
/// enabled `REPO_FORMAT_GC_GUARD` (`decisions/DECISIONS.md`, "`object-gc`").
pub fn enabled(var: Option<&str>) -> bool {
    var == Some("1")
}

// ---- F229: network GC through `deps` (`decisions/DECISIONS.md`, "`network-gc`") ----

/// What a repository chain's dep read answers for network GC beside `BASE_TABLES` (`crate::repo::base_rows`): the
/// chain's `gc_start`, `gc_moves`, its stored pack set (`crate::repo::gc_packs`), its newest `Seen`, its newest
/// expiring network run, and the applied index of the fold read. One row in the dep's `gc_dep` table.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcDep {
    pub applied: Index,
    pub start: Option<GcStart>,
    pub moves: u64,
    pub packs: Vec<PackId>,
    pub root_seen: Option<(Index, Index)>,
    pub net_expired: Option<Index>,
}

impl GcDep {
    pub fn of(core: &dyn graftyard_fold::Store) -> GcDep {
        GcDep {
            applied: graftyard_fold::meta(core).applied,
            start: start(core),
            moves: moves(core),
            packs: crate::repo::gc_packs(core),
            root_seen: root_seen(core),
            net_expired: net_expired(core),
        }
    }

    /// The row in a dep's rows (`crate::repo::base_rows`): table `gc_dep`, key `[]`.
    pub fn read(rows: &(impl Read + ?Sized)) -> Option<GcDep> {
        get_rec(rows, "gc_dep", &[])
    }
}

/// F229's commands on a repository chain, which only a leader of this release sends, from the root's GC step
/// (`crate::log_archive`), once a site day set `GRAFTYARD_GC_EXPIRE_NETWORK`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GcCmd {
    /// On the root: one network run. `network` is the root's network chain's member list as the run read it.
    Collect { run: Box<NetworkCollect>, forks: Vec<graftyard_types::RepoId>, request: graftyard_types::RequestId },
    /// On a member: read the root through `fresh` and record how far (`GcEvent::Seen`). Never refused.
    Seen { root: graftyard_types::RepoId, request: graftyard_types::RequestId },
}

/// Why a `GcCmd` was refused. Wire tags: JSON by name. Add a variant only at the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GcErr {
    /// A chain the command reads was not read: fail closed.
    NotRead(graftyard_types::ChainId),
    /// The network's member list is not the one the run read: a fork was added or left since.
    Members,
    /// A member's ref moves are not the ones the run read (G6's guard, per member).
    Moved(graftyard_types::RepoId),
    /// A member pack the run consumes is no longer in that member's set.
    NotInSet(graftyard_types::RepoId, PackId),
    /// The run expires something while a member's GC has not kept `ref_log` for its window.
    TooYoung(graftyard_types::RepoId),
    /// The confirming run read a member before that member's `Seen` of the expiring run, or the member's `Seen` is
    /// below it: the leader sends `Seen` and plans again.
    NotSeen(graftyard_types::RepoId),
    /// The root's own part, as `check` refuses it.
    Root(Box<str>),
    /// A network run committed on a chain that is not its network's root: only the root runs GC for the network.
    NotRoot,
}

impl graftyard_raft::Record for GcCmd {
    fn encode(&self, out: &mut Vec<u8>) {
        graftyard_fold::canon::write(out, self);
    }
}

impl GcCmd {
    pub fn request(&self) -> graftyard_types::RequestId {
        match self {
            GcCmd::Collect { request, .. } | GcCmd::Seen { request, .. } => *request,
        }
    }

    /// `Collect` reads the network chain and every member it names; `Seen` reads the root.
    pub fn deps(&self, fold: &crate::repo::RepoFold) -> smallvec::SmallVec<[graftyard_types::ChainId; 3]> {
        use graftyard_types::ChainId;
        match self {
            GcCmd::Collect { run, forks, .. } => {
                let network = fold.repo.map(|r| crate::tiers::network(&*fold.core, r));
                let mut d: smallvec::SmallVec<[ChainId; 3]> = network.map(ChainId::Network).into_iter().collect();
                for r in forks.iter().chain(run.members.iter().map(|m| &m.repo)) {
                    if !d.contains(&ChainId::Repo(*r)) {
                        d.push(ChainId::Repo(*r));
                    }
                }
                d
            }
            GcCmd::Seen { root, .. } => smallvec::smallvec![ChainId::Repo(*root)],
        }
    }

    /// Pure over the fold and the `deps` the leader read once through `fresh`.
    pub fn decide(
        &self,
        s: &crate::repo::RepoScratch<'_>,
        deps: &[(graftyard_types::ChainId, graftyard_identity::IdentityDep)],
    ) -> Result<smallvec::SmallVec<[crate::repo::RepoEvent; 4]>, GcErr> {
        use crate::repo::RepoEvent;
        use graftyard_types::ChainId;
        let member = |r: graftyard_types::RepoId| -> Result<GcDep, GcErr> {
            deps.iter()
                .find_map(|(c, d)| match d {
                    graftyard_identity::IdentityDep::Repo(b) if *c == ChainId::Repo(r) && b.repo == r => GcDep::read(b),
                    _ => None,
                })
                .ok_or(GcErr::NotRead(ChainId::Repo(r)))
        };
        match self {
            GcCmd::Seen { root, .. } => {
                let d = member(*root)?;
                // What the root had expired when read: no expiring network run yet records 0, which raises nothing.
                let root = d.net_expired.unwrap_or_default();
                Ok(smallvec::smallvec![RepoEvent::Gc(GcEvent::Seen { root })])
            }
            GcCmd::Collect { run, forks, .. } => {
                let core = s.core();
                let network = s.fold().repo.map(|r| crate::tiers::network(core, r));
                if s.fold().repo.zip(network).is_none_or(|(r, n)| n.root() != r) {
                    return Err(GcErr::NotRoot);
                }
                let listed = network.and_then(|n| {
                    deps.iter().find_map(|(c, d)| match d {
                        graftyard_identity::IdentityDep::Network(f)
                            if *c == ChainId::Network(n) && f.network == Some(n) =>
                        {
                            Some(f.forks.keys().copied().collect::<Vec<_>>())
                        }
                        _ => None,
                    })
                });
                let Some(listed) = listed else {
                    return Err(GcErr::NotRead(ChainId::Network(
                        network.unwrap_or(graftyard_types::NetworkId(graftyard_types::DbId(0))),
                    )));
                };
                let mut named: Vec<_> = run.members.iter().map(|m| m.repo).collect();
                named.sort();
                let (mut want, mut have) = (forks.clone(), listed);
                want.sort();
                have.sort();
                if want != have || named != have {
                    return Err(GcErr::Members);
                }
                let expires = !run.collect.expire.is_empty();
                let win = windows(core);
                for m in &run.members {
                    let d = member(m.repo)?;
                    if d.moves != m.moves {
                        return Err(GcErr::Moved(m.repo));
                    }
                    if let Some(id) = m.consumed.iter().find(|id| !d.packs.contains(id)) {
                        return Err(GcErr::NotInSet(m.repo, *id));
                    }
                    let young = d.start.is_none_or(|st| s.at().0 < st.at.0.saturating_add(win.ref_log_keep_ms));
                    if expires && young {
                        return Err(GcErr::TooYoung(m.repo));
                    }
                    // The confirming run: every member's `Seen` is at or past the run it confirms, and its roots were
                    // read at or after the entry that recorded that `Seen`, so every member entry decided on a root
                    // read below the run committed before the walk read the member (`network-gc`).
                    if let Some(e) = run.confirms {
                        let ok = d.root_seen.is_some_and(|(root, at)| root >= e && m.read_at >= at);
                        if !ok {
                            return Err(GcErr::NotSeen(m.repo));
                        }
                    }
                }
                let ev = GcEvent::Network(run.clone());
                check(core, &ev, s.at(), Some(REPO_FORMAT_GC_NETWORK), &crate::repo::gc_packs(core))
                    .map_err(GcErr::Root)?;
                Ok(smallvec::smallvec![RepoEvent::Gc(ev)])
            }
        }
    }
}

/// The index a fork's push must have walked past (`crate::repo::Push::walked`): the root's newest expiring network
/// `Collect`, as its `Repo(root)` dep read it, or this fork's own `Seen` of the root, whichever is higher. The `Seen`
/// covers a dep read that answered before an earlier entry's (`READ_AHEAD` batches decide in log order but their
/// reads answer in any order): once a `Seen` at or past an expiring run commits on the fork, every later push is held
/// to it, whatever its own dep says. `None` while the root has no expiring run and the fork has no `Seen`.
pub fn fork_guard(core: &(impl Read + ?Sized), root: Option<&GcDep>) -> Option<Index> {
    let seen = root_seen(core).map(|(r, _)| r);
    let expired = root.and_then(|d| d.net_expired);
    match (seen, expired) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// One member chain's part of a network run, read from that member's leader at `read_at`: its roots (`ref` plus
/// `ref_log`), its move count, its stored pack set, and its newest `Seen`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRoots {
    pub repo: graftyard_types::RepoId,
    pub read_at: Index,
    pub moves: u64,
    pub roots: Vec<ObjectId>,
    pub packs: Vec<PackId>,
    pub root_seen: Option<(Index, Index)>,
}

impl MemberRoots {
    /// `refs` are the member fold's ref values at `read_at`, its applied index.
    pub fn read(
        core: &(impl Read + ?Sized),
        repo: graftyard_types::RepoId,
        read_at: Index,
        refs: impl IntoIterator<Item = ObjectId>,
    ) -> MemberRoots {
        let mut roots: Vec<ObjectId> = refs.into_iter().chain(ref_log_roots(core)).collect();
        roots.sort();
        roots.dedup();
        MemberRoots {
            repo,
            read_at,
            moves: moves(core),
            roots,
            packs: crate::repo::gc_packs(core),
            root_seen: root_seen(core),
        }
    }
}

/// What the root's leader does next for its network (`network_step`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkStep {
    /// Send `GcCmd::Seen` to these members first: the run would confirm an expiring run, and their `Seen` is below it
    /// or was recorded after their roots were read.
    Seen(Vec<graftyard_types::RepoId>),
    /// Run: the root's inputs with every member's roots added, the members' reads, and the run it confirms.
    Run { inputs: RunInputs, members: Vec<MemberRead>, confirms: Option<Index> },
}

/// The root's next network step (`network-gc`). An expiring network run not yet confirmed is confirmed by this run,
/// which needs every member's `Seen` at or past it, recorded at or before the member's roots' read; a member short
/// of that gets a `Seen` first. While a run is unconfirmed this run expires nothing more, so one confirmation covers
/// one expiring run. `root` is the root's own `RunInputs` (`RunInputs::read`), `members` each member's read.
pub fn network_step(core: &(impl Read + ?Sized), mut root: RunInputs, members: &[MemberRoots]) -> NetworkStep {
    let done = confirmed(core);
    let confirms =
        network_runs(core).into_iter().filter(|(i, r)| r.expired && done.is_none_or(|c| c < *i)).map(|(i, _)| i).max();
    if let Some(e) = confirms {
        let short: Vec<_> = members
            .iter()
            .filter(|m| !m.root_seen.is_some_and(|(r, at)| r >= e && m.read_at >= at))
            .map(|m| m.repo)
            .collect();
        if !short.is_empty() {
            return NetworkStep::Seen(short);
        }
        // Nothing expires in a confirming run: every generation is kept, and is not consumed (`check`).
        let gens: Vec<PackId> = cruft(core).into_iter().filter_map(|(_, r)| r.pack.stored_id()).collect();
        root.gens.append(&mut root.drops);
        root.expire.clear();
        root.consumed.retain(|p| !gens.contains(p));
    }
    for m in members {
        root.roots.extend(m.roots.iter().copied());
    }
    root.roots.sort();
    root.roots.dedup();
    let reads = members
        .iter()
        .map(|m| MemberRead { repo: m.repo, read_at: m.read_at, moves: m.moves, consumed: m.packs.clone() })
        .collect();
    NetworkStep::Run { inputs: root, members: reads, confirms }
}

impl RunInputs {
    /// A network run's event (`GcEvent::Network`) of the shard's two packs.
    pub fn network(
        &self,
        live: PackRef,
        cruft: Option<PackRef>,
        members: Vec<MemberRead>,
        confirms: Option<Index>,
    ) -> NetworkCollect {
        let GcEvent::Collect(c) = self.collect(live, cruft) else { unreachable!("collect builds a Collect") };
        NetworkCollect { collect: *c, members, confirms }
    }
}
