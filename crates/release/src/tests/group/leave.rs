//! M7-WP5 in memory: `LeaveEvaluation` on an evaluation install (`design/DESIGN.md`, Shape, `Intent::LeaveEvaluation`;
//! `build/BUILD-PLAN.md`, BF-64). Only the customer key signs it and only under the flag; from `LEAVE_RULES_FROM` its
//! body must leave no `Solo` record and take a new generation for each; its commit swaps the records, keeps the old
//! ones in `moving_from`, adds the sites, and clears the flag; each system chain's `IntentStep` clears its
//! `moving_from`; and graft-ops runs one move per step to `IntentDone`.

use super::ops::Ops;
use super::*;
use crate::group::LEAVE_RULES_FROM;
use crate::ops::{self, Action, Dwell, LeaveSpec, MoveRun};
use crate::types::LeaveEvaluation;
use crate::view::Replica;

const SOLO_SITE: SiteId = SiteId(0);

fn solo() -> PlacementRecord {
    PlacementRecord { name: PlacementName::Solo, sites: [SOLO_SITE].into_iter().collect(), ..tri() }
}

/// An evaluation install: one active site (enam), every system chain `Solo` on it, entries stamped from `at`.
fn evaluation(at: Timestamp) -> G {
    let mut g = G { a: anchor(), f: ReleaseFold::default(), at, log: Vec::new(), ats: Vec::new() };
    let mut gs = genesis_for(install(1), &CUSTOMER);
    gs.sites.truncate(1);
    for (_, r) in gs.placements.iter_mut() {
        *r = solo();
    }
    gs.evaluation = true;
    g.ok(signed(gs, &CUSTOMER));
    g
}

/// The move to `Tri` on sites 0 (the evaluation site), 1 (weur), and 2 (apac), each record at generation 2.
fn leave() -> LeaveEvaluation {
    let rec = PlacementRecord { generation: 2, ..tri() };
    LeaveEvaluation {
        sites: [site(1, Region::Weur, false), site(2, Region::Apac, false)].into_iter().collect(),
        placements: [SystemChain::Release, SystemChain::Names, SystemChain::Tokens, SystemChain::Ids]
            .into_iter()
            .map(|c| (c, rec.clone()))
            .collect(),
        default: tri(),
    }
}

fn intent(l: LeaveEvaluation) -> Intent {
    Intent::LeaveEvaluation(Box::new(l))
}

/// BF-64's signer half: a vendor-signed `LeaveEvaluation` is refused, and so is one from any key but the customer's.
/// The customer's commits: the view holds the new sites and records with the old ones in `moving_from`, the flag is
/// clear, and a second one, now without the flag, is refused.
#[test]
fn only_the_customer_key_signs_a_leave_evaluation_and_it_clears_the_flag() {
    let mut g = evaluation(LEAVE_RULES_FROM);
    for k in [&VENDOR, &EXECUTOR, &DRAIN, &RELEASE] {
        assert_eq!(g.no(g.intent(1, intent(leave()), &[], k)), Refusal::WrongSigner("Intent"));
    }
    let b = g.intent(1, intent(leave()), &[], &CUSTOMER);
    g.ok(b);
    let gs = g.f.genesis.as_ref().unwrap();
    assert!(!gs.evaluation, "the flag is cleared");
    assert_eq!(gs.sites.iter().map(|s| s.id.0).collect::<Vec<_>>(), vec![0, 1, 2]);
    for (c, r) in &gs.placements {
        assert_eq!((r.name, r.generation), (PlacementName::Tri, 2), "{c:?}");
        assert_eq!(r.moving_from.as_deref(), Some(&solo()), "{c:?} keeps its Solo record to walk to");
    }
    // `Placement::solo` refuses from here: every caller passes the view's flag.
    let checks = graftyard_types::PlacementChecks {
        sites: &graftyard_types::SiteTable(gs.sites.to_vec()),
        separate_accounts: false,
        rtt: &[],
        near: &[],
    };
    let m = graftyard_types::Member::new(ChainId::Ids, SOLO_SITE, graftyard_types::MemberKind::Full, 0, 3);
    assert_eq!(
        graftyard_types::Placement::solo(m, gs.evaluation, &checks),
        Err(graftyard_types::PlacementError::SoloNeedsEvaluation)
    );
    for s in 0..5 {
        let b = g.step(1, s);
        g.ok(b);
    }
    let b = g.done(1);
    g.ok(b);
    let again = g.intent(2, intent(leave()), &[], &CUSTOMER);
    assert!(matches!(g.no(again), Refusal::Rejected(w) if w.contains("evaluation flag")));
}

