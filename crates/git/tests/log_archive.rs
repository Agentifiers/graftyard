//! The hosted archive alarm's logic (`graftyard_git::log_archive`) in memory, on the real members of `common`: three
//! `graftyard_raft::Member<RepoCmd>` of `repo:7`, with the git cache shard's `/promote` and three buckets stubbed in
//! memory. B0-30's rule at a scaled cap (`build/BUILD-PLAN.md`, M0-WP9, and AM1-WP1's `LOG_MAX_BYTES`):
//!
//! - nothing is archived before both tiers have a snapshot;
//! - each due range is promoted first, its `Promoted` naming every pack its entries name (an entry with none still
//!   promotes, as an empty pack), and then archived in two buckets up to the last promotion, in pieces of at most the
//!   range cap, every `Promoted` and `Archived` verified by both followers;
//! - members truncate only through ranges both buckets hold, and no stored log passes the cap by more than the
//!   entries one alarm adds;
//! - every archived entry reads back from the objects, byte for byte, with its digest chain, and by time, as
//!   `RestoredTo` reads it;
//! - a re-sent step after a lost answer records nothing twice.

mod common;
use common::*;

use std::cell::RefCell;

use futures_executor::block_on;
use graftyard_fold::{ARCHIVE_HEADER, check_archive_header, decode_archive_some};
use graftyard_git::log_archive::{self, ArchiveHost, Next, Run, Step, View};
use graftyard_git::mem::MemBucket;
use graftyard_git::{Bucket, PackId, Promoted, PutNew, R2Key};
use graftyard_raft::{Format, LogEntry, codec};
use graftyard_types::{Index, SiteSet, Tier};
use sha2::{Digest as _, Sha256};

const CAP: u64 = 40_000;

type RollCall = (Vec<Digest>, Index, Index, RequestId);

struct Bed {
    w: RefCell<World>,
    buckets: [MemBucket; 3],
    /// Each member's lowest stored index: it keeps the row at an archive's `to` and drops those below.
    held_from: RefCell<[u64; 3]>,
    /// Every `/promote` call: its checksums.
    promoted: RefCell<Vec<Vec<Digest>>>,
    /// Every `/roll` call, including one a stopped shard skips: checksums, combined range and request.
    rolled: RefCell<Vec<RollCall>>,
    /// The site's `GRAFTYARD_ROLLUP`, as `log_archive::rollup_enabled` reads it.
    rollup: Option<&'static str>,
    /// Every recorded entry's format and events, before the real members verify and commit them.
    records: RefCell<Vec<(Format, Vec<RepoEvent>)>>,
    /// Every `/promote` call's `warm`, and whether the shard's container runs: a warm call to a stopped shard is
    /// skipped, and any other call starts it.
    warm: RefCell<Vec<bool>>,
    running: std::cell::Cell<bool>,
    marks: RefCell<usize>,
    marked: RefCell<Vec<(PackRef, Index)>>,
    /// Planted faults: buckets an archive put reaches.
    put_to: usize,
    /// The copies the group's record asks of an archive object (`ArchiveHost::copies`).
    copies: graftyard_git::Copies,
    /// The drain's modeled time in ms at B0-30's sizes, once `scale` (hosted bytes per bed byte) is set.
    clock: std::cell::Cell<f64>,
    scale: Option<f64>,
    /// How often a promotion's read paused (`ArchiveHost::pause`).
    pauses: std::cell::Cell<usize>,
    /// Each stored entry's row length, by index and `prev`, so summing the log does not re-encode it.
    lens: RefCell<std::collections::HashMap<(u64, [u8; 32]), u64>>,
    /// The drain run the steps belong to, as the site keeps it (`log_archive::Run`).
    run: RefCell<Run>,
    /// The shard's promotion rate in bytes/s (0: free): each `/promote` advances `clock` by the pack bytes it names
    /// over the rate, as the shard's pack-objects and validate of them take.
    rate: std::cell::Cell<f64>,
    sizes: RefCell<std::collections::HashMap<Digest, u64>>,
    /// The site's wall clock in ms (`ArchiveHost::wall_ms`), and a planted failure every `/promote` answers after it
    /// starts the shard, as a shard whose catch-up fails does.
    wall: std::cell::Cell<u64>,
    fail: RefCell<Option<String>>,
    /// The site's `GRAFTYARD_GC`, and every `/gc` call: the run's inputs and whether a cruft pack came back.
    gc: Option<&'static str>,
    gc_calls: RefCell<Vec<graftyard_git::gc::RunInputs>>,
    /// A ref moves between the run's read and its `Collect`, once.
    gc_race: std::cell::Cell<bool>,
}

fn row(e: &LogEntry<RepoEvent>) -> Vec<u8> {
    codec::to_bytes(e)
}

impl Bed {
    fn new() -> Bed {
        Bed {
            w: RefCell::new(World::new()),
            buckets: Default::default(),
            held_from: RefCell::new([1; 3]),
            promoted: RefCell::new(Vec::new()),
            rolled: RefCell::new(Vec::new()),
            rollup: Some("1"),
            records: RefCell::new(Vec::new()),
            warm: RefCell::new(Vec::new()),
            running: std::cell::Cell::new(true),
            marks: RefCell::new(0),
            marked: RefCell::new(Vec::new()),
            put_to: 2,
            copies: graftyard_git::Copies::TwoRegions,
            clock: std::cell::Cell::new(0.0),
            scale: None,
            pauses: std::cell::Cell::new(0),
            lens: RefCell::new(std::collections::HashMap::new()),
            run: RefCell::new(Run::default()),
            rate: Default::default(),
            sizes: Default::default(),
            wall: Default::default(),
            fail: Default::default(),
            gc: None,
            gc_calls: Default::default(),
            gc_race: Default::default(),
        }
    }

    fn leader(&self) -> usize {
        self.w.borrow().repo.leader().0 as usize
    }

    fn stored(&self, m: usize) -> Vec<LogEntry<RepoEvent>> {
        let from = self.held_from.borrow()[m];
        self.w.borrow().repo.disks[m].log.iter().filter(|e| e.index.0 >= from).cloned().collect()
    }

    /// Each member truncates through the newest archive once both its keys' buckets hold it.
    fn truncate(&self) {
        let w = self.w.borrow();
        for (m, member) in w.repo.members.iter().enumerate().take(3) {
            let f = &member.group_fold().fold;
            let Some(a) = f.archived() else { continue };
            let key = a.key.to_string();
            let held = self.buckets.iter().filter(|b| block_on(b.head(&key)).unwrap().is_some()).count();
            if held >= 2 {
                let h = &mut self.held_from.borrow_mut()[m];
                *h = (*h).max(a.to.0);
            }
        }
    }

    fn bytes(&self, m: usize) -> u64 {
        self.sum_after(m, 0)
    }

    /// The bytes of member `m`'s stored rows above `after`.
    fn sum_after(&self, m: usize, after: u64) -> u64 {
        let (w, from, mut lens) = (self.w.borrow(), self.held_from.borrow()[m], self.lens.borrow_mut());
        let held = w.repo.disks[m].log.iter().filter(|e| e.index.0 >= from && e.index.0 > after);
        held.map(|e| *lens.entry((e.index.0, e.prev.0)).or_insert_with(|| row(e).len() as u64)).sum()
    }

    fn step(&self, range_max: u64) -> Step {
        let s = block_on(log_archive::step(self, &mut self.run.borrow_mut(), CAP, range_max, log_archive::PROMOTE_MAX))
            .expect("an archive step");
        self.truncate();
        s
    }
}

impl Bed {
    fn charge(&self, ms: f64) {
        self.clock.set(self.clock.get() + ms);
    }
}

// B0-30's rerun step costs [Workers Logs, 12:30Z to 12:49Z, `tests/am1/results/b030-split.md`, "B0-30 rerun"]: a
// promotion of about 25 entries (8 MB) answered `/archive/promote` in 1.7 to 2.5 s; an archive step of one 2 MiB
// object, its two puts one after the other, its entry and its pacing, every 2.2 s. The split is an inference: 450 ms
// a commit, paced twice that again, leaves 850 ms for two puts, so 430 ms an object with both puts at once.
const COMMIT_MS: f64 = 450.0;
const PUT_MS: f64 = 430.0;
const PROMOTE_MS: f64 = 1_000.0;
const PROMOTE_MS_PER_MB: f64 = 110.0;
/// Twice B0-30's pushes: 2.48 GB a simulated day at 18 simulated days a real day, in MB a second.
const TWICE_THE_ROW_MB_S: f64 = 2.0 * 2.48e3 / (86_400.0 / 18.0);

impl ArchiveHost for Bed {
    fn rollup(&self) -> bool {
        log_archive::rollup_enabled(self.rollup)
    }

    fn view(&self) -> Option<View> {
        let l = self.leader();
        let w = self.w.borrow();
        let m = &w.repo.members[l];
        let fold = &m.group_fold().fold;
        let total = self.sum_after(l, fold.archived().map_or(0, |a| a.to.0));
        // As the site reads it: each row's length, and its bytes when it is short.
        let after = fold.promoted().map_or(0, |p| p.to.0);
        let rows = self.stored(l).into_iter().filter(|e| e.index.0 > after).map(|e| {
            let r = row(&e);
            let len = r.len() as u64;
            (len, (len < log_archive::SHORT_ROW).then_some(r))
        });
        let unpromoted = log_archive::pack_bytes_above(rows, u64::MAX);
        Some(View::of(ChainId::Repo(REPO), fold, m.state().commit, total, unpromoted))
    }

