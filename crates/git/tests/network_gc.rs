//! F229's network GC (`decisions/DECISIONS.md`, "`network-gc`") on the real members of `common`: a root `repo:7`
//! and its fork `repo:70`, each its own three `Member<RepoCmd>`, whose leaders read each other through `fresh` once
//! per entry (`Ident::bases` holds what a `Repo(..)` dep answers, `Ident::networks` the network chain's list).
//!
//! - The confirming run's refusals (`GcCmd::Collect`): a member list that changed, a member move after the read, a
//!   consumed member pack the member no longer holds, and a confirming run whose member read predates or misses its
//!   `Seen`.
//! - The fork push guard: before any expiring network run any `walked` passes; after one, below it is refused; a
//!   `Seen` at or past it holds a later push to it whatever that push's own root dep read (the `READ_AHEAD` case).
//! - The lost-race interleaving: a fork push decided on a root read from before the expiring run commits after it,
//!   and the run's consumed packs stay held until the confirming run commits.
//! - The replay: every committed entry of both chains passes a fresh follower's `verify`.

mod common;
use common::*;

use graftyard_git::gc::{
    self, Collect, GcCmd, GcErr, GcEvent, MemberRead, NetworkCollect, NetworkStep, REPO_FORMAT_GC,
    REPO_FORMAT_GC_GUARD, REPO_FORMAT_GC_NETWORK,
};
use graftyard_git::repo::Push;
use graftyard_git::{PackId, Promoted};
use graftyard_identity::NetworkRows;
use graftyard_types::{Index, NetworkId};

const FORK: RepoId = RepoId(DbId(70));
const DAY: u64 = 86_400_000;

fn stored(n: u128) -> PackRef {
    PackRef::Stored {
        id: PackId(Ulid(n)),
        checksum: graftyard_types::Digest([n as u8; 32]),
        bytes: 100,
        sites: graftyard_types::SiteSet(7),
    }
}

fn id(n: u128) -> PackId {
    PackId(Ulid(n))
}

fn leader_index(w: &World) -> Index {
    let l = w.repo.leader();
    w.repo.members[l.0 as usize].state().applied
}

