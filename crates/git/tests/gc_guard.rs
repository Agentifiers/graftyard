//! M7-WP12's GC push guard (`graftyard_git::repo::Push::walked`, format 32.53; `decisions/DECISIONS.md`, "`object-gc`",
//! the push side) on the real members of `common`: after an expiring `Collect`, a push that names objects is refused
//! unless the disk that validated it had caught up past that run, a push of deletes alone is not, and every committed
//! entry, those before GC and the refused pushes' neighbours included, passes a fresh follower's `verify`.

mod common;
use common::*;

use graftyard_git::gc::{Collect, GcEvent, REPO_FORMAT_GC, REPO_FORMAT_GC_GUARD};
use graftyard_git::repo::{Push, gc_packs};
use graftyard_git::{PackId, Promoted};
use graftyard_types::Index;

fn stored(n: u128) -> PackRef {
    PackRef::Stored {
        id: PackId(Ulid(n)),
        checksum: graftyard_types::Digest([n as u8; 32]),
        bytes: 100,
        sites: graftyard_types::SiteSet(7),
    }
}

/// GC from `Start` to an expiring `Collect`, recorded as a leader of this release records them, a day apart past
/// GC's first `RESTORE_WINDOW`: the index of the `Collect` that expired a generation.
fn expire(w: &mut World) -> Index {
    const DAY: u64 = 86_400_000;
    w.record_in(REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    let start = w.fold().core.clone();
    assert!(graftyard_git::gc::start(&*start).is_some());
    let leader_index = |w: &mut World| {
        let l = w.repo.leader();
        w.repo.members[l.0 as usize].state().applied
    };
    let promoted = |w: &mut World, n: u128| {
        let from = w.fold().promoted().map_or(Index(1), |p| Index(p.to.0 + 1));
        let to = leader_index(w);
        w.record_in(REPO_FORMAT_GC, vec![RepoEvent::Promoted(Promoted { from, to, pack: stored(n) })]);
    };
    promoted(w, 1);
    let collect = |w: &mut World, live: u128, cruft: Option<u128>, expire: Vec<Index>| {
        let f = w.fold();
        let consumed: Vec<PackId> = gc_packs(&*f.core);
        let ev = Collect {
            read_at: leader_index(w),
            moves: graftyard_git::gc::moves(&*f.core),
            consumed,
            live: stored(live),
            cruft: cruft.map(stored),
            expire,
        };
        w.record_in(REPO_FORMAT_GC_GUARD, vec![RepoEvent::Gc(GcEvent::Collect(Box::new(ev)))]);
        leader_index(w)
    };
    let first = collect(w, 10, Some(11), Vec::new());
    w.now = Timestamp(w.now.0 + 40 * DAY);
    let at = collect(w, 12, None, vec![first]);
    assert_eq!(graftyard_git::gc::expired_at(&*w.fold().core), Some(at));
    at
}

fn guarded(mut p: Push, walked: Option<u64>) -> RepoCmd {
    p.walked = walked.map(Index);
    p.request = RequestId(Ulid(0));
    RepoCmd::Push(p)
}

/// The push form: 32.53 wraps the inner form with `walked`, alone and inside 32.55, and round-trips.
#[test]
fn the_guard_form_wraps_the_inner_form_and_round_trips() {
    use graftyard_git::repo::{AuditMark, REPO_FORMAT_AUDIT, WireError};
    use graftyard_raft::Command;
    let bare = push(user(WRITER), vec![up("refs/heads/x", None, Some(oid(2)))], &[]);
    let inner = bare.format();
    let mut p = bare.clone();
    p.walked = Some(Index(0x0102));
    assert_eq!((p.format(), p.inner_format()), (REPO_FORMAT_GC_GUARD, inner));
    let w = p.to_wire();
    let mut want = vec![0x00, 0x20, 0x00, REPO_FORMAT_GC_GUARD.version as u8, 0x00, 0x20];
    want.extend_from_slice(&inner.version.to_be_bytes());
    want.extend_from_slice(&0x0102u64.to_be_bytes());
    want.extend_from_slice(&bare.to_wire()[4..]);
    assert_eq!(w, want, "32.53, the inner format, walked, then the inner bytes unchanged");
    assert_eq!(Push::from_wire(&w), Ok(p.clone()));
    // Inside 32.55: the audit wrapper names 32.53 as the form it wraps.
    let mut m = p.clone();
    m.audit = Some(AuditMark { session_header: true });
    assert_eq!((m.format(), m.guard_format()), (REPO_FORMAT_AUDIT, REPO_FORMAT_GC_GUARD));
    let mw = m.to_wire();
    assert_eq!(&mw[4..8], &w[..4]);
    assert_eq!(&mw[9..], &w[4..], "32.55 wraps 32.53's bytes unchanged");
    assert_eq!(Push::from_wire(&mw), Ok(m));
    // 32.53 around 32.53, or around 32.55, is malformed: each wraps only what is inside it.
    let mut twice = w[..4].to_vec();
    twice.extend_from_slice(&w);
    assert!(matches!(Push::from_wire(&twice), Err(WireError::Malformed(_))));
    let mut around = w.clone();
    around[6..8].copy_from_slice(&REPO_FORMAT_AUDIT.version.to_be_bytes());
    assert!(Push::from_wire(&around).is_err());
    // A push without `walked` keeps its bytes.
    assert_eq!(Push::from_wire(&bare.to_wire()).map(|q| q.walked), Ok(None));
}

/// Before an expiring `Collect` the guard refuses nothing; after it, a push that names objects is refused unless its
/// disk walked past the run, a push in a form without `walked` counts as 0, a push of deletes alone goes through, and
/// a re-send with a caught-up disk commits. Every committed entry replays through a fresh follower.
#[test]
fn a_push_validated_behind_an_expiring_collect_is_refused_and_history_replays() {
    let mut w = World::new();
    // Committed before GC, in the old forms: no guard to meet.
    let a = |n| up("refs/heads/a", Some(oid(n)), Some(oid(n + 1)));
    w.commit(RepoCmd::Push(push(user(WRITER), vec![up("refs/heads/a", None, Some(oid(2)))], &[]))).unwrap();
    let pre = w.commit(guarded(push(user(WRITER), vec![a(2)], &[]), Some(0)));
    assert!(matches!(pre, Ok(RepoOut::Push(_))), "no expiring run yet, so walked 0 is enough: {pre:?}");
    let at = expire(&mut w);
    let behind = w.commit(guarded(push(user(WRITER), vec![a(3)], &[]), Some(at.0 - 1)));
    assert!(
        matches!(behind, Err(RepoErr::Push(PushErr::GcBehind { walked, expired })) if walked.0 == at.0 - 1 && expired == at),
        "{behind:?}"
    );
    let old = w.commit(guarded(push(user(WRITER), vec![a(3)], &[]), None));
    assert!(matches!(old, Err(RepoErr::Push(PushErr::GcBehind { .. }))), "an old form counts as walked 0: {old:?}");
    // A delete names no object.
    let mut del = push(user(WRITER), vec![up("refs/heads/a", Some(oid(3)), None)], &[]);
    del.pack = None;
    assert!(matches!(w.commit(guarded(del, None)), Ok(RepoOut::Push(_))));
    // Validated on a disk caught up past the run: it commits.
    let ok = w.commit(guarded(push(user(WRITER), vec![up("refs/heads/a", None, Some(oid(9)))], &[]), Some(at.0)));
    assert!(matches!(ok, Ok(RepoOut::Push(_))), "{ok:?}");
    assert_eq!(w.get("refs/heads/a"), Some(oid(9)));

    let l = w.repo.leader();
    let m = &w.repo.members[l.0 as usize];
    let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(REPO, AccountId(DbId(OWNER))));
    let (mut guard, mut older) = (0, 0);
    for (i, e) in m.log().iter().enumerate() {
        let view = graftyard_raft::FoldView {
            fold: &fold.fold,
            id_block: fold.id_block(),
            unapplied: &[],
            index: e.index,
            prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
            boot: m.digests()[0],
            reads: &repo_reads(),
            release: config(ChainId::Repo(REPO), SITES[1], repo_reads()).release,
        };
        graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("entry {:?}: {r:?}", e.index));
        guard += usize::from(e.format == REPO_FORMAT_GC_GUARD);
        older += usize::from(e.format < REPO_FORMAT_GC);
        fold.apply(e);
    }
    assert!(guard >= 4, "both Collects and the guarded pushes replayed: {guard}");
    assert!(older >= 3, "entries before GC replayed: {older}");
}