    fn rows(&self, after: Index) -> Result<log_archive::Rows<'_>, String> {
        let rows: Vec<_> =
            self.stored(self.leader()).iter().filter(|e| e.index > after).map(|e| (e.index, row(e))).collect();
        Ok(Box::new(rows.into_iter()))
    }

    async fn promote(
        &self,
        sums: &[Digest],
        _from: Index,
        _to: Index,
        _request: RequestId,
        warm: bool,
    ) -> Result<Option<PackRef>, String> {
        self.warm.borrow_mut().push(warm);
        if warm && !self.running.get() {
            return Ok(None);
        }
        self.running.set(true);
        if let Some(e) = self.fail.borrow().clone() {
            return Err(e);
        }
        self.promoted.borrow_mut().push(sums.to_vec());
        if self.rate.get() > 0.0 {
            let bytes: u64 = sums.iter().map(|s| self.sizes.borrow().get(s).copied().unwrap_or(0)).sum();
            self.clock.set(self.clock.get() + bytes as f64 * 1_000.0 / self.rate.get());
        }
        // The shard's complete pack of those objects; here, a stand-in body naming them.
        let mut bytes = b"PACK".to_vec();
        for s in sums {
            bytes.extend_from_slice(&s.0);
        }
        let checksum = Digest(Sha256::digest(&bytes).into());
        let n = self.promoted.borrow().len() as u128;
        Ok(Some(PackRef::Stored {
            id: PackId(Ulid(n << 80)),
            checksum,
            bytes: bytes.len() as u64,
            sites: SiteSet(0b11),
        }))
    }

    async fn roll(
        &self,
        sums: &[Digest],
        from: Index,
        to: Index,
        request: RequestId,
    ) -> Result<Option<PackRef>, String> {
        self.rolled.borrow_mut().push((sums.to_vec(), from, to, request));
        if !self.running.get() {
            return Ok(None);
        }
        let mut bytes = b"PACK".to_vec();
        for s in sums {
            bytes.extend_from_slice(&s.0);
        }
        let checksum = Digest(Sha256::digest(&bytes).into());
        let n = 100 + self.rolled.borrow().len() as u128;
        Ok(Some(PackRef::Stored {
            id: PackId(Ulid(n << 80)),
            checksum,
            bytes: bytes.len() as u64,
            sites: SiteSet(0b11),
        }))
    }

    fn wall_ms(&self) -> u64 {
        self.wall.get()
    }

    /// A write lands between pieces of the read, as the member's inputs do while it pauses.
    async fn pause(&self) {
        self.pauses.set(self.pauses.get() + 1);
        let k = 900 + self.pauses.get() as u32;
        drop(self.w.try_borrow_mut().map(|mut w| {
            w.record(vec![RepoEvent::Refs {
                push: RequestId(Ulid(u128::from(k) << 32 | 9)),
                actor: None,
                updates: vec![up(&format!("refs/heads/b{k}"), None, Some(oid(k)))],
                pack: Some(PackRef::Inline(vec![1; 10])),
            }])
        }));
    }

    async fn mark(&self, pack: &PackRef, index: Index) {
        *self.marks.borrow_mut() += 1;
        self.marked.borrow_mut().push((pack.clone(), index));
    }

    fn copies(&self) -> graftyard_git::Copies {
        self.copies
    }

    async fn put(&self, key: &str, bytes: &[u8], digest: Digest) -> Result<usize, String> {
        if self.scale.is_some() {
            self.charge(PUT_MS);
        }
        let mut held = 0;
        for b in self.buckets.iter().take(self.put_to) {
            match b.put_new(key, bytes, digest, &[]).await.map_err(|e| e.0)? {
                PutNew::Created => held += 1,
                PutNew::Exists(Some(d)) if d == digest => held += 1,
                PutNew::Exists(_) => {}
            }
        }
        Ok(held)
    }

    async fn gc_plan(&self, now: graftyard_types::Timestamp) -> graftyard_git::gc::Plan {
        let w = self.w.borrow();
        let fold = &w.repo.members[self.leader()].group_fold().fold;
        graftyard_git::gc::plan(&*fold.core, now, graftyard_git::gc::enabled(self.gc), 1, true)
    }

    fn gc_inputs(&self, expire: Vec<Index>) -> Option<graftyard_git::gc::RunInputs> {
        let w = self.w.borrow();
        let m = &w.repo.members[self.leader()];
        let fold = &m.group_fold().fold;
        let refs = fold.refs().into_iter().map(|(_, o)| o);
        Some(graftyard_git::gc::RunInputs::read(&*fold.core, m.state().applied, refs, expire))
    }

    async fn gc_run(
        &self,
        inputs: &graftyard_git::gc::RunInputs,
        _request: RequestId,
    ) -> Result<Option<(PackRef, Option<PackRef>)>, String> {
        self.gc_calls.borrow_mut().push(inputs.clone());
        if self.gc_race.replace(false) {
            push_pack(self, 7_000, None);
        }
        let n = self.gc_calls.borrow().len() as u128;
        let pack = |k: u128| PackRef::Stored {
            id: PackId(Ulid((500 + k) << 80)),
            checksum: Digest([k as u8; 32]),
            bytes: 100,
            sites: SiteSet(0b11),
        };
        Ok(Some((pack(2 * n), Some(pack(2 * n + 1)))))
    }

    async fn record(&self, request: RequestId, format: Format, events: Vec<RepoEvent>) -> Result<Index, String> {
        self.records.borrow_mut().push((format, events.clone()));
        if let Some(k) = self.scale {
            // A promotion's shard time, by the hosted bytes of its range's log, then the entry's commit and pacing.
            if let Some(RepoEvent::Promoted(p)) = events.first() {
                let bytes: u64 = self
                    .stored(self.leader())
                    .iter()
                    .filter(|e| e.index >= p.from && e.index <= p.to)
                    .map(|e| row(e).len() as u64)
                    .sum();
                self.charge(PROMOTE_MS + PROMOTE_MS_PER_MB * bytes as f64 * k / 1e6);
            }
            self.charge(COMMIT_MS * 3.0);
        }
        let mut w = self.w.borrow_mut();
        let l = w.repo.leader();
        let now = w.now;
        let promoted = match events.first() {
            Some(RepoEvent::Promoted(p)) => Some(p.clone()),
            _ => None,
        };
        w.repo.on(l, now, |m, t| m.record(t, request, format, events)).map_err(|e| format!("{e:?}"))?;
        w.settle();
        // A promotion, sent fresh or again, leaves the fold holding it. A request id that ignored the range would be
        // answered from an earlier promotion's row, and the drain would promote the same range for ever.
        if let Some(p) = promoted {
            let held = w.repo.members[l.0 as usize].group_fold().fold.promoted();
            assert_eq!(held.map(|h| (h.from, h.to)), Some((p.from, p.to)), "a promotion the fold does not hold");
        }
        w.repo
            .resolutions
            .iter()
            .rev()
            .find_map(|r| match r {
                Resolution::Recorded { id, result } if *id == request => Some(result.clone()),
                _ => None,
            })
            .ok_or("unresolved")?
            .map_err(|e| format!("{e:?}"))
    }
}

/// A push entry: a fresh ref with an inline pack of `n` bytes, or a stored pack, or none.
fn push(b: &Bed, k: u32, n: usize) {
    let pack = match k % 5 {
        0 => None,
        1 => Some(PackRef::Stored {
            id: PackId(Ulid(u128::from(k) << 64)),
            checksum: Digest([k as u8; 32]),
            bytes: 9_000,
            sites: SiteSet(0b111),
        }),
        _ => Some(PackRef::Inline(vec![k as u8; n])),
    };
    push_pack(b, k, pack);
}

/// A push of B0-30's load: an inline pack of `n` bytes, as every push of journey 9's replay is
/// (`tests/am1/b030/load.mjs`), so its pack bytes are its row bytes, as promote-ahead counts them hosted.
fn push_inline(b: &Bed, k: u32, n: usize) {
    push_pack(b, k, Some(PackRef::Inline(vec![k as u8; n])));
}

fn push_pack(b: &Bed, k: u32, pack: Option<PackRef>) {
    let ev = RepoEvent::Refs {
        push: RequestId(Ulid(u128::from(k) << 32 | 9)),
        actor: None,
        updates: vec![up(&format!("refs/heads/b{k}"), None, Some(oid(k)))],
        pack,
    };
    b.w.borrow_mut().record(vec![ev]);
}

/// Both tiers' snapshots at the leader's applied index, as the snapshot writer commits them.
fn snapshot(b: &Bed) {
    snapshot_of(b, &[Tier::Core, Tier::Metadata]);
}

/// `tiers`' snapshots at the leader's applied index.
fn snapshot_of(b: &Bed, tiers: &[Tier]) {
    let (to, at) = {
        let w = b.w.borrow();
        let m = &w.repo.members[b.leader()];
        let e = m.entry_at(m.state().applied).expect("in memory").clone();
        (e.index, e.at)
    };
    let evs = tiers
        .iter()
        .map(|&tier| {
            let digest = Digest([tier as u8 + 1; 32]);
            let key = R2Key::Snapshot { chain: ChainId::Repo(REPO), tier, from: Index(0), to, digest };
            RepoEvent::Archived(graftyard_git::Archived { key, from: Index(0), to, from_at: at, to_at: at, digest })
        })
        .collect();
    b.w.borrow_mut().record(evs);
}

/// The entries of every archive object, read from the second bucket.
fn read_back(b: &Bed, keys: &[String]) -> Vec<(Vec<u8>, LogEntry<RepoEvent>)> {
    let mut out = Vec::new();
    for k in keys {
        let o = block_on(b.buckets[1].get(k)).unwrap().expect("the second copy");
        check_archive_header(&o).unwrap();
        let (rows, used, _) = decode_archive_some(&o[ARCHIVE_HEADER..]);
        assert_eq!(ARCHIVE_HEADER + used, o.len(), "{k}: whole rows only");
        for r in rows {
            out.push((r.to_vec(), codec::from_bytes(r).unwrap()));
        }
    }
    out
}

