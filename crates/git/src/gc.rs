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
    let cutoff = at.0.saturating_sub(REF_LOG_KEEP_MS);
    loop {
        let batch = w.scan("ref_log_at", &[], 256);
        let mut any = false;
        for (k, row) in &batch {
            let (Some(Val::Int(t)), Some(Val::Int(i)), Some(Val::Blob(name))) = (k.first(), k.get(1), row.first())
            else {
                panic!("ref_log_at row");
            };
            if *t as u64 > cutoff || at.0 < REF_LOG_KEEP_MS {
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

/// What one `GcEvent` writes to the core tier at time `at`.
pub fn write(w: &mut dyn Rows, ev: &GcEvent, at: Timestamp) {
    let index = entry_index(w);
    match ev {
        GcEvent::Start => {
            if start(w).is_none() {
                put_rec(w, "gc_start", Vec::new(), &GcStart { index, at });
            }
        }
        GcEvent::Collect(c) => {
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
        }
    }
}

/// The last `Collect`'s live pack, and that run's index and time.
pub fn last(core: &(impl Read + ?Sized)) -> Option<(PackRef, Index, Timestamp)> {
    let live: PackRef = get_rec(core, "gc_live", &[])?;
    let (i, t): (Index, Timestamp) = get_rec(core, "gc_last", &[])?;
    Some((live, i, t))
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
pub fn check(core: &(impl Read + ?Sized), ev: &GcEvent, at: Timestamp, packs: &[PackId]) -> Result<(), Box<str>> {
    let GcEvent::Collect(c) = ev else { return Ok(()) };
    let Some(s) = start(core) else { return Err("GC has not started on this chain".into()) };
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
        if at.0 < row.at.0.saturating_add(CRUFT_KEEP_MS) {
            return Err(format!("cruft generation {i:?} is not {CRUFT_KEEP_MS} ms old").into());
        }
        if at.0 < s.at.0.saturating_add(REF_LOG_KEEP_MS) {
            return Err("no cruft expires before GC has kept ref_log for RESTORE_WINDOW".into());
        }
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
    if last(core).is_some_and(|(_, _, at)| now.0 < at.0.saturating_add(GC_EVERY_MS)) {
        return Plan::Wait;
    }
    let may_expire = expiry && members == 1 && now.0 >= s.at.0.saturating_add(REF_LOG_KEEP_MS);
    let expire = if may_expire {
        cruft(core).into_iter().filter(|(_, r)| now.0 >= r.at.0.saturating_add(CRUFT_KEEP_MS)).map(|(i, _)| i).collect()
    } else {
        Vec::new()
    };
    Plan::Run { expire }
}

/// A blob the repository no longer names (no `lfs_object` row and no release asset holds its oid) is deleted from the
/// buckets only `RESTORE_WINDOW` after the sweeper first found it unreferenced (`first_unreferenced`), and never while
/// a reference returns: the sweeper drops its row when it is named again (`design/DESIGN.md`, Failure modes, pack
/// buckets; M2-WP4's "not yet").
pub fn blob_deletable(first_unreferenced: Timestamp, now: Timestamp, referenced: bool) -> bool {
    !referenced && now.0 >= first_unreferenced.0.saturating_add(REF_LOG_KEEP_MS)
}
