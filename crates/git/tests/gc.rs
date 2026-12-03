//! M7-WP12's object GC, its fold half (`graftyard_git::gc`; `decisions/DECISIONS.md`, "`object-gc`"): `ref_log` from
//! `Start` on and never before it, its prune and watermark, and `verify`'s guards on a `Collect`, each run on a fold
//! applied entry by entry as every member and every refold applies committed history.

use graftyard_git::gc::{
    self, CRUFT_KEEP_MS, Collect, GcEvent, REF_LOG_KEEP_MS, REPO_FORMAT_GC, REPO_FORMAT_GC_GUARD, Windows,
};
use graftyard_git::refs::{ObjectId, RefName, RefUpdate};
use graftyard_git::repo::{RepoEvent, RepoFold};
use graftyard_git::{PackId, PackRef, Promoted};
use graftyard_raft::{EntryBody, Fold, Format, LogEntry, PREV_ZERO, Scratch, Term, digest};
use graftyard_types::{AccountId, DbId, Digest, Index, RepoId, RequestId, SiteSet, Timestamp, Ulid};

const DAY: u64 = 86_400_000;

struct Chain {
    fold: RepoFold,
    prev: Digest,
    index: u64,
}

impl Chain {
    fn new() -> Chain {
        Chain { fold: RepoFold::new(RepoId(DbId(7)), AccountId(DbId(1))), prev: PREV_ZERO, index: 0 }
    }

    /// Applies one entry at `at`, as a follower applies a committed one.
    fn apply(&mut self, at: u64, format: Format, events: Vec<RepoEvent>) {
        self.index += 1;
        let tiers = events.iter().fold(graftyard_raft::TierSet::NONE, |t, e| t.union(<RepoFold as Fold>::tiers(e)));
        let e = LogEntry {
            term: Term(2),
            index: Index(self.index),
            prev: self.prev,
            format,
            tiers,
            at: Timestamp(at),
            requests: Default::default(),
            extend: None,
            body: EntryBody::Events(events),
        };
        self.fold.apply_entry(&e);
        self.prev = digest(&e);
    }

    fn push(&mut self, at: u64, name: &RefName, expect: Option<ObjectId>, new: Option<ObjectId>) {
        let u = RefUpdate { name: name.clone(), expect, new };
        let ev = RepoEvent::Refs { push: RequestId(Ulid(u128::from(at))), actor: None, updates: vec![u], pack: None };
        self.apply(at, REPO_FORMAT_GC, vec![ev]);
    }

    fn check(&self, at: u64, ev: GcEvent) -> Result<(), Box<str>> {
        self.check_in(at, REPO_FORMAT_GC, ev)
    }

    /// `verify`'s check of `ev` in an entry of `format`.
    fn check_in(&self, at: u64, format: Format, ev: GcEvent) -> Result<(), Box<str>> {
        let mut s = self.fold.scratch_at(Timestamp(at), graftyard_raft::TierSet::CORE);
        s.set_format(format);
        s.check(&RepoEvent::Gc(ev))
    }
}

fn oid(n: u8) -> ObjectId {
    ObjectId([n; 20])
}

fn main_ref() -> RefName {
    RefName::parse(b"refs/heads/main").unwrap()
}

fn pack(n: u128) -> PackRef {
    PackRef::Stored { id: PackId(Ulid(n)), checksum: Digest([n as u8; 32]), bytes: 100, sites: SiteSet(0b111) }
}

fn collect(read_at: u64, moves: u64, consumed: &[u128], live: u128, cruft: Option<u128>, expire: &[u64]) -> GcEvent {
    GcEvent::Collect(Box::new(Collect {
        read_at: Index(read_at),
        moves,
        consumed: consumed.iter().map(|n| PackId(Ulid(*n))).collect(),
        live: pack(live),
        cruft: cruft.map(pack),
        expire: expire.iter().map(|i| Index(*i)).collect(),
    }))
}