#[test]
fn the_archive_alarm_promotes_then_archives_to_two_buckets_and_holds_every_member_under_the_cap() {
    let b = Bed::new();
    let range_max = CAP / 5;
    // Under the cap and with no snapshot, nothing; over the cap with no snapshot, still nothing.
    for k in 0..60 {
        push(&b, k, 1_500);
        assert_eq!(b.step(range_max), Step::Idle, "entry {k}: no snapshot yet");
    }
    assert!(b.bytes(b.leader()) > CAP);
    snapshot(&b);
    let (mut promotions, mut archives, mut peak, mut largest) = (Vec::new(), Vec::new(), 0u64, 0u64);
    for k in 60..400 {
        push(&b, k, 300 + (k as usize * 37) % 2_000);
        if k % 80 == 0 {
            snapshot(&b);
        }
        // The alarm runs until it has nothing to do, as the site re-arms it after each step.
        for _ in 0..20 {
            match b.step(range_max) {
                Step::Idle => break,
                Step::Promoted { from, to, .. } => promotions.push((from.0, to.0)),
                Step::Archived { from, to, keys, .. } => archives.push((from.0, to.0, keys)),
                Step::Rolled { .. } => panic!("this bed's promoted packs are young"),
                Step::GcStarted { .. } | Step::Collected { .. } => panic!("GC is off on this bed"),
            }
        }
        for m in 0..3 {
            peak = peak.max(b.bytes(m));
            largest = largest.max(b.stored(m).iter().map(|e| row(e).len() as u64).max().unwrap_or(0));
        }
    }
    // One more entry carries the commit index of the last `Archived` to the followers.
    push(&b, 400, 10);
    b.truncate();
    let w = b.w.borrow();
    let lead = &w.repo.members[b.leader()];
    println!(
        "archive alarm in memory: {} entries, cap {CAP} bytes, range cap {range_max}; {} promotions, {} archives; \
         peak stored log {peak} bytes (largest entry {largest}); {} marker puts",
        lead.last_index().0,
        promotions.len(),
        archives.len(),
        b.marks.borrow()
    );
    assert!(archives.len() >= 10 && promotions.len() >= 3, "{promotions:?} {archives:?}");
    // No member's stored log passes the cap by more than what one alarm's run adds: the entry just written and the
    // `Promoted` and `Archived` entries before the truncation catches up.
    assert!(peak <= CAP + 3 * largest, "a stored log reached {peak} bytes against {CAP}");
    // Ranges are contiguous from 1, each piece at most the range cap (or one entry), and each archive lies inside the
    // promotions so far.
    assert_eq!(archives[0].0, 1);
    assert!(archives.windows(2).all(|a| a[1].0 == a[0].1 + 1));
    assert!(promotions.windows(2).all(|p| p[1].0 == p[0].1 + 1));
    assert!(archives.iter().all(|a| a.1 <= promotions.last().unwrap().1));
    // Every member agrees on the last archive and promotion, and every member truncated to the last archive.
    let f0 = w.repo.members[0].group_fold().fold.archived();
    for (m, member) in w.repo.members.iter().enumerate().take(3) {
        assert_eq!(member.group_fold().fold.archived(), f0);
        assert_eq!(b.held_from.borrow()[m], archives.last().unwrap().1);
    }
    // Each promotion named every pack its range's entries name, once each.
    let all: Vec<LogEntry<RepoEvent>> = w.repo.disks[0].log.clone();
    for ((from, to), sums) in promotions.iter().zip(b.promoted.borrow().iter()) {
        let range: Vec<_> = all.iter().filter(|e| e.index.0 >= *from && e.index.0 <= *to).cloned().collect();
        assert_eq!(*sums, log_archive::promotion_sums(&range));
    }
    assert!(b.promoted.borrow().iter().any(|s| s.iter().any(|d| d.0 == [1; 32])), "a stored pack was promoted");
    // Every archived entry reads back from the second bucket, byte for byte with the leader's log, digests chained.
    let keys: Vec<String> = archives.iter().flat_map(|a| a.2.clone()).collect();
    let back = read_back(&b, &keys);
    assert_eq!(back.len() as u64, archives.last().unwrap().1);
    for (r, e) in &back {
        assert_eq!(*r, row(&all[(e.index.0 - 1) as usize]), "entry {}", e.index.0);
    }
    assert!(back.windows(2).all(|p| p[1].1.prev == graftyard_raft::digest(&p[0].1)));
    // By time, as `RestoredTo` reads it: for every archived entry's time, the last entry at or before it.
    for (_, e) in &back {
        let found = back.iter().rfind(|(_, x)| x.at <= e.at).unwrap();
        let want = all.iter().rfind(|x| x.at <= e.at && x.index.0 <= archives.last().unwrap().1).unwrap();
        assert_eq!(found.1.index, want.index);
    }
    drop(w);
    // A step re-sent after its answer was lost records nothing new: the same request id finds its row.
    let (p, a) = {
        let w = b.w.borrow();
        let f = &w.repo.members[b.leader()].group_fold().fold;
        (f.promoted().unwrap(), f.archived().unwrap())
    };
    let before = b.w.borrow().repo.members[0].last_index();
    let req = log_archive::promote_request(ChainId::Repo(REPO), p.from, p.to);
    let again = block_on(b.record(req, REPO_FORMAT_V1, vec![RepoEvent::Promoted(p)])).unwrap();
    let again2 =
        block_on(b.record(log_archive::archive_request(&[a.digest]), REPO_FORMAT_V1, vec![RepoEvent::Archived(a)]))
            .unwrap();
    assert!(again <= before && again2 <= before);
    assert_eq!(b.w.borrow().repo.members[0].last_index(), before);
}

/// A bucket that does not take the object: the step fails, nothing is recorded, and no member truncates; on `Solo` the
/// one bucket is the rule and the same object records.
#[test]
fn an_archive_held_in_one_bucket_is_never_recorded() {
    let mut b = Bed::new();
    b.put_to = 1;
    for k in 0..80 {
        push(&b, k, 1_500);
    }
    snapshot(&b);
    assert!(matches!(b.step(CAP), Step::Promoted { .. }));
    let e = block_on(log_archive::step(&b, &mut b.run.borrow_mut(), CAP, CAP, log_archive::PROMOTE_MAX)).unwrap_err();
    assert!(e.contains("in 1 buckets"), "{e}");
    let w = b.w.borrow();
    assert!(w.repo.members.iter().all(|m| m.group_fold().fold.archived().is_none()));
    assert_eq!(*b.held_from.borrow(), [1; 3]);
    drop(w);
    // A `Solo` group's record names one site with one bucket, so one copy is the whole rule: the same archive records.
    b.copies = graftyard_git::Copies::Solo;
    assert!(matches!(b.step(CAP), Step::Archived { .. }), "Solo archives what one bucket holds");
    assert!(b.w.borrow().repo.members.iter().all(|m| m.group_fold().fold.archived().is_some()));
}

/// Promotions are cut so their packs fit the cap, and an entry whose pack alone passes it promotes alone, so the
/// archive passes it. Refused, B0-34's drain stopped for good at a 53 MB push over `PROMOTE_MAX`
/// (`tests/am1/results/lm1-memory.md`, round 20).
#[test]
fn promotions_fit_the_cap_and_an_entry_over_it_promotes_alone() {
    let b = Bed::new();
    for k in 0..80 {
        push(&b, k, 1_500);
    }
    snapshot(&b);
    let mut steps = Vec::new();
    loop {
        match block_on(log_archive::step(&b, &mut b.run.borrow_mut(), CAP, CAP, 5_000)).expect("no entry is refused") {
            Step::Idle => break,
            s => steps.push(s),
        }
        b.truncate();
        assert!(steps.len() < 200, "{steps:?}");
    }
    let w = b.w.borrow();
    let all = &w.repo.disks[0].log;
    let packs = |from: Index, to: Index| -> Vec<(Index, usize)> {
        all.iter()
            .filter(|e| e.index >= from && e.index <= to)
            .flat_map(|e| match &e.body {
                graftyard_raft::EntryBody::Events(evs) => graftyard_git::repo::packs_of(evs)
                    .into_iter()
                    .map(|p| match p {
                        PackRef::Inline(b) => (e.index, b.len()),
                        PackRef::Stored { bytes, .. } => (e.index, bytes as usize),
                    })
                    .collect(),
                _ => Vec::new(),
            })
            .collect()
    };
    let promotions: Vec<(Index, Index)> = steps
        .iter()
        .filter_map(|s| match s {
            Step::Promoted { from, to, .. } => Some((*from, *to)),
            _ => None,
        })
        .collect();
    // Each promotion fits the cap, or is one entry whose pack alone passes it: every stored push (9,000 bytes).
    let mut alone = 0;
    for (from, to) in &promotions {
        let p = packs(*from, *to);
        let bytes: usize = p.iter().map(|(_, n)| n).sum();
        if bytes > 5_000 {
            assert!(p.iter().all(|(i, _)| *i == p[0].0), "{from:?}..{to:?} holds {p:?} over the cap");
            assert_eq!(p.first().map(|(i, _)| *i), Some(*from), "the entry over the cap starts its promotion");
            alone += 1;
        }
    }
    // Pushes 1, 6, ..., 76 are stored: 16 of them, each promoted alone.
    assert_eq!(alone, 16, "{promotions:?}");
    // The archive passes the first of them.
    let first = packs(Index(1), Index(u64::MAX)).into_iter().find(|(_, n)| *n > 5_000).unwrap().0;
    assert!(steps.iter().any(|s| matches!(s, Step::Archived { to, .. } if *to > first)), "{steps:?}");
}

#[test]
fn next_archives_what_the_last_promotion_covers_and_promotes_otherwise() {
    let p = |to| Promoted { from: Index(1), to: Index(to), pack: PackRef::Inline(Vec::new()) };
    assert_eq!(log_archive::next(None, Index(1), Index(9)), Next::Promote { from: Index(1), to: Index(9) });
    assert_eq!(log_archive::next(Some(&p(5)), Index(1), Index(9)), Next::Archive { from: Index(1), to: Index(5) });
    assert_eq!(log_archive::next(Some(&p(12)), Index(1), Index(9)), Next::Archive { from: Index(1), to: Index(9) });
    assert_eq!(log_archive::next(Some(&p(5)), Index(6), Index(9)), Next::Promote { from: Index(6), to: Index(9) });
}

fn roll_input(n: u64, bytes: u64, at: u64) -> Promoted {
    Promoted {
        from: Index(n),
        to: Index(n),
        pack: PackRef::Stored {
            id: PackId(Ulid((u128::from(at) << 80) | u128::from(n))),
            checksum: Digest([n as u8; 32]),
            bytes,
            sites: SiteSet(0b111),
        },
    }
}