/// From `LEAVE_RULES_FROM` a body that would leave a `Solo` record, reuse a system record's generation, add no site,
/// clash with a site the install holds, or carry an undo is refused; each refusal changes nothing.
#[test]
fn a_leave_evaluation_body_that_leaves_solo_or_reuses_a_generation_is_refused() {
    let mut g = evaluation(LEAVE_RULES_FROM);
    let refused = |g: &mut G, l: LeaveEvaluation, why: &str| {
        let b = g.intent(1, intent(l), &[], &CUSTOMER);
        match g.no(b) {
            Refusal::Rejected(w) => assert!(w.contains(why), "{w:?} does not say {why:?}"),
            r => panic!("{r:?}"),
        }
    };
    refused(&mut g, LeaveEvaluation { default: solo(), ..leave() }, "Solo without the evaluation flag");
    let mut l = leave();
    l.placements[2].1 = PlacementRecord { generation: 2, ..solo() };
    refused(&mut g, l, "Solo without the evaluation flag");
    let mut l = leave();
    l.placements[0].1.generation = 1;
    refused(&mut g, l, "generation 2 or above");
    refused(&mut g, LeaveEvaluation { sites: SmallVec::new(), ..leave() }, "adds the sites");
    let mut l = leave();
    l.sites[0].id = SOLO_SITE;
    refused(&mut g, l, "listed twice");
    // Two voters in one region.
    let mut l = leave();
    l.sites[1].region = Region::Weur;
    refused(&mut g, l, "one region");
    // A record naming a site neither the install nor the intent holds.
    let mut l = leave();
    l.placements[1].1.sites[2] = SiteId(5);
    refused(&mut g, l, "unknown site");
    let undo = ReleaseEntry::EdgePointer { pin: rel(1).0 };
    g.upload(1);
    let b = g.intent(1, intent(leave()), &[undo], &CUSTOMER);
    assert!(matches!(g.no(b), Refusal::Rejected(w) if w.contains("no undo")));
    let b = g.intent(1, intent(leave()), &[], &CUSTOMER);
    g.ok(b);
}

/// The rules arrive at `LEAVE_RULES_FROM`: before it only the flag and the signer were checked, so a body that
/// leaves `Solo`, committed then, replays through a replica as every member verified it.
#[test]
fn a_leave_evaluation_committed_before_the_rules_replays() {
    let mut g = evaluation(Timestamp(LEAVE_RULES_FROM.0 - 10 * 60_000));
    let b = g.intent(1, intent(LeaveEvaluation { default: solo(), ..leave() }), &[], &CUSTOMER);
    g.ok(b);
    assert!(g.at < LEAVE_RULES_FROM);
    let n = g.log.len();
    let mut r = Replica::default();
    assert_eq!(r.extend(&g.a, 0, &page(&g, 0, n)).unwrap(), n as u64);
    assert_eq!(r.fold, g.f);
}