/// Root and fork with GC started on both, a stored promotion on each, and the network chain listing the fork.
fn net_world() -> World {
    let mut w = World::new();
    let grant = AuthzEvent::Grant {
        repo: FORK,
        grantee: UserId(AccountId(DbId(WRITER))),
        permission: Some(graftyard_identity::RepoPermission::Write),
    };
    w.ident.owner.apply(&grant);
    w.record_in(REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    promote(&mut w, 1);
    w.add_repo(FORK);
    w.switch(FORK);
    let genesis = RepoEvent::Genesis {
        owner: AccountId(DbId(OWNER)),
        network: NetworkId::of_root(REPO),
        name: graftyard_identity::RepoName::parse("r").unwrap(),
        fork_of: Some((REPO, Index(3))),
    };
    w.record_in(graftyard_git::issue_ops::call::REPO_FORMAT_FORKS, vec![genesis]);
    w.record_in(REPO_FORMAT_GC, vec![RepoEvent::Gc(GcEvent::Start)]);
    promote(&mut w, 2);
    w.switch(REPO);
    let mut forks = std::collections::BTreeMap::new();
    forks.insert(FORK, REPO);
    w.ident.networks = vec![NetworkRows { network: Some(NetworkId::of_root(REPO)), forks }];
    refresh(&mut w);
    w
}

fn promote(w: &mut World, n: u128) {
    let from = w.fold().promoted().map_or(Index(1), |p| Index(p.to.0 + 1));
    let to = leader_index(w);
    w.record_in(REPO_FORMAT_GC, vec![RepoEvent::Promoted(Promoted { from, to, pack: stored(n) })]);
}

/// Both chains' dep answers as their leaders read them now.
fn refresh(w: &mut World) {
    let was = w.current;
    let mut rows = Vec::new();
    for r in [REPO, FORK] {
        w.switch(r);
        rows.push(graftyard_git::repo::base_rows(&w.fold()).expect("a repository"));
    }
    w.ident.bases = rows;
    w.switch(was);
}

fn on<T>(w: &mut World, r: RepoId, f: impl FnOnce(&mut World) -> T) -> T {
    let was = w.current;
    w.switch(r);
    let t = f(w);
    w.switch(was);
    t
}

fn member(w: &mut World, r: RepoId) -> gc::MemberRoots {
    on(w, r, |w| {
        let f = w.fold();
        let at = leader_index(w);
        gc::MemberRoots::read(&*f.core, r, at, f.refs().into_iter().map(|(_, o)| o))
    })
}

/// The root's next network step, read as the leader reads it, with `expire` asked for.
fn step(w: &mut World, expire: Vec<Index>) -> NetworkStep {
    let m = member(w, FORK);
    let f = w.fold();
    let at = leader_index(w);
    let root = gc::RunInputs::read(&*f.core, at, f.refs().into_iter().map(|(_, o)| o), expire);
    gc::network_step(&*f.core, root, &[m])
}

/// A network run committed through `GcCmd::Collect` on the root, `live` and `cruft` standing in for the shard's
/// packs. Its outcome.
fn run(w: &mut World, s: NetworkStep, live: u128, cruft: Option<u128>) -> RepoOutcome {
    let NetworkStep::Run { inputs, members, confirms } = s else { panic!("not a run: {s:?}") };
    refresh(w);
    let net = inputs.network(stored(live), cruft.map(stored), members, confirms);
    let request = w.rid();
    w.commit(RepoCmd::Gc(GcCmd::Collect { run: Box::new(net), forks: vec![FORK], request }))
}

/// `step` then `run`.
fn go(w: &mut World, expire: Vec<Index>, live: u128, cruft: Option<u128>) -> RepoOutcome {
    let s = step(w, expire);
    run(w, s, live, cruft)
}

fn seen(w: &mut World) -> RepoOutcome {
    refresh(w);
    let request = w.rid();
    on(w, FORK, |w| w.commit(RepoCmd::Gc(GcCmd::Seen { root: REPO, request })))
}

fn fork_push(w: &mut World, branch: &str, n: u32, walked: Option<u64>) -> RepoOutcome {
    on(w, FORK, |w| {
        let mut p = push(user(WRITER), vec![up(branch, w.get(branch), Some(oid(n)))], &[]);
        p.walked = walked.map(Index);
        let p = Push::from_wire(&p.to_wire()).expect("the push crosses the member wire");
        w.commit(RepoCmd::Push(p))
    })
}

/// Two network runs 40 days apart past both chains' `RESTORE_WINDOW`: the first writes a cruft generation, the
/// second expires it. The expiring run's index.
fn expire(w: &mut World) -> Index {
    assert!(matches!(go(w, Vec::new(), 10, Some(11)), Ok(RepoOut::Gc)));
    let first = gc::cruft(&*w.fold().core)[0].0;
    w.now = Timestamp(w.now.0 + 40 * DAY);
    let o = go(w, vec![first], 12, None);
    assert!(matches!(o, Ok(RepoOut::Gc)), "{o:?}");
    let e = gc::net_expired(&*w.fold().core).expect("an expiring network run");
    assert_eq!(e, leader_index(w));
    e
}

fn behind(o: &RepoOutcome) -> Option<(Index, Index)> {
    match o {
        Err(RepoErr::Push(PushErr::GcBehind { walked, expired })) => Some((*walked, *expired)),
        _ => None,
    }
}

/// Before any expiring network run any `walked` passes a fork push, so a shard that still sends the fork's own
/// cursor is harmless; after one, a fork push walked below it on the root is refused and one at it commits.
#[test]
fn a_fork_push_meets_the_root_s_expiring_network_run_only_once_one_commits() {
    let mut w = net_world();
    refresh(&mut w);
    for walked in [None, Some(0), Some(1)] {
        let o = fork_push(&mut w, "refs/heads/a", 2 + walked.unwrap_or(9) as u32, walked);
        assert!(matches!(o, Ok(RepoOut::Push(_))), "walked {walked:?} before the switch: {o:?}");
    }
    let e = expire(&mut w);
    refresh(&mut w);
    let o = fork_push(&mut w, "refs/heads/b", 20, Some(e.0 - 1));
    assert_eq!(behind(&o), Some((Index(e.0 - 1), e)), "{o:?}");
    assert!(behind(&fork_push(&mut w, "refs/heads/b", 21, None)).is_some(), "an old form counts as walked 0");
    let o = fork_push(&mut w, "refs/heads/b", 22, Some(e.0));
    assert!(matches!(o, Ok(RepoOut::Push(_))), "{o:?}");
}

/// The `READ_AHEAD` case (the lead's addition): entry j, a `Seen` at the expiring run, commits; entry j+1, a fork push
/// whose root dep answered before the run (root < e) and walked below it, is refused by the fold's `root_seen`.
#[test]
fn a_push_after_a_seen_is_held_to_it_whatever_its_root_dep_read() {
    let mut w = net_world();
    refresh(&mut w);
    let stale = w.ident.bases.clone();
    let e = expire(&mut w);
    assert!(matches!(seen(&mut w), Ok(RepoOut::Gc)));
    assert_eq!(on(&mut w, FORK, |w| gc::root_seen(&*w.fold().core)).map(|(r, _)| r), Some(e));
    // The push's root dep is the read from before the run: it names no expiring network run.
    w.ident.bases = stale;
    let o = fork_push(&mut w, "refs/heads/c", 30, Some(e.0 - 1));
    assert_eq!(behind(&o), Some((Index(e.0 - 1), e)), "the Seen holds it: {o:?}");
}

/// The lost-race interleaving as a test: a fork push P decided on a root read from before the expiring run, walked
/// below it, commits after the run committed. The run's consumed packs (the rescue source) stay held: the sweeper
/// may not delete them until a confirming run, which needs the fork's `Seen` and a member read after it.
#[test]
fn a_stale_fork_push_committed_after_the_expiring_run_keeps_its_packs_until_the_confirming_run() {
    let mut w = net_world();
    refresh(&mut w);
    let stale = w.ident.bases.clone();
    let e = expire(&mut w);
    w.ident.bases = stale;
    let p = fork_push(&mut w, "refs/heads/p", 40, Some(e.0 - 1));
    assert!(matches!(p, Ok(RepoOut::Push(_))), "P's dep was read before the run, so its guard passed: {p:?}");
    let g = gc::read(&*w.fold().core).expect("a GC read");
    assert!(g.held(e), "the expiring run is not confirmed");
    let consumed: Vec<PackId> = g.runs.iter().find(|r| r.index == e).unwrap().consumed.clone();
    let later = Timestamp(w.now.0 + 30 * DAY);
    assert!(consumed.iter().all(|p| !g.deletable(*p, Index(1), later)), "held past the keep");
    assert!(consumed.iter().all(|p| g.rescue().contains(p)), "and the ingest's rescue source");
    // The confirming run: the fork needs a Seen first, then a member read after it.
    assert!(matches!(step(&mut w, Vec::new()), NetworkStep::Seen(v) if v == vec![FORK]));
    assert!(matches!(seen(&mut w), Ok(RepoOut::Gc)));
    let s = step(&mut w, Vec::new());
    assert!(matches!(&s, NetworkStep::Run { confirms: Some(c), .. } if *c == e), "{s:?}");
    let NetworkStep::Run { inputs, .. } = &s else { unreachable!() };
    assert!(inputs.roots.contains(&oid(40)), "the walk reaches P's tip");
    assert!(matches!(run(&mut w, s, 13, None), Ok(RepoOut::Gc)));
    let g = gc::read(&*w.fold().core).unwrap();
    assert!(!g.held(e));
    assert!(consumed.iter().all(|p| g.deletable(*p, Index(1), later)), "deletable once confirmed and kept");
    assert!(consumed.iter().all(|p| !g.deletable(*p, Index(1), w.now)), "never inside the keep");
}

/// The confirming run's `decide`: a member read from before the member's `Seen` is refused (a walk read then could
/// miss a push committed just before the `Seen`), and a member with no `Seen` past the run is refused. Each refusal
/// names the member; the leader sends `Seen` and plans again.
#[test]
fn a_confirming_run_needs_each_member_read_at_or_after_its_seen() {
    let mut w = net_world();
    let e = expire(&mut w);
    // No Seen at all: refused.
    let s = step(&mut w, Vec::new());
    assert!(matches!(s, NetworkStep::Seen(_)));
    let NetworkStep::Run { inputs, mut members, .. } = force_run(&mut w, e) else { unreachable!() };
    let o = commit_run(&mut w, &inputs, members.clone(), Some(e));
    assert_eq!(o, Err(RepoErr::Gc(GcErr::NotSeen(FORK))), "{o:?}");
    // A planner whose member read predates the Seen.
    let before = members[0].read_at;
    assert!(matches!(seen(&mut w), Ok(RepoOut::Gc)));
    members[0].read_at = before;
    members[0].moves = member(&mut w, FORK).moves;
    let o = commit_run(&mut w, &inputs, members, Some(e));
    assert_eq!(o, Err(RepoErr::Gc(GcErr::NotSeen(FORK))), "a read older than the Seen: {o:?}");
    // Read after the Seen: it commits.
    let s = step(&mut w, Vec::new());
    assert!(matches!(run(&mut w, s, 14, None), Ok(RepoOut::Gc)));
    assert_eq!(gc::confirmed(&*w.fold().core), Some(e));
}

/// The run as the planner would build it with no `Seen` check, for the refusal tests.
fn force_run(w: &mut World, e: Index) -> NetworkStep {
    let m = member(w, FORK);
    let f = w.fold();
    let at = leader_index(w);
    let root = gc::RunInputs::read(&*f.core, at, f.refs().into_iter().map(|(_, o)| o), Vec::new());
    let members = vec![MemberRead { repo: m.repo, read_at: m.read_at, moves: m.moves, consumed: m.packs.clone() }];
    NetworkStep::Run { inputs: root, members, confirms: Some(e) }
}

fn commit_run(w: &mut World, inputs: &gc::RunInputs, members: Vec<MemberRead>, confirms: Option<Index>) -> RepoOutcome {
    refresh(w);
    let net = inputs.network(stored(99), None, members, confirms);
    let request = w.rid();
    w.commit(RepoCmd::Gc(GcCmd::Collect { run: Box::new(net), forks: vec![FORK], request }))
}

/// The other refusals: a fork added since the read, a member move after the read, a member pack the member no longer
/// holds, and a run that expires before a member's GC has kept `ref_log` for its window. Then an idle fork (no push
/// since the expiring run) needs only `Seen` for the confirming run to commit.
#[test]
fn a_network_run_is_refused_when_its_member_reads_moved_and_an_idle_fork_needs_only_seen() {
    let mut w = net_world();
    let NetworkStep::Run { inputs, members, .. } = step(&mut w, Vec::new()) else { panic!() };
    // A fork listed since.
    let mut net = w.ident.networks[0].clone();
    net.forks.insert(RepoId(DbId(71)), REPO);
    let saved = std::mem::replace(&mut w.ident.networks, vec![net]);
    assert_eq!(commit_run(&mut w, &inputs, members.clone(), None), Err(RepoErr::Gc(GcErr::Members)));
    w.ident.networks = saved;
    // A move on the fork after the read.
    let _ = fork_push(&mut w, "refs/heads/m", 50, None);
    assert_eq!(commit_run(&mut w, &inputs, members.clone(), None), Err(RepoErr::Gc(GcErr::Moved(FORK))));
    // A pack the fork does not hold.
    let mut bad = members.clone();
    bad[0].moves = member(&mut w, FORK).moves;
    bad[0].consumed.push(id(77));
    assert_eq!(commit_run(&mut w, &inputs, bad, None), Err(RepoErr::Gc(GcErr::NotInSet(FORK, id(77)))));
    // Expiry before the fork's window: the first run writes cruft, the next asks to expire it 20 days on.
    assert!(matches!(go(&mut w, Vec::new(), 10, Some(11)), Ok(RepoOut::Gc)));
    let first = gc::cruft(&*w.fold().core)[0].0;
    w.now = Timestamp(w.now.0 + 20 * DAY);
    let o = go(&mut w, vec![first], 12, None);
    assert!(matches!(o, Err(RepoErr::Gc(GcErr::TooYoung(_)) | RepoErr::Gc(GcErr::Root(_)))), "{o:?}");
    // 40 days on it expires; the idle fork then needs a Seen, and the confirming run commits after it.
    w.now = Timestamp(w.now.0 + 20 * DAY);
    let o = go(&mut w, vec![first], 12, None);
    assert!(matches!(o, Ok(RepoOut::Gc)), "{o:?}");
    let e = gc::net_expired(&*w.fold().core).unwrap();
    assert!(matches!(step(&mut w, Vec::new()), NetworkStep::Seen(_)));
    assert!(matches!(seen(&mut w), Ok(RepoOut::Gc)));
    assert!(matches!(go(&mut w, Vec::new(), 15, None), Ok(RepoOut::Gc)));
    assert_eq!(gc::confirmed(&*w.fold().core), Some(e));
}

/// A `Seen` and a network run are refused below their format, and a run confirms only a kept expiring network run
/// not yet confirmed (`gc::check`).
#[test]
fn the_root_checks_its_own_part_of_a_network_run() {
    let ev = |confirms| {
        GcEvent::Network(Box::new(NetworkCollect {
            collect: Collect {
                read_at: Index(1),
                moves: 0,
                consumed: Vec::new(),
                live: stored(1),
                cruft: None,
                expire: Vec::new(),
            },
            members: Vec::new(),
            confirms,
        }))
    };
    let f = RepoFold::new(REPO, AccountId(DbId(OWNER)));
    let core = &*f.core;
    for e in [ev(None), GcEvent::Seen { root: Index(3) }] {
        let r = gc::check(core, &e, Timestamp(0), Some(REPO_FORMAT_GC_GUARD), &[]);
        assert!(r.is_err_and(|m| m.contains("network GC needs format")), "{e:?}");
    }
    let r = gc::check(core, &ev(Some(Index(9))), Timestamp(0), Some(REPO_FORMAT_GC_NETWORK), &[]);
    assert!(r.is_err_and(|m| m.contains("no kept expiring network run")));
}

/// Every committed entry of the root and the fork, those before GC included, passes a fresh follower's `verify`.
#[test]
fn every_entry_of_root_and_fork_replays_through_a_fresh_follower() {
    let mut w = net_world();
    refresh(&mut w);
    let stale = w.ident.bases.clone();
    let e = expire(&mut w);
    w.ident.bases = stale;
    let _ = fork_push(&mut w, "refs/heads/p", 60, Some(e.0 - 1));
    assert!(matches!(seen(&mut w), Ok(RepoOut::Gc)));
    let _ = fork_push(&mut w, "refs/heads/q", 61, Some(e.0 - 1));
    assert!(matches!(go(&mut w, Vec::new(), 16, None), Ok(RepoOut::Gc)));
    for r in [REPO, FORK] {
        let (net, older) = on(&mut w, r, |w| {
            let l = w.repo.leader();
            let m = &w.repo.members[l.0 as usize];
            let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(r, AccountId(DbId(OWNER))));
            let (mut net, mut older) = (0, 0);
            for (i, e) in m.log().iter().enumerate() {
                let view = graftyard_raft::FoldView {
                    fold: &fold.fold,
                    id_block: fold.id_block(),
                    unapplied: &[],
                    index: e.index,
                    prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
                    boot: m.digests()[0],
                    reads: &repo_reads(),
                    release: config(ChainId::Repo(r), SITES[1], repo_reads()).release,
                };
                graftyard_raft::verify(e, &view).unwrap_or_else(|x| panic!("{r:?} entry {:?}: {x:?}", e.index));
                net += usize::from(e.format == REPO_FORMAT_GC_NETWORK);
                older += usize::from(e.format < REPO_FORMAT_GC);
                fold.apply(e);
            }
            (net, older)
        });
        assert!(net >= 1, "{r:?}: network GC entries replayed");
        assert!(older >= 1, "{r:?}: entries before GC replayed");
    }
}

/// Only the network's root commits a network run: the same command on a fork chain is refused, so a fork whose
/// network switch is on can never consume packs or expire a generation for the network.
#[test]
fn a_network_run_on_a_fork_chain_is_refused() {
    let mut w = net_world();
    let NetworkStep::Run { inputs, members, .. } = step(&mut w, Vec::new()) else { panic!() };
    let o = on(&mut w, FORK, |w| commit_run(w, &inputs, members, None));
    assert_eq!(o, Err(RepoErr::Gc(GcErr::NotRoot)));
}