fn roll_inputs(count: u64, bytes: u64, at: u64) -> Vec<Promoted> {
    (1..=count).map(|n| roll_input(n, bytes, at)).collect()
}

/// The byte bound takes a prefix, with the first promotion past it left for the next roll; only enough small packs
/// that have waited a day roll before the run reaches it (`decisions/DECISIONS.md`, `roll-up`).
#[test]
fn roll_plan_is_the_bounded_prefix_when_reached_or_the_aged_batch_otherwise() {
    let now = Timestamp(log_archive::ROLL_AGE_MS + 10_000);
    let gib = 1 << 30;
    let reached = roll_inputs(3, gib, now.0);
    assert_eq!(log_archive::roll_plan(&reached, now).unwrap(), reached[..2].to_vec(), "three GiB rolls two");

    let young_two = roll_inputs(2, gib / 2, now.0);
    assert_eq!(log_archive::roll_plan(&young_two, now), None, "two young half-GiB packs do not roll");
    let young_eight = roll_inputs(8, 1, now.0);
    assert_eq!(log_archive::roll_plan(&young_eight, now), None, "eight young small packs wait");
    let old_eight = roll_inputs(8, 1, 0);
    assert_eq!(log_archive::roll_plan(&old_eight, now).unwrap(), old_eight);
    let old_nine = roll_inputs(9, 1, 0);
    assert_eq!(log_archive::roll_plan(&old_nine, now).unwrap(), old_nine, "the whole prefix, not just eight");
    assert_eq!(log_archive::roll_plan(&roll_inputs(1, log_archive::ROLL_IN_MAX + 1, 0), now), None);
    assert_eq!(log_archive::roll_plan(&roll_inputs(1, 1, 0), now), None);

    // A first pack that alone fills most of the cap, with the next past it: the run reached the cap, but a roll of one
    // pack buys nothing, so it waits.
    let mut alone = roll_inputs(1, log_archive::ROLL_IN_MAX - 1, 0);
    alone.push(roll_input(2, 2, 0));
    assert_eq!(log_archive::roll_plan(&alone, now), None, "one pack never rolls, even at the cap");

    // Two packs exactly at the cap are accepted: only the following pack is excluded.
    let mut boundary = roll_inputs(2, log_archive::ROLL_IN_MAX / 2, now.0);
    boundary.push(roll_input(3, 1, now.0));
    assert_eq!(log_archive::roll_plan(&boundary, now).unwrap(), boundary[..2].to_vec());
}

/// Commit old promotions directly, before clearing the instrumentation the roll assertions read.
fn seed_roll(b: &Bed, count: u64) -> Vec<Promoted> {
    b.w.borrow_mut().now = Timestamp(log_archive::ROLL_AGE_MS + 20_000);
    let ps = roll_inputs(count, 100, 0);
    for (n, p) in ps.iter().enumerate() {
        block_on(b.record(
            RequestId(Ulid(1_000 + n as u128)),
            graftyard_git::repo::REPO_FORMAT_ROLLUP,
            vec![RepoEvent::Promoted(p.clone())],
        ))
        .expect("an input promotion commits");
    }
    b.records.borrow_mut().clear();
    ps
}