/// Before `Start` a ref move writes no `ref_log` row, so every entry committed before this release folds to the
/// digests its members kept; from `Start` on every move logs the value it replaced, newest first.
#[test]
fn ref_log_records_moves_only_after_start() {
    let mut c = Chain::new();
    let main = main_ref();
    c.push(DAY, &main, None, Some(oid(1)));
    c.push(2 * DAY, &main, Some(oid(1)), Some(oid(2)));
    assert!(gc::ref_log(&*c.fold.core, &main).is_empty(), "no ref_log before Start");
    assert_eq!(gc::moves(&*c.fold.core), 0);

    let mut control = Chain::new();
    control.push(DAY, &main, None, Some(oid(1)));
    control.push(2 * DAY, &main, Some(oid(1)), Some(oid(2)));
    assert_eq!(c.fold, control.fold, "pre-Start history folds as a release without GC folds it");

    c.apply(3 * DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    c.push(4 * DAY, &main, Some(oid(2)), Some(oid(3)));
    c.push(5 * DAY, &main, Some(oid(3)), None);
    assert_eq!(gc::ref_log(&*c.fold.core, &main), vec![(Index(5), Some(oid(3))), (Index(4), Some(oid(2)))]);
    assert_eq!(gc::ref_log_roots(&*c.fold.core), vec![oid(2), oid(3)]);
    assert_eq!(gc::moves(&*c.fold.core), 2);
    // A write of the value the ref already holds is no move: no row and no count, so a `Collect` that read before it
    // still verifies.
    c.push(6 * DAY, &main, None, None);
    assert_eq!(gc::ref_log(&*c.fold.core, &main).len(), 2);
    assert_eq!(gc::moves(&*c.fold.core), 2);
}

/// A value leaves `ref_log` once `REF_LOG_KEEP_MS` has passed since the entry that replaced it, not since it was set,
/// and the ref's watermark names the newest pruned index, so a restore below it refuses (`wp8-win-r1`).
#[test]
fn ref_log_prunes_by_replacement_time_and_keeps_a_watermark() {
    let mut c = Chain::new();
    let main = main_ref();
    c.apply(DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    c.push(2 * DAY, &main, None, Some(oid(1)));
    c.push(3 * DAY, &main, Some(oid(1)), Some(oid(2)));
    // One ms short of 35 days after the day-2 move: both moves kept.
    c.apply(37 * DAY - 1, REPO_FORMAT_GC, Vec::new());
    assert_eq!(gc::ref_log(&*c.fold.core, &main).len(), 2);
    assert_eq!(gc::ref_log_pruned(&*c.fold.core, &main), Index(0));
    // At 35 days the day-2 move goes; oid 1, set on day 2 but replaced on day 3, is still a root.
    c.apply(37 * DAY, REPO_FORMAT_GC, Vec::new());
    assert_eq!(gc::ref_log(&*c.fold.core, &main), vec![(Index(3), Some(oid(1)))]);
    assert_eq!(gc::ref_log_pruned(&*c.fold.core, &main), Index(2));
    assert!(gc::ref_log_roots(&*c.fold.core).contains(&oid(1)));
    // 35 days after its replacement it goes too, and the next move is logged.
    c.push(38 * DAY, &main, Some(oid(2)), Some(oid(3)));
    assert_eq!(gc::ref_log(&*c.fold.core, &main), vec![(Index(6), Some(oid(2)))]);
    assert_eq!(gc::ref_log_pruned(&*c.fold.core, &main), Index(3));
    assert_eq!(gc::ref_log_roots(&*c.fold.core), vec![oid(2)]);
}

/// `verify` refuses a `Collect` that read its roots before a ref moved, that consumes a pack outside the chain's pack
/// set, or that expires cruft too young or inside GC's first `RESTORE_WINDOW`; it accepts the same run once correct.
#[test]
fn verify_guards_every_collect() {
    let mut c = Chain::new();
    let main = main_ref();
    c.push(DAY, &main, None, Some(oid(1)));
    assert!(c.check(DAY, collect(1, 0, &[], 10, None, &[])).is_err(), "no Collect before Start");
    c.apply(DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    let p1 = Promoted { from: Index(1), to: Index(2), pack: pack(1) };
    c.apply(2 * DAY, REPO_FORMAT_GC, vec![RepoEvent::Promoted(p1)]);
    c.push(2 * DAY, &main, Some(oid(1)), Some(oid(2)));

    // The run read one move: valid. A stale read (zero moves) is refused.
    assert_eq!(c.check(3 * DAY, collect(4, 1, &[1], 10, Some(11), &[])), Ok(()));
    let stale = c.check(3 * DAY, collect(3, 0, &[1], 10, Some(11), &[])).unwrap_err();
    assert!(stale.contains("a ref moved"), "{stale}");
    let foreign = c.check(3 * DAY, collect(4, 1, &[99], 10, None, &[])).unwrap_err();
    assert!(foreign.contains("not in the chain's pack set"), "{foreign}");
    let inline = GcEvent::Collect(Box::new(Collect {
        read_at: Index(4),
        moves: 1,
        consumed: vec![],
        live: PackRef::Inline(b"PACK".to_vec()),
        cruft: None,
        expire: vec![],
    }));
    assert!(c.check(3 * DAY, inline).is_err(), "GC's packs are stored");

    c.apply(3 * DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(collect(4, 1, &[1], 10, Some(11), &[]))]);
    assert_eq!(gc::cruft(&*c.fold.core).len(), 1);
    let generation = 5;
    assert!(c.check(4 * DAY, collect(5, 1, &[1], 12, None, &[])).is_err(), "a consumed pack is gone");
    // Fourteen days after the generation, but inside GC's first 35 days: refused.
    let young = c.check(3 * DAY + CRUFT_KEEP_MS, collect(5, 1, &[10, 11], 12, None, &[generation])).unwrap_err();
    assert!(young.contains("RESTORE_WINDOW"), "{young}");
    let early = DAY + REF_LOG_KEEP_MS;
    assert!(c.check(early, collect(5, 1, &[10, 11], 12, None, &[generation])).is_ok());
    let unknown = c.check(early, collect(5, 1, &[10, 11], 12, None, &[4])).unwrap_err();
    assert!(unknown.contains("exactly when it expires") || unknown.contains("no cruft generation"), "{unknown}");
    let kept_but_consumed = c.check(early, collect(5, 1, &[10, 11], 12, None, &[])).unwrap_err();
    assert!(kept_but_consumed.contains("exactly when it expires"), "{kept_but_consumed}");
    let expired_but_kept = c.check(early, collect(5, 1, &[10], 12, None, &[generation])).unwrap_err();
    assert!(expired_but_kept.contains("exactly when it expires"), "{expired_but_kept}");
    assert!(c.check(early, collect(5, 1, &[10], 12, None, &[])).is_ok(), "a run that keeps the generation");

    c.apply(early, REPO_FORMAT_GC, vec![RepoEvent::Gc(collect(5, 1, &[10, 11], 12, None, &[generation]))]);
    assert!(gc::cruft(&*c.fold.core).is_empty(), "the generation expired");
    assert_eq!(gc::expired_at(&*c.fold.core), Some(Index(6)));
    assert_eq!(gc::last(&*c.fold.core).map(|(p, i, _)| (p, i)), Some((pack(12), Index(6))));
}

/// A cruft generation is kept `CRUFT_KEEP_MS` after the run that wrote it, past GC's first window too.
#[test]
fn cruft_expires_only_fourteen_days_after_its_run() {
    let mut c = Chain::new();
    c.apply(DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    c.apply(
        2 * DAY,
        REPO_FORMAT_GC,
        vec![RepoEvent::Promoted(Promoted { from: Index(1), to: Index(1), pack: pack(1) })],
    );
    let at = 40 * DAY;
    c.apply(at, REPO_FORMAT_GC, vec![RepoEvent::Gc(collect(2, 0, &[1], 10, Some(11), &[]))]);
    assert!(c.check(at + CRUFT_KEEP_MS - 1, collect(3, 0, &[10, 11], 12, None, &[3])).is_err());
    assert_eq!(c.check(at + CRUFT_KEEP_MS - 1, collect(3, 0, &[10], 12, None, &[])), Ok(()), "kept while young");
    assert_eq!(c.check(at + CRUFT_KEEP_MS, collect(3, 0, &[10, 11], 12, None, &[3])), Ok(()));
}

/// The leader's plan: `Start` first, one run per `GC_EVERY_MS`, and an expiry only on a single-chain network, past
/// GC's first `RESTORE_WINDOW`, once the push guard is enabled, of generations `CRUFT_KEEP_MS` old.
#[test]
fn the_plan_expires_only_where_every_guard_holds() {
    use graftyard_git::gc::{GC_EVERY_MS, Plan, plan};
    let mut c = Chain::new();
    let t = |ms: u64| Timestamp(ms);
    assert_eq!(plan(&*c.fold.core, t(DAY), false, 1, true), Plan::Wait, "off until the site turns it on");
    assert_eq!(plan(&*c.fold.core, t(DAY), true, 1, true), Plan::Start);
    c.apply(DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    c.apply(
        2 * DAY,
        REPO_FORMAT_GC,
        vec![RepoEvent::Promoted(Promoted { from: Index(1), to: Index(1), pack: pack(1) })],
    );
    assert_eq!(plan(&*c.fold.core, t(2 * DAY), true, 1, true), Plan::Run { expire: vec![] });
    c.apply(2 * DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(collect(2, 0, &[1], 10, Some(11), &[]))]);
    assert_eq!(plan(&*c.fold.core, t(2 * DAY + GC_EVERY_MS - 1), true, 1, true), Plan::Wait, "one run a day");
    // Day 30: the generation is 28 days old, but GC started 29 days ago, inside its first 35.
    assert_eq!(plan(&*c.fold.core, t(30 * DAY), true, 1, true), Plan::Run { expire: vec![] });
    let after = DAY + REF_LOG_KEEP_MS;
    assert_eq!(plan(&*c.fold.core, t(after), true, 1, true), Plan::Run { expire: vec![Index(3)] });
    assert_eq!(plan(&*c.fold.core, t(after), true, 2, true), Plan::Run { expire: vec![] }, "a fork network keeps all");
    assert_eq!(plan(&*c.fold.core, t(after), true, 1, false), Plan::Run { expire: vec![] }, "no push guard yet");
}

#[test]
fn a_blob_goes_only_after_the_window_unreferenced() {
    use graftyard_git::gc::blob_deletable;
    let first = Timestamp(DAY);
    let keep = REF_LOG_KEEP_MS;
    assert!(!blob_deletable(first, Timestamp(DAY + REF_LOG_KEEP_MS - 1), false, keep));
    assert!(blob_deletable(first, Timestamp(DAY + REF_LOG_KEEP_MS), false, keep));
    assert!(!blob_deletable(first, Timestamp(DAY + 2 * REF_LOG_KEEP_MS), true, keep), "named again, kept");

    // The sweep: a marked blob no row names is dated on the first run, deleted with its markers from every bucket
    // only `keep` later, and an unmarked one (an upload that never committed) is never dated.
    use graftyard_git::gc::blob_sweep;
    use graftyard_types::SiteId;
    use std::collections::{BTreeMap, BTreeSet};
    let (gone, named, unmarked) = (Digest([1; 32]), Digest([2; 32]), Digest([3; 32]));
    let at = |o: Digest, marked: bool| {
        (0..2u8)
            .map(|s| (SiteId(s), Some(format!("blob/7/{}", o.hex())), marked.then(|| format!("m{s}/{}", o.hex()))))
            .collect::<Vec<_>>()
    };
    let held = BTreeMap::from([(gone, at(gone, true)), (named, at(named, true)), (unmarked, at(unmarked, false))]);
    let refs = BTreeSet::from([named]);
    let r = blob_sweep(&held, &refs, &BTreeMap::new(), first, keep);
    assert_eq!(r.first, vec![(gone, first)], "only the unreferenced marked blob is dated");
    assert!(r.deletes.is_empty());
    let dated = BTreeMap::from([(gone, first)]);
    assert!(blob_sweep(&held, &refs, &dated, Timestamp(DAY + keep - 1), keep).deletes.is_empty());
    let r = blob_sweep(&held, &refs, &dated, Timestamp(DAY + keep), keep);
    let keys: BTreeSet<(SiteId, &str)> = r.deletes.iter().map(|(s, k)| (*s, k.as_str())).collect();
    assert_eq!(keys.len(), 4, "the blob and its marker in both buckets: {keys:?}");
    assert!(keys.iter().all(|(_, k)| k.ends_with(&gone.hex())));
    assert_eq!(r.drop, vec![gone]);
    // Named again before its window ended: its date goes, so a later unreference starts the window over.
    let r = blob_sweep(&held, &BTreeSet::from([gone, named]), &dated, Timestamp(DAY + keep), keep);
    assert!(r.deletes.is_empty() && r.drop == vec![gone], "{r:?}");
}

/// The test-faults window hook (`GcEvent::Windows`): refused below the GC guard format and for a window of 0 or over its constant;
/// once committed, `verify`'s cruft and first-window guards, `ref_log`'s prune and the plan all read the shorter
/// windows, and a chain without the row keeps the constants.
#[test]
fn the_window_hook_shortens_every_rule_and_never_lengthens_one() {
    const MIN: u64 = 60_000;
    let w = Windows { cruft_keep_ms: 2 * MIN, ref_log_keep_ms: 5 * MIN, consumed_keep_ms: MIN, every_ms: MIN };
    let mut c = Chain::new();
    let old = c.check_in(DAY, REPO_FORMAT_GC, GcEvent::Windows(w)).unwrap_err();
    assert!(old.contains("need format"), "{old}");
    assert_eq!(c.check_in(DAY, REPO_FORMAT_GC_GUARD, GcEvent::Windows(w)), Ok(()));
    let longer = Windows { cruft_keep_ms: CRUFT_KEEP_MS + 1, ..w };
    assert!(c.check_in(DAY, REPO_FORMAT_GC_GUARD, GcEvent::Windows(longer)).is_err(), "never longer than the constant");
    assert!(c.check_in(DAY, REPO_FORMAT_GC_GUARD, GcEvent::Windows(Windows::DEFAULT)).is_ok(), "the constants hold");
    let off = Windows { every_ms: 0, ..w };
    assert!(c.check_in(DAY, REPO_FORMAT_GC_GUARD, GcEvent::Windows(off)).is_err(), "no window of 0");
    assert_eq!(gc::windows(&*c.fold.core), Windows::DEFAULT, "no row: the constants");

    let main = main_ref();
    c.apply(DAY, REPO_FORMAT_GC_GUARD, vec![RepoEvent::Gc(GcEvent::Windows(w))]);
    assert_eq!(gc::windows(&*c.fold.core), w);
    c.apply(DAY, REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    c.push(DAY, &main, None, Some(oid(1)));
    c.push(DAY + MIN, &main, Some(oid(1)), Some(oid(2)));
    c.apply(
        DAY + MIN,
        REPO_FORMAT_GC,
        vec![RepoEvent::Promoted(Promoted { from: Index(1), to: Index(4), pack: pack(1) })],
    );
    c.apply(DAY + 2 * MIN, REPO_FORMAT_GC, vec![RepoEvent::Gc(collect(5, 2, &[1], 10, Some(11), &[]))]);
    let generation = 6;
    // Both pushes after `Start` are moves, the first from no value.
    // The plan waits `every_ms`, not a day, and expires only past `ref_log_keep_ms` from `Start`.
    use graftyard_git::gc::{Plan, plan};
    assert_eq!(plan(&*c.fold.core, Timestamp(DAY + 3 * MIN - 1), true, 1, true), Plan::Wait);
    assert_eq!(plan(&*c.fold.core, Timestamp(DAY + 4 * MIN), true, 1, true), Plan::Run { expire: vec![] });
    assert_eq!(plan(&*c.fold.core, Timestamp(DAY + 5 * MIN), true, 1, true), Plan::Run { expire: vec![Index(6)] });
    // `verify`: the generation is 2 minutes old at day + 4 min, but GC started under 5 minutes before.
    let consumed = [10, 11];
    assert!(c.check(DAY + 4 * MIN, collect(6, 2, &consumed, 12, None, &[generation])).is_err());
    assert!(c.check(DAY + 5 * MIN - 1, collect(6, 2, &consumed, 12, None, &[generation])).is_err());
    assert_eq!(c.check(DAY + 5 * MIN, collect(6, 2, &consumed, 12, None, &[generation])), Ok(()));
    // `ref_log`: the value `oid(1)` replaced at day + 1 min is pruned 5 minutes on, not 35 days.
    assert_eq!(gc::ref_log(&*c.fold.core, &main).len(), 2);
    c.apply(DAY + 6 * MIN - 1, REPO_FORMAT_GC, vec![]);
    assert_eq!(gc::ref_log(&*c.fold.core, &main).len(), 1, "the move at day 1 is 5 minutes old");
    c.apply(DAY + 6 * MIN, REPO_FORMAT_GC, vec![]);
    assert!(gc::ref_log(&*c.fold.core, &main).is_empty());
}