/// Each system chain's step clears its own `moving_from` and no other, in `LEAVE_STEPS` order; the owners' step
/// clears none; a replica built from the history holds the same fold.
#[test]
fn each_system_step_clears_its_chains_moving_from_in_order() {
    let mut g = evaluation(LEAVE_RULES_FROM);
    let b = g.intent(1, intent(leave()), &[], &CUSTOMER);
    g.ok(b);
    let moving = |g: &G| -> Vec<SystemChain> {
        let gs = g.f.genesis.as_ref().unwrap();
        let mut v: Vec<_> = gs.placements.iter().filter(|(_, r)| r.moving_from.is_some()).map(|(c, _)| *c).collect();
        v.sort_by_key(|c| crate::group::LEAVE_STEPS.iter().position(|x| *x == Some(*c)));
        v
    };
    use SystemChain::{Ids, Names, Release, Tokens};
    assert_eq!(moving(&g), vec![Release, Ids, Names, Tokens]);
    let b = g.step(1, 0);
    g.ok(b);
    assert_eq!(moving(&g), vec![Ids, Names, Tokens]);
    let b = g.step(1, 1);
    g.ok(b);
    assert_eq!(moving(&g), vec![Names, Tokens]);
    for s in 2..5 {
        let b = g.step(1, s);
        g.ok(b);
    }
    assert!(moving(&g).is_empty());
    let n = g.log.len();
    let mut r = Replica::default();
    r.extend(&g.a, 0, &page(&g, 0, n)).unwrap();
    assert_eq!(r.fold, g.f);
}

fn next(o: &Ops) -> Action {
    ops::next(&o.g.f, &o.world(), Dwell::default())
}

/// graft-ops runs a `LeaveEvaluation` as five moves, each one Workflow instance run to `Done` and then its
/// `IntentStep`: `Release`, `Ids`, `Names`, `Tokens` to their new records, then the owners to `default`, all from the
/// evaluation site. A failed move pages and commits nothing.
#[test]
fn graft_ops_moves_each_system_chain_then_the_owners_one_step_each() {
    let mut o = Ops::new(evaluation(LEAVE_RULES_FROM));
    let b = o.g.intent(1, intent(leave()), &[], &CUSTOMER);
    o.g.ok(b);
    let rec = PlacementRecord { generation: 2, ..tri() };
    let want = [
        (0, Some(SystemChain::Release), &rec),
        (1, Some(SystemChain::Ids), &rec),
        (2, Some(SystemChain::Names), &rec),
        (3, Some(SystemChain::Tokens), &rec),
        (4, None, &tri()),
    ];
    for (k, chain, to) in want {
        o.moves = MoveRun::Absent;
        let spec = LeaveSpec { chain, from: SOLO_SITE, to: to.clone() };
        assert_eq!(next(&o), Action::StartLeave { intent: id(1), step: k, spec }, "step {k}");
        o.moves = MoveRun::Running;
        assert!(matches!(next(&o), Action::Wait { until: Some(_), .. }));
        if k == 2 {
            o.moves = MoveRun::Failed("names:7 never caught up".into());
            assert!(matches!(next(&o), Action::Page { why: w, .. } if w.contains("names:7")));
        }
        o.moves = MoveRun::Done;
        assert_eq!(
            o.act(),
            Action::Commit { body: ReleaseEntry::IntentStep { intent: id(1), step: k }, signer: ops::Signer::Executor }
        );
    }
    assert_eq!(
        o.act(),
        Action::Commit { body: ReleaseEntry::IntentDone { intent: id(1) }, signer: ops::Signer::Executor }
    );
    assert!(o.g.f.current.is_none());
    assert!(o.g.f.genesis.as_ref().unwrap().placements.iter().all(|(_, r)| r.moving_from.is_none()));
}

/// Each step's Workflow instance has its own name, so a step's instance is never read as the next one's.
#[test]
fn each_leave_step_names_its_own_workflow_instance() {
    let mut g = evaluation(LEAVE_RULES_FROM);
    let b = g.intent(1, intent(leave()), &[], &CUSTOMER);
    g.ok(b);
    let name = |g: &G| ops::move_instance(g.f.current.as_deref().unwrap());
    let first = name(&g);
    assert_eq!(first, format!("{}-0", id(1).0));
    let b = g.step(1, 0);
    g.ok(b);
    assert_eq!(name(&g), format!("{}-1", id(1).0));
}