#[test]
fn an_idle_step_rolls_in_order_records_compacted_marks_it_and_advances_the_real_fold() {
    let b = Bed::new();
    let ps = seed_roll(&b, 8);
    let Step::Rolled { from, to, index } = b.step(CAP) else { panic!("the old run did not roll") };
    assert_eq!((from, to), (ps[0].from, ps[7].to));
    let calls = b.rolled.borrow();
    assert_eq!(calls.len(), 1);
    let (sums, call_from, call_to, request) = &calls[0];
    assert_eq!(
        *sums,
        ps.iter()
            .map(|p| match p.pack {
                PackRef::Stored { checksum, .. } => checksum,
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    );
    assert_eq!((*call_from, *call_to), (from, to));
    assert_eq!(*request, log_archive::roll_request(ChainId::Repo(REPO), from, to));
    drop(calls);

    let records = b.records.borrow();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0, graftyard_git::repo::REPO_FORMAT_ROLLUP);
    let [RepoEvent::Compacted(c)] = records[0].1.as_slice() else { panic!("not one Compacted: {records:?}") };
    assert_eq!(c.consumed, ps.iter().map(|p| p.pack.stored_id().unwrap()).collect::<Vec<_>>());
    assert_eq!((c.from, c.to), (from, to));
    assert!(matches!(c.produced, PackRef::Stored { .. }));
    assert_eq!(*b.marked.borrow(), vec![(c.produced.clone(), index)]);
    let w = b.w.borrow();
    let fold = &w.repo.members[b.leader()].group_fold().fold;
    assert_eq!(fold.compactions(), vec![c.clone()]);
    assert_eq!(fold.rolled_to(), to);
}

/// A promotion is recorded in 32.25 only once roll-up is on, so the fold logs it for a later roll; with roll-up off it
/// stays 32.1, which every release folds the same (F88).
#[test]
fn a_promotion_takes_the_roll_up_format_only_when_roll_up_is_on() {
    for (var, want) in [(Some("1"), graftyard_git::repo::REPO_FORMAT_ROLLUP), (None, REPO_FORMAT_V1)] {
        let mut d = Bed::new();
        d.rollup = var;
        for k in 0..60 {
            push(&d, k, 1_500);
        }
        snapshot(&d);
        let s =
            block_on(log_archive::step(&d, &mut d.run.borrow_mut(), CAP, CAP / 5, log_archive::PROMOTE_MAX)).unwrap();
        let Step::Promoted { from, .. } = s else { panic!("{var:?}: {s:?}") };
        let records = d.records.borrow();
        assert!(matches!(records[..], [(f, ref evs)] if f == want && matches!(evs[..], [RepoEvent::Promoted(_)])));
        let logged = d.w.borrow().repo.members[d.leader()].group_fold().fold.promoted_from(from).is_some();
        assert_eq!(logged, var.is_some(), "{var:?}: logged for roll-up");
    }
}

/// Until a site day sets `GRAFTYARD_ROLLUP=1` (after `FormatsEnable` enabled 32.25), a run that would roll asks no
/// shard and records nothing; any other value is unset too.
#[test]
fn an_unset_rollup_variable_rolls_nothing() {
    for var in [None, Some(""), Some("0"), Some("true")] {
        let mut b = Bed::new();
        b.rollup = var;
        seed_roll(&b, 8);
        assert_eq!(b.step(CAP), Step::Idle, "{var:?}");
        assert!(b.rolled.borrow().is_empty(), "{var:?}: no /roll is sent");
        assert!(b.records.borrow().is_empty() && b.marked.borrow().is_empty(), "{var:?}");
        assert_eq!(b.w.borrow().repo.members[b.leader()].group_fold().fold.rolled_to(), Index(0));
    }
}

#[test]
fn a_stopped_shard_leaves_a_roll_unrecorded() {
    let b = Bed::new();
    seed_roll(&b, 8);
    b.running.set(false);
    assert_eq!(b.step(CAP), Step::Idle);
    assert_eq!(b.rolled.borrow().len(), 1, "the warm shard was asked");
    assert!(b.records.borrow().is_empty() && b.marked.borrow().is_empty());
    assert_eq!(b.w.borrow().repo.members[b.leader()].group_fold().fold.rolled_to(), Index(0));
    assert!(!b.running.get(), "a roll starts no stopped shard");
}

#[test]
fn a_due_range_goes_before_a_qualified_roll() {
    let b = Bed::new();
    seed_roll(&b, 8);
    for k in 0..80 {
        push(&b, k, 1_500);
    }
    snapshot(&b);
    assert!(matches!(b.step(CAP / 5), Step::Archived { .. }));
    assert!(b.rolled.borrow().is_empty(), "the roll waits for archive work");
    assert_eq!(b.w.borrow().repo.members[b.leader()].group_fold().fold.rolled_to(), Index(0));
}

/// `due` refuses a stored log with a gap or a row that is not the entry its index names.
#[test]
fn due_refuses_a_gap_and_a_row_of_another_entry() {
    let b = Bed::new();
    for k in 0..5 {
        push(&b, k, 100);
    }
    let rows: Vec<(Index, Vec<u8>)> = b.stored(0).iter().map(|e| (e.index, row(e))).collect();
    let now = Timestamp(u64::MAX / 2);
    let mut gap = rows.clone();
    gap.remove(2);
    assert!(log_archive::due(1, gap, now, true, Index(99), 0, u64::MAX).unwrap_err().contains("lacks entry 3"));
    let mut wrong = rows.clone();
    wrong[1].1 = wrong[2].1.clone();
    assert!(log_archive::due(1, wrong, now, true, Index(99), 0, u64::MAX).unwrap_err().contains("holds entry"));
    let d = log_archive::due(1, rows, now, true, Index(3), 0, u64::MAX).unwrap().unwrap();
    assert_eq!((d.from, d.to, d.rows.len()), (Index(1), Index(3), 3));
}

/// `due` cuts the log to the target it is given: a run that passed the trigger asks for the floor, the cap less
/// `cap / ARCHIVE_SLACK`, so one alarm archives a range of entries rather than one entry each time a write crosses it.
#[test]
fn a_log_over_the_cap_is_cut_below_it_by_the_slack() {
    let b = Bed::new();
    for k in 0..40 {
        push(&b, k, 100);
    }
    let rows: Vec<(Index, Vec<u8>)> = b.stored(0).iter().map(|e| (e.index, row(e))).collect();
    let total: u64 = rows.iter().map(|(_, r)| r.len() as u64).sum();
    let now = Timestamp(0);
    let cap = total - 1;
    let d = log_archive::due(total, rows.clone(), now, true, Index(u64::MAX), log_archive::floor(cap), u64::MAX);
    let d = d.unwrap().unwrap();
    let cut: u64 = d.rows.iter().map(|(_, _, r)| r.len() as u64).sum();
    assert!(total - cut <= log_archive::floor(cap), "left {} over {}", total - cut, cap);
    assert!(d.rows.len() > 1, "one alarm archives more than the entry that crossed the cap");
    // Under the cap and inside LOG_KEEP, nothing is due.
    assert_eq!(log_archive::due(total, rows, now, true, Index(u64::MAX), total, u64::MAX).unwrap(), None);
}

/// Nothing is archived while only one tier has a snapshot: an install needs both to load (`View::of`).
#[test]
fn one_tier_s_snapshot_alone_archives_nothing() {
    let b = Bed::new();
    for k in 0..60 {
        push(&b, k, 1_500);
    }
    assert!(b.bytes(b.leader()) > CAP);
    snapshot_of(&b, &[Tier::Core]);
    assert_eq!(b.step(CAP / 5), Step::Idle, "the core tier alone");
    snapshot_of(&b, &[Tier::Metadata]);
    assert!(matches!(b.step(CAP / 5), Step::Promoted { .. }), "both tiers");
}

/// Promotion runs ahead of archiving: with the log far under its cap, so no range is due, the leader still promotes
/// once the log above the last `Promoted` passes `cap / PROMOTE_AHEAD`, so a git cache shard's rehydrate, which reads
/// every entry above the last promotion, never faces more than that and one promotion's range. B0-30 promoted only
/// what was due to archive, and the tail above the last promotion stood near the whole 2 GiB cap (blockers 9 to 11).
/// Each promotion takes several archive ranges' worth of log, with no gap.
#[test]
fn promotion_runs_ahead_of_archiving_and_bounds_the_tail_a_rehydrate_reads() {
    let b = Bed::new();
    let cap = 20 * CAP;
    let range_max = CAP / 10;
    let ahead = cap / log_archive::PROMOTE_AHEAD;
    let tail = |b: &Bed| b.w.borrow().repo.members[b.leader()].group_fold().fold.promoted().map_or(0, |p| p.to.0);
    let unpromoted = |b: &Bed| {
        let after = tail(b);
        b.stored(b.leader()).iter().filter(|e| e.index.0 > after).map(|e| row(e).len() as u64).sum::<u64>()
    };
    // Before both tiers have a snapshot nothing runs ahead, as nothing archives.
    for k in 0..30 {
        push(&b, k, 1_500);
    }
    assert!(unpromoted(&b) > ahead);
    let s = block_on(log_archive::step(&b, &mut b.run.borrow_mut(), cap, range_max, log_archive::PROMOTE_MAX)).unwrap();
    assert_eq!(s, Step::Idle, "no snapshot yet");
    snapshot(&b);
    let (mut promotions, mut worst, mut largest) = (Vec::new(), 0u64, 0u64);
    for k in 30..400 {
        push(&b, k, 300 + (k as usize * 37) % 2_000);
        for _ in 0..20 {
            match block_on(log_archive::step(&b, &mut b.run.borrow_mut(), cap, range_max, log_archive::PROMOTE_MAX))
                .unwrap()
            {
                Step::Idle => break,
                Step::Promoted { from, to, .. } => promotions.push((from.0, to.0)),
                Step::Archived { .. } => panic!("nothing is due under a cap of {cap}"),
                Step::Rolled { .. } => panic!("this bed's promoted packs are young"),
                Step::GcStarted { .. } | Step::Collected { .. } => panic!("GC is off on this bed"),
            }
        }
        worst = worst.max(unpromoted(&b));
        largest = largest.max(b.stored(b.leader()).iter().map(|e| row(e).len() as u64).max().unwrap_or(0));
    }
    assert!(b.bytes(b.leader()) < cap, "the log stays under its cap, so every promotion ran ahead");
    assert!(worst <= ahead + 2 * largest, "the tail above the last promotion reached {worst} bytes against {ahead}");
    assert!(promotions.len() >= 3, "{promotions:?}");
    assert_eq!(promotions[0].0, 1);
    assert!(promotions.windows(2).all(|p| p[1].0 == p[0].1 + 1), "{promotions:?}");
    // A promotion takes more than one archive range of log when that much is waiting: the first one, which starts
    // with the whole pre-snapshot backlog above the bound.
    let all = b.w.borrow().repo.disks[0].log.clone();
    let first: u64 = all
        .iter()
        .filter(|e| e.index.0 >= promotions[0].0 && e.index.0 <= promotions[0].1)
        .map(|e| row(e).len() as u64)
        .sum();
    assert!(first > range_max, "the first promotion took {first} bytes of log, one range is {range_max}");
    assert!(first <= range_max * log_archive::PROMOTE_RANGES + largest);
}

/// The drain keeps up with B0-30's pushes from half to twice the row's rate at the rerun's measured step costs, both
/// archiving and promoting, and with margin. The bed is B0-30 scaled down with its ratios kept: an archive range of six
/// entries of about 1.6 KB, as hosted six of 323 KB fill 2 MiB, and a cap of 64 ranges; each bed byte stands for `k`
/// hosted bytes in the cost model. At each rate, from a log at its cap and fully promoted, pushes arrive on the drain's
/// modeled clock for 2.5 modeled minutes and the drain steps whenever anything is due:
///
/// - the log never passes its cap by more than the slack;
/// - promotion keeps pace: the tail above the last promotion stays inside `cap / PROMOTE_AHEAD` and one promotion, and
///   `promotedTo` advances as far as the log does, less that tail;
/// - the drain is idle at least 0.8 of `1 - r/2` of the time at `r` times the row's rate: about what a drain with
///   twice the row's rate in hand would be. The resume's bug (one object a step at the row's own rate) idled 16% at 1x
///   here against 48%.
///
/// The rates straddle the point where one archive range builds up between steps, where the resume at day 1.82 found
/// steps of one object each (125 entries a minute archived and 77 promoted against 129 applied). Then, at twice the
/// row, a backlog of 32 ranges lands at once, as after a leader change: the first step archives before it promotes,
/// and the drain's rate through the backlog is at least 1.5 times the input's. The rerun's constants (4 ranges a
/// promotion, one object an archive step) fail it (plants 27 and 28 in `tests/am1/b030split/plant.py`).
#[test]
fn the_drain_outruns_twice_the_rerun_s_log_rate_at_its_step_costs() {
    let rates = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
    let failures: Vec<String> = std::thread::scope(|sc| {
        let runs: Vec<_> = rates.iter().map(|&r| sc.spawn(move || drain_at(r, r == 2.0))).collect();
        runs.into_iter().filter_map(|t| t.join().expect("no panic").err()).collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// One rate of `the_drain_outruns_twice_the_rerun_s_log_rate_at_its_step_costs`, as `r` times the row's pushes.
fn drain_at(r: f64, backlog: bool) -> Result<(), String> {
    let mut b = Bed::new();
    let range_max = 6 * 1_700;
    let k = (log_archive::ARCHIVE_RANGE_MAX as f64) / range_max as f64;
    b.scale = Some(k);
    let cap = 64 * range_max;
    let promote_max = (log_archive::PROMOTE_MAX as f64 / k) as u64;
    let step = |b: &Bed| {
        let s =
            block_on(log_archive::step(b, &mut b.run.borrow_mut(), cap, range_max, promote_max)).expect("a drain step");
        b.truncate();
        s
    };
    let mut n = 0u32;
    while b.bytes(b.leader()) < cap {
        push_inline(&b, n, 1_400);
        n += 1;
    }
    snapshot(&b);
    // The drain catches up before the clock starts, as it had hosted before the rerun's load.
    while step(&b) != Step::Idle {}
    let fold = |b: &Bed| {
        let w = b.w.borrow();
        let m = &w.repo.members[b.leader()];
        let f = &m.group_fold().fold;
        (m.last_index().0, f.promoted().map_or(0, |p| p.to.0), f.archived().map_or(0, |a| a.to.0))
    };
    let tail = |b: &Bed| {
        let after = fold(b).1;
        b.stored(b.leader()).iter().filter(|e| e.index.0 > after).map(|e| row(e).len() as u64).sum::<u64>()
    };
    let rate = r * TWICE_THE_ROW_MB_S / 2.0;
    // The modeled time between pushes: each one's hosted bytes over the input rate.
    let gap = |b: &Bed| {
        let e = b.stored(b.leader()).last().map_or(0, |e| row(e).len()) as f64;
        e * k / 1e6 / rate * 1_000.0
    };
    let (end, mut next, mut idle, mut peak, mut worst) = (150_000.0, 0.0, 0.0, 0u64, 0u64);
    let (last0, promoted0, _) = fold(&b);
    b.clock.set(0.0);
    while b.clock.get() < end {
        while next <= b.clock.get() {
            push_inline(&b, n, 1_400);
            n += 1;
            next += gap(&b);
        }
        // The drain's entries are charged by the bed; the step's own CPU is not modeled.
        if step(&b) == Step::Idle {
            idle += next - b.clock.get();
            b.clock.set(next);
        }
        peak = peak.max(b.bytes(b.leader()));
        worst = worst.max(tail(&b));
    }
    let (last1, promoted1, _) = fold(&b);
    let ahead = cap / log_archive::PROMOTE_AHEAD;
    let bound = ahead + range_max * log_archive::PROMOTE_RANGES;
    let entry = row(b.stored(b.leader()).last().unwrap()).len() as u64;
    let idle_share = idle / end;
    let mut out = format!(
        "{r}x the row ({rate:.2} MB/s): {} entries applied, {} promoted; idle {:.0}%; peak log {peak} of a cap of \
         {cap}, worst unpromoted tail {worst} of {bound}",
        last1 - last0,
        promoted1 - promoted0,
        100.0 * idle_share
    );
    let mut bad = Vec::new();
    if peak > cap {
        bad.push("the log passed its cap");
    }
    if worst > bound || promoted1 - promoted0 + bound / entry < last1 - last0 {
        bad.push("promotion fell behind the log");
    }
    // At r times the row a drain with twice the row in hand idles 1 - r/2 of the time; a fifth of that is the
    // model's slack for the time a step's entries wait on one another.
    if idle_share < 0.8 * (1.0 - r / 2.0) {
        bad.push("the drain has less than about twice the row's rate in hand");
    }
    if backlog {
        let (from, t0) = (fold(&b).2, b.clock.get());
        for _ in 0..192 {
            push_inline(&b, n, 1_400);
            n += 1;
        }
        // A log far over its cap archives before it promotes ahead, however long the tail: only an archive truncates.
        let first = step(&b);
        if !matches!(first, Step::Archived { .. }) {
            bad.push("a log over its cap promoted before it archived");
        }
        while step(&b) != Step::Idle {}
        let all = b.w.borrow().repo.disks[0].log.clone();
        let to = fold(&b).2;
        let bytes: u64 = all.iter().filter(|e| e.index.0 > from && e.index.0 <= to).map(|e| row(e).len() as u64).sum();
        let through = bytes as f64 * k / 1e6 / ((b.clock.get() - t0) / 1_000.0);
        out += &format!("; a 32-range backlog drained at {through:.2} MB/s");
        if through < 1.5 * TWICE_THE_ROW_MB_S {
            bad.push("the backlog drained under 1.5 times twice the row");
        }
    }
    println!("drain at {out}");
    if bad.is_empty() { Ok(()) } else { Err(format!("{out}: {}", bad.join(", "))) }
}

/// A promotion of many megabytes reads its range in pieces of `PAUSE_EVERY` bytes and lets the member run between
/// them (`ArchiveHost::pause`), so a range of 8 archive ranges never holds the leader's loop for its whole decode and
/// hash. Entries written during a pause do not join the range out of order or twice: the promotion names exactly the
/// packs of the entries it covers, and starts right after the last one.
#[test]
fn a_large_promotion_reads_its_range_in_pieces_and_names_every_pack_once() {
    let b = Bed::new();
    for k in 0..24 {
        push(&b, k, 380_000);
    }
    snapshot(&b);
    let range_max = 1 << 20;
    // A tail of about 9 MB is over `cap / PROMOTE_AHEAD` and nothing is due to archive.
    let cap = 64 << 20;
    let s = block_on(log_archive::step(&b, &mut b.run.borrow_mut(), cap, range_max, log_archive::PROMOTE_MAX)).unwrap();
    let Step::Promoted { from, to, .. } = s else { panic!("{s:?}") };
    assert!(b.pauses.get() >= 2, "{} pauses for {} entries", b.pauses.get(), to.0 - from.0 + 1);
    let all = b.w.borrow().repo.disks[0].log.clone();
    let range: Vec<_> = all.iter().filter(|e| e.index >= from && e.index <= to).cloned().collect();
    let bytes: u64 = range.iter().map(|e| row(e).len() as u64).sum();
    assert!(bytes > range_max * 4 && bytes <= range_max * log_archive::PROMOTE_RANGES + 400_000, "{bytes}");
    assert_eq!(from, Index(1));
    assert_eq!(b.promoted.borrow().last().unwrap(), &log_archive::promotion_sums(&range));
}

/// The second resume's stall, at 0.5 to 2 times the row's rate: a drain run starts once the log passes the trigger,
/// archives down to the floor before it goes `Idle`, and the log never passes the cap, though an idle leader sums its
/// log only once a `SUM_EVERY_MS` and input goes on arriving through the wait. The bed models the site's cadence
/// (`workers/site/src/archive.rs`): steps one after another, each charged its entry and pacing as in
/// `the_drain_outruns_twice_the_rerun_s_log_rate_at_its_step_costs`; a run continued at once after `DRAIN_FOR_MS`
/// with its `Run`; and after `Idle` the next run a sum wait later. Its cap is 64 archive ranges, `LOG_MAX_BYTES / 16`
/// at hosted sizes, and its sum wait is `SUM_EVERY_MS / 16`, so a wait's input is the same share of the band as hosted.
/// It starts just under the trigger. On e9418153's rule (a run starts only over the cap and cuts below it per step)
/// the log passes the cap in every wait (plant 38), and with the trigger but without the run's hold (plant 39) a run
/// goes `Idle` above the floor.
#[test]
fn the_log_stays_under_its_cap_through_the_sum_wait() {
    let rates: Vec<f64> = match std::env::var("SUM_WAIT_RATE") {
        Ok(r) => vec![r.parse().expect("a rate")],
        Err(_) => vec![0.5, 1.0, 1.5, 2.0],
    };
    let failures: Vec<String> = std::thread::scope(|sc| {
        let runs: Vec<_> = rates.iter().map(|&r| sc.spawn(move || sum_wait_at(r))).collect();
        runs.into_iter().filter_map(|t| t.join().expect("no panic").err()).collect()
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The site's sum wait and run length (`workers/site/src/archive.rs`, `SUM_EVERY_MS`, `DRAIN_FOR_MS`).
const SUM_EVERY_MS: f64 = 60_000.0;
const DRAIN_FOR_MS: f64 = 90_000.0;

fn sum_wait_at(r: f64) -> Result<(), String> {
    let mut b = Bed::new();
    let range_max = 6 * 1_700;
    let k = (log_archive::ARCHIVE_RANGE_MAX as f64) / range_max as f64;
    b.scale = Some(k);
    let scale: f64 = std::env::var("SUM_WAIT_SCALE").map_or(4.0, |v| v.parse().unwrap());
    let cap = (graftyard_fold::LOG_MAX_BYTES as f64 / k / scale) as u64;
    let wait = SUM_EVERY_MS / scale;
    let promote_max = (log_archive::PROMOTE_MAX as f64 / k) as u64;
    let step = |b: &Bed| {
        let s = block_on(log_archive::step(b, &mut b.run.borrow_mut(), cap, range_max, promote_max)).expect("a step");
        b.truncate();
        s
    };
    let total = |b: &Bed| {
        let m = b.leader();
        let after = b.w.borrow().repo.members[m].group_fold().fold.archived().map_or(0, |a| a.to.0);
        b.sum_after(m, after)
    };
    let mut n = 0u32;
    while b.bytes(b.leader()) < log_archive::trigger(cap) {
        push_inline(&b, n, 1_400);
        n += 1;
    }
    snapshot(&b);
    // Promoted up to the log's head, as the rerun was; then pushes take the log over the trigger during the wait.
    let mut promoting = 0;
    while block_on(log_archive::step(&b, &mut Run::default(), cap, range_max, promote_max)).unwrap() != Step::Idle {
        promoting += 1;
        assert!(promoting < 100, "the seed's promotions do not end");
    }
    let rate = r * TWICE_THE_ROW_MB_S / 2.0;
    let gap = |b: &Bed| {
        let e = b.stored(b.leader()).last().map_or(0, |e| row(e).len()) as f64;
        e * k / 1e6 / rate * 1_000.0
    };
    let (end, mut next, mut peak, mut runs, mut bad) = (300_000.0, 0.0f64, 0u64, 0u32, Vec::new());
    let (mut idle_short, mut short) = (0u32, 0u64);
    b.clock.set(0.0);
    let mut sum_at = wait;
    let feed = |b: &Bed, n: &mut u32, next: &mut f64, peak: &mut u64| {
        while *next <= b.clock.get() {
            push_inline(b, *n, 1_400);
            *n += 1;
            *next += gap(b);
        }
        // Only pushes in between, so the log is at its largest after the last.
        *peak = (*peak).max(total(b));
    };
    while b.clock.get() < end {
        // Idle until the next sum, input arriving all along.
        while b.clock.get() < sum_at {
            b.clock.set(next.min(sum_at));
            feed(&b, &mut n, &mut next, &mut peak);
        }
        // One run: steps until `Idle`, each run continued at once after `DRAIN_FOR_MS` with its `Run` kept. A run
        // that saw the log over the trigger must archive down to the floor (`reached`) before it goes `Idle`.
        let began = b.clock.get();
        let (mut over, mut low) = (false, u64::MAX);
        loop {
            over |= total(&b) > log_archive::trigger(cap);
            let s = step(&b);
            // The log right after an archive step, before the input that arrived while it ran.
            if matches!(s, Step::Archived { .. }) {
                low = low.min(total(&b));
            }
            feed(&b, &mut n, &mut next, &mut peak);
            if s == Step::Idle {
                break;
            }
            if b.clock.get() > end + DRAIN_FOR_MS {
                return Err(format!("{r}x the row: a run that never goes Idle"));
            }
            if b.clock.get() >= began + DRAIN_FOR_MS {
                b.charge(200.0);
            }
        }
        runs += 1;
        // Within the bytes of the run's own last entries.
        if over && low > log_archive::floor(cap) + range_max / 2 {
            idle_short += 1;
            short = short.max(low - log_archive::floor(cap));
        }
        sum_at = b.clock.get() + wait;
    }
    let out = format!(
        "{r}x the row: {runs} runs in {:.0} modeled s; peak log {peak} against a cap of {cap} (trigger {}, floor {}); \
         {idle_short} runs over the trigger went Idle short of the floor, by up to {short}",
        end / 1_000.0,
        log_archive::trigger(cap),
        log_archive::floor(cap)
    );
    println!("sum wait at {out}");
    if peak > cap {
        bad.push("the log passed its cap");
    }
    if idle_short > 0 {
        bad.push("a run over the trigger went Idle before it reached the floor");
    }
    if runs < 2 {
        bad.push("fewer than two runs: the wait was never crossed");
    }
    if bad.is_empty() { Ok(()) } else { Err(format!("{out}: {}", bad.join(", "))) }
}

/// A pushed pack of `bytes` stored in the buckets: its entry's row is a pointer of about a hundred bytes.
fn push_stored(b: &Bed, k: u32, bytes: u64) {
    b.sizes.borrow_mut().insert(Digest([k as u8; 32]), bytes);
    let ev = RepoEvent::Refs {
        push: RequestId(Ulid(u128::from(k) << 32 | 7)),
        actor: None,
        updates: vec![up(&format!("refs/heads/s{k}"), None, Some(oid(k)))],
        pack: Some(PackRef::Stored {
            id: PackId(Ulid(u128::from(k) << 64 | 1)),
            checksum: Digest([k as u8; 32]),
            bytes,
            sites: SiteSet(0b111),
        }),
    };
    b.w.borrow_mut().record(vec![ev]);
}

/// Promote-ahead counts the pack bytes above the last promotion, stored packs included, not the log's row bytes. A
/// network made only of stored pushes (B0-34's seed, repo:131296: 257 packs of about 10 MB, 2.62 GB, in a 294-entry
/// log) never passed `cap / PROMOTE_AHEAD` of rows, so it never promoted, and every cold rehydrate re-indexed every
/// pushed pack (`tests/am1/results/lm1-rows-m3f.md`, "Stored packs and their index"). Here 40 stored pushes of a
/// fifth of the bound each, with the log's rows far under it, promote, in ranges that each fit `PROMOTE_MAX`.
#[test]
fn stored_pushes_alone_promote_ahead_once_their_pack_bytes_pass_the_bound() {
    let b = Bed::new();
    let cap = 1_000 * CAP;
    let ahead = cap / log_archive::PROMOTE_AHEAD;
    snapshot(&b);
    let pack = ahead / 5;
    let mut promotions = Vec::new();
    for k in 0..40 {
        push_stored(&b, k, pack);
        for _ in 0..20 {
            match block_on(log_archive::step(&b, &mut b.run.borrow_mut(), cap, CAP, log_archive::PROMOTE_MAX)).unwrap()
            {
                Step::Idle => break,
                Step::Promoted { from, to, .. } => promotions.push((from.0, to.0)),
                Step::Archived { .. } => panic!("nothing is due under a cap of {cap}"),
                Step::Rolled { .. } => panic!("this bed's promoted packs are young"),
                Step::GcStarted { .. } | Step::Collected { .. } => panic!("GC is off on this bed"),
            }
        }
        let unpromoted = b.view().unwrap().unpromoted;
        assert!(unpromoted <= ahead + pack, "push {k}: {unpromoted} pack bytes above the last promotion");
    }
    assert!(b.bytes(b.leader()) < ahead / 100, "the rows alone stay far under the bound");
    assert!(promotions.len() >= 5, "{promotions:?}");
    assert!(promotions.windows(2).all(|p| p[1].0 == p[0].1 + 1), "{promotions:?}");
    // Each promotion names the stored packs of its range.
    assert!(b.promoted.borrow().iter().all(|s| !s.is_empty()));
}

/// Promote-ahead is no client's work: its `/promote` is a warm call, so on a stopped shard it promotes nothing and the
/// step is idle, and the next step on a running shard promotes the same range. A due range, which the log cannot
/// archive past without, is a client's call and starts the shard. Promote-ahead as a client started every stopped
/// shard of an old group that woke with a tail above the bound and kept it warm a day: 19 containers on idle
/// `graft-m2b` (`tests/am1/results/lm1-memory.md`, round 28).
#[test]
fn promote_ahead_starts_no_stopped_shard_and_a_due_range_does() {
    let b = Bed::new();
    let cap = 1_000 * CAP;
    let ahead = cap / log_archive::PROMOTE_AHEAD;
    snapshot(&b);
    for k in 0..8 {
        push_stored(&b, k, ahead / 4);
    }
    assert!(b.view().unwrap().unpromoted > ahead, "promote-ahead has work");
    b.running.set(false);
    let step = || block_on(log_archive::step(&b, &mut b.run.borrow_mut(), cap, CAP, log_archive::PROMOTE_MAX)).unwrap();
    assert_eq!(step(), Step::Idle, "a stopped shard: promote-ahead skips");
    assert_eq!(*b.warm.borrow(), [true], "promote-ahead asked as a warm call");
    assert!(b.promoted.borrow().is_empty() && !b.running.get(), "and started nothing");
    assert!(b.w.borrow().repo.members[b.leader()].group_fold().fold.promoted().is_none(), "no `Promoted` recorded");
    // The shard runs again (a client's push, say): the same range promotes, from entry 1.
    b.running.set(true);
    let Step::Promoted { from, .. } = step() else { panic!("a running shard promotes ahead") };
    assert_eq!(from.0, 1);
    assert!(b.warm.borrow().iter().all(|w| *w));
    // A due range is not promote-ahead: over a small cap its promotion is a client's call, which starts a stopped
    // shard.
    let d = Bed::new();
    for k in 0..60 {
        push(&d, k, 1_500);
    }
    snapshot(&d);
    d.running.set(false);
    let s = block_on(log_archive::step(&d, &mut d.run.borrow_mut(), CAP, CAP / 5, log_archive::PROMOTE_MAX)).unwrap();
    assert!(matches!(s, Step::Promoted { .. }), "{s:?}");
    assert_eq!(*d.warm.borrow(), [false], "a due range's promotion is no warm call");
    assert!(d.running.get(), "and starts the shard");
}

/// `retire-sticks`: a due range whose promotion fails the same way every time backs off, and its retries start no
/// stopped shard. On graft-m1, `repo:1048577`'s revived 4-entry log met a stale marker naming entry 504: each alarm's
/// retry of range (1, 4) posted `/promote?warm=start` to every site's shard, started all three containers, and failed
/// "entry 504 of a marker was not answered" (Workers Logs, site a, 2026-11-20 10:43:05Z and 10:51:02Z).
#[test]
fn a_promotion_that_keeps_failing_backs_off_and_starts_no_stopped_shard_again() {
    let b = Bed::new();
    for k in 0..60 {
        push(&b, k, 1_500);
    }
    snapshot(&b);
    let failed = "repo:7: entry 504 of a marker was not answered";
    *b.fail.borrow_mut() = Some(failed.into());
    b.running.set(false);
    let step = || block_on(log_archive::step(&b, &mut b.run.borrow_mut(), CAP, CAP / 5, log_archive::PROMOTE_MAX));
    assert_eq!(step(), Err(failed.into()), "the first try of a due range");
    assert_eq!(*b.warm.borrow(), [false], "starts the stopped shard, as before");
    // The next alarms, a minute apart on main, find the range in its backoff: no shard call at all.
    b.wall.set(log_archive::RETRY_FIRST_MS - 1);
    assert_eq!(step(), Ok(Step::Idle));
    assert_eq!(b.warm.borrow().len(), 1, "no retry inside the backoff");
    // The containers were torn down. Past the backoff the retry is a warm call: skipped, and nothing started.
    b.running.set(false);
    b.wall.set(log_archive::RETRY_FIRST_MS);
    assert_eq!(step(), Ok(Step::Idle));
    assert_eq!(*b.warm.borrow(), [false, true]);
    assert!(!b.running.get(), "a retry started a stopped shard");
    // Hours of alarms with the failure unchanged: a stopped shard is started only once every RESTART_EVERY_MS, and
    // the backoff doubles up to RETRY_MAX_MS while the shards run.
    // For the first two hours a client keeps the shards running, so the warm retries reach them and fail too; a
    // failed warm retry is no start, and the next start still comes RESTART_EVERY_MS after the first.
    let (mut starts, mut calls, mut first_restart) = (0, 0, None);
    let hours = 24 * 3_600_000;
    for t in (log_archive::RETRY_FIRST_MS..hours).step_by(60_000) {
        b.wall.set(t);
        let client = t < 2 * 3_600_000;
        b.running.set(b.running.get() || client);
        let before = b.warm.borrow().len();
        let _ = step();
        let w = b.warm.borrow();
        if w.len() > before {
            calls += 1;
            if !w[w.len() - 1] {
                starts += 1;
                first_restart.get_or_insert(t);
            }
        }
        drop(w);
        // The shard a start brought up lapses before the next one (`promote-lapse`).
        if !client && (!b.running.get() || t % (10 * 60_000) == 0) {
            b.running.set(false);
        }
    }
    let r = first_restart.expect("no restart in a day");
    assert!(
        (log_archive::RESTART_EVERY_MS..=log_archive::RESTART_EVERY_MS + log_archive::RETRY_MAX_MS).contains(&r),
        "the first restart came at {r} ms, not RESTART_EVERY_MS after the first start"
    );
    // The first try started the shards at 0; a day holds three more restarts, each a little past its 6 h.
    let most_starts = (hours / log_archive::RESTART_EVERY_MS) as usize;
    assert!((most_starts - 1..most_starts).contains(&starts), "{starts} restarts in a day, want {}", most_starts - 1);
    assert!(calls <= 1 + (hours / log_archive::RETRY_FIRST_MS) as usize / 2, "{calls} calls in a day");
    // The failure clears: the next retry past its backoff, on a running shard, promotes the same range from entry 1.
    *b.fail.borrow_mut() = None;
    b.running.set(true);
    b.wall.set(hours + log_archive::RETRY_MAX_MS);
    let Ok(Step::Promoted { from, .. }) = step() else { panic!("the range never promoted once its failure cleared") };
    assert_eq!(from, Index(1));
}

/// The promote-ahead trigger against push rates, on a virtual clock: stored pushes arrive at a rate, and each
/// promotion takes its pack bytes at the shard's measured promotion rate. The rate is an estimate from the hosted
/// index-pack rate of thin pushed packs, 1.4 to 1.55 MB/s (repo:131296 on m29, `tests/am1/results/lm1-rows-m3f.md`,
/// "Stored packs and their index"), since a promotion's validate indexes the same bytes; it is not yet measured hosted.
/// Below the rate the tail above the last promotion stays within the bound plus one promotion. Above it, as B0-31's
/// agents at about 4 MB/s are, the tail grows at the difference, and the trigger stays bounded: every promotion takes
/// at most `PROMOTE_MAX` of packs, so one step holds the archive run at most `PROMOTE_MAX` over the rate, under its
/// `STEP_FOR`. That growth is the `DECISIONS.md` flip to shard-streamed promotion ("Promote-ahead counts pack bytes").
#[test]
fn promotion_keeps_up_below_its_rate_and_stays_bounded_above_it() {
    // Measured on git/git's first-parent history, 30 thin pushes of 100 commits (29.2 MB) promoted at once, on 4 CPUs:
    // `pack-objects` 4.65 s and the validate's threaded `index-pack` 6.50 s, so 2.62 MB/s of pushed bytes
    // (`tests/am1/results/lm1-rows-m3f.md`, "Promotion rate"). Above it the tail grows; B0-31's agents staged about 4.
    const RATE: f64 = 2.62e6;
    const PACK: u64 = 1 << 20;
    let mut out = Vec::new();
    for push_rate in [1.0e6, 2.0e6, 4.0e6, 6.0e6] {
        let b = Bed::new();
        b.rate.set(RATE);
        let cap = 4_000 * CAP;
        let ahead = cap / log_archive::PROMOTE_AHEAD;
        snapshot(&b);
        let gap_ms = PACK as f64 * 1_000.0 / push_rate;
        let (mut next_push, mut k, mut worst_step_ms, mut tail_end) = (0.0f64, 0u32, 0.0f64, 0u64);
        let end_ms = 600_000.0;
        while b.clock.get() < end_ms {
            // Every push due by now, then one alarm step.
            while next_push <= b.clock.get() {
                push_stored(&b, k, PACK);
                k += 1;
                next_push += gap_ms;
            }
            let t0 = b.clock.get();
            match block_on(log_archive::step(&b, &mut b.run.borrow_mut(), cap, CAP, log_archive::PROMOTE_MAX)).unwrap()
            {
                Step::Idle => b.clock.set(next_push),
                Step::Promoted { .. } => worst_step_ms = worst_step_ms.max(b.clock.get() - t0),
                Step::Archived { .. } => panic!("nothing is due under a cap of {cap}"),
                Step::Rolled { .. } => panic!("this bed's promoted packs are young"),
                Step::GcStarted { .. } | Step::Collected { .. } => panic!("GC is off on this bed"),
            }
            tail_end = b.view().unwrap().unpromoted;
        }
        let one = log_archive::PROMOTE_MAX as f64 * 1_000.0 / RATE;
        assert!(worst_step_ms <= one + 1.0, "{push_rate}: a promotion step took {worst_step_ms} ms");
        if push_rate < RATE {
            assert!(
                tail_end <= ahead + log_archive::PROMOTE_MAX + PACK,
                "{push_rate} B/s: {tail_end} pack bytes above the last promotion, bound {ahead}"
            );
        } else {
            // Behind by about the difference over the run, less what the bound absorbs.
            let behind = (push_rate - RATE) * end_ms / 1_000.0;
            assert!(tail_end as f64 > behind * 0.5, "{push_rate} B/s: {tail_end} above, expected about {behind}");
        }
        out.push((push_rate / 1e6, tail_end / 1_000_000, worst_step_ms as u64));
    }
    println!(
        "promotion at {RATE} B/s over 600 s: (push MB/s, MB above the last promotion at the end, longest step ms) {out:?}"
    );
}

/// F172: the leader's archive view is not O(stored log) a minute. `LogTally` folds in only committed rows it has not
/// read, so after a 10,000-row log is tallied once, a view with 6 more committed rows reads those 6 (and any
/// uncommitted tail, which it reads again next time), and still equals a recount from scratch. A new archive or
/// promotion starts it again; rows above commit are never kept.
#[test]
fn the_archive_view_reads_only_the_rows_since_its_last_view_and_equals_a_recount() {
    use log_archive::LogTally;
    let len = |i: u64| 100 + i % 7;
    let log = |n: u64| (1..=n).map(|i| (Index(i), len(i), None)).collect::<Vec<_>>();
    let scratch = |rows: &[(Index, u64, Option<Vec<u8>>)], archived: u64, promoted: u64, bound: u64| {
        let total = rows.iter().filter(|r| r.0.0 > archived).map(|r| r.1).sum::<u64>();
        let up =
            log_archive::pack_bytes_above(rows.iter().filter(|r| r.0.0 > promoted).map(|r| (r.1, r.2.clone())), bound);
        (total, up)
    };
    let read = std::cell::Cell::new(0u64);
    let term = std::cell::Cell::new(3u64);
    let view = |t: &mut LogTally, rows: &[(Index, u64, Option<Vec<u8>>)], a: u64, p: u64, commit: u64, bound: u64| {
        t.view(term.get(), Index(a), Index(p), Index(commit), bound, |after: Index| {
            let v: Vec<_> = rows.iter().filter(|r| r.0 > after).cloned().collect();
            read.set(read.get() + v.len() as u64);
            v
        })
    };
    let bound = u64::MAX;
    let mut t = LogTally::default();
    let rows = log(10_000);
    assert_eq!(view(&mut t, &rows, 0, 0, 10_000, bound), scratch(&rows, 0, 0, bound));
    assert_eq!(read.replace(0), 10_000, "the first view reads the whole log");
    // A minute on, 6 more committed entries: 6 rows read, the same answer as a recount.
    let rows = log(10_006);
    assert_eq!(view(&mut t, &rows, 0, 0, 10_006, bound), scratch(&rows, 0, 0, bound));
    assert_eq!(read.replace(0), 6, "only the rows since the last view");
    // Rows above commit are counted in this view and read again in the next, never kept.
    let rows = log(10_010);
    assert_eq!(view(&mut t, &rows, 0, 0, 10_007, bound), scratch(&rows, 0, 0, bound));
    assert_eq!(read.replace(0), 4);
    let mut shorter = log(10_008);
    shorter[10_007].1 = 999;
    assert_eq!(view(&mut t, &shorter, 0, 0, 10_008, bound), scratch(&shorter, 0, 0, bound), "a replaced tail");
    assert_eq!(read.replace(0), 1, "from the last committed row it kept");
    // An archive through 5,000 and a promotion through 8,000 each start the tally again.
    let rows: Vec<_> = log(10_008).into_iter().filter(|r| r.0.0 > 5_000).collect();
    assert_eq!(view(&mut t, &rows, 5_000, 0, 10_008, bound), scratch(&rows, 5_000, 0, bound));
    assert_eq!(read.replace(0), 5_008, "a new archive recounts from it");
    assert_eq!(view(&mut t, &rows, 5_000, 8_000, 10_008, bound), scratch(&rows, 5_000, 8_000, bound));
    assert_eq!(read.replace(0), 5_008, "a new promotion recounts");
    // A new leadership recounts: the member may have installed a snapshot while it followed.
    term.set(4);
    assert_eq!(view(&mut t, &rows, 5_000, 8_000, 10_008, bound), scratch(&rows, 5_000, 8_000, bound));
    assert_eq!(read.replace(0), 5_008, "a new term recounts");
    // Promote-ahead's bound: past it, the walk stops counting pack bytes, as `pack_bytes_above` does.
    let mut t = LogTally::default();
    let rows = log(2_000);
    assert_eq!(view(&mut t, &rows, 0, 0, 2_000, 5_000), scratch(&rows, 0, 0, 5_000));
    let rows = log(2_003);
    assert_eq!(view(&mut t, &rows, 0, 0, 2_003, 5_000), scratch(&rows, 0, 0, 5_000));
}

/// Object GC on the archive alarm's step (`decisions/DECISIONS.md`, "`object-gc`"): nothing while `GRAFTYARD_GC` is
/// off; `Start` once; a run promotes the tail above the last promotion first and collects only once that `Promoted`
/// committed, consuming every stored pack the set holds; a run a ref move overtook is refused by the real followers'
/// `verify` and the next step reads again; and a quiet chain is not repacked again.
#[test]
fn the_leader_promotes_the_tail_then_collects_and_a_raced_run_is_read_again() {
    let mut b = Bed::new();
    snapshot(&b);
    // Under promote-ahead's bound (`cap / PROMOTE_AHEAD`), so only GC promotes them.
    push_stored(&b, 1, 500);
    push_inline(&b, 2, 300);
    let cap = 1_000 * CAP;
    let step = |b: &Bed| block_on(log_archive::step(b, &mut b.run.borrow_mut(), cap, CAP, log_archive::PROMOTE_MAX));
    assert_eq!(step(&b).unwrap(), Step::Idle, "GC is off until the site turns it on");
    b.gc = Some("1");
    assert!(matches!(step(&b).unwrap(), Step::GcStarted { .. }));
    // The tail is promoted first, by GC: no `/gc` call before that `Promoted` commits.
    let s = step(&b).unwrap();
    assert!(matches!(s, Step::Promoted { .. }), "{s:?}");
    assert!(b.gc_calls.borrow().is_empty());
    // A push lands during the run's read: `verify` refuses the `Collect` for its stale move count.
    b.gc_race.set(true);
    let raced = step(&b);
    assert!(raced.is_err(), "{raced:?}");
    let fold = |b: &Bed| b.w.borrow().repo.members[b.leader()].group_fold().fold.clone();
    assert!(graftyard_git::gc::last(&*fold(&b).core).is_none(), "the raced run committed nothing");
    // The pushed ref names no pack, so the run reads again at once without promoting, and commits.
    let s = step(&b).unwrap();
    let Step::Collected { read_at, .. } = s else { panic!("{s:?}") };
    let calls = b.gc_calls.borrow().clone();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].read_at > calls[0].read_at && calls[1].moves == calls[0].moves + 1, "{calls:?}");
    assert_eq!(calls[1].read_at, read_at);
    let promoted = fold(&b).promoted().unwrap().pack.stored_id().unwrap();
    assert_eq!(calls[1].consumed, vec![promoted], "the run consumes the set: the tail's promotion");
    assert!(calls[1].roots.contains(&oid(7_000)), "the raced push's tip is a root");
    let (live, ..) = graftyard_git::gc::last(&*fold(&b).core).unwrap();
    assert!(b.marked.borrow().iter().any(|(p, _)| *p == live), "the live pack is marked Committed");
    // Every GC entry the followers applied: `Start` in 32.45 and the `Collect` in the GC guard.
    let formats: Vec<Format> = b
        .records
        .borrow()
        .iter()
        .filter(|(_, evs)| matches!(evs.first(), Some(RepoEvent::Gc(_))))
        .map(|(f, _)| *f)
        .collect();
    let (gc, guard) = (graftyard_git::gc::REPO_FORMAT_GC, graftyard_git::gc::REPO_FORMAT_GC_GUARD);
    assert_eq!(formats, vec![gc, guard, guard]);
    // A day after the run (its entry's time), nothing moved: no run.
    let (_, _, at) = graftyard_git::gc::last(&*fold(&b).core).unwrap();
    b.wall.set(at.0 + graftyard_git::gc::GC_EVERY_MS);
    assert_eq!(step(&b).unwrap(), Step::Idle, "a quiet chain is not repacked again");
}
