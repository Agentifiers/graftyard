//! F195 (`decisions/DECISIONS.md`, "`fork-merge-checks`"): a fork pull request's required checks on the fork's tip,
//! on the real members of `common`. The base chain recorded the fork's head at open; the fork has since moved, CI
//! reports on the new tip through `record_check` and `record_status`, and neither commits a `RequiredCheck`, since the
//! base chain does not guard that SHA. The merge planned at the fork's tip appends those conclusions in its own entry
//! and judges the rule on them: a pass merges, a failure or a re-run refuses, and every committed entry verifies on a
//! fresh follower.
//!
//! F202: a cross-repository `OpenPr` sent as a member decides it, an `IssueCall`, reads the head repository's `Names`
//! shard, so a fork in the base's network opens and another network's root refuses `Invalid` (422), not 401.

mod common;
use common::*;

use graftyard_fold::TierStore;
use graftyard_git::issues::{CheckConclusion, IssueCapture, PrCapture, PrState, RequiredChecks};
use graftyard_git::merge::RuleViolation;

const FORK: RepoId = RepoId(DbId(8));
const CI: &str = "ci";
const EXT: &str = "ext";
const AT_OPEN: u32 = 201;
const TIP: u32 = 202;

/// `main` under a rule that requires the check run `ci` from `PLAIN` and the status `ext`, and pull request #1 from
/// the fork's `f`, opened at `AT_OPEN`.
fn world() -> World {
    let mut w = World::new();
    let rule = IssueOp::SetRule {
        id: None,
        pattern: "main".into(),
        protection: Some(Protection {
            checks: Some(RequiredChecks {
                strict: false,
                checks: smallvec![(CI.into(), Some(PLAIN)), (EXT.into(), None)],
            }),
            reviews: None,
            push: None,
            enforce_admins: false,
            linear_history: false,
            force_pushes: false,
            deletions: false,
            block_creations: false,
            conversation_resolution: false,
            lock_branch: false,
            signatures: false,
            merge_queue: None,
        }),
    };
    w.commit(issue(user(OWNER), rule)).expect("rule");
    let issue = IssueCapture {
        id: DbId(1 << 40),
        author: None,
        title: "t".into(),
        body: "".into(),
        labels: Default::default(),
        assignees: Default::default(),
    };
    let capture = PrCapture {
        head_sha: oid(AT_OPEN),
        base_sha: oid(1),
        state: PrState::Open { draft: false },
        labels: Vec::new(),
        issue,
        changes_from: None,
    };
    let head = HeadSpec { repo: FORK, branch: name("refs/heads/f") };
    w.record(vec![RepoEvent::PrOpened { n: IssueNumber(1), head, base: name("refs/heads/main"), capture }]);
    w
}

/// `PLAIN`'s check run `ci` on `sha`, through `record_check`.
fn check(w: &mut World, sha: ObjectId, run: i64, version: u64, conclusion: Option<CheckConclusion>) {
    let op = IssueOp::RecordCheck(CheckRunUpdate {
        run: CheckRunId(DbId(run)),
        suite: CheckSuiteId(DbId(run)),
        app: PLAIN,
        head_sha: sha,
        name: CI.into(),
        version,
        status: if conclusion.is_some() { CheckStatus::Completed } else { CheckStatus::Queued },
        conclusion,
        started: None,
        completed: None,
        external_id: None,
        details_url: None,
        output: None,
    });
    w.commit(issue(app(PLAIN), op)).expect("the check is recorded");
}

/// WRITER's status `ext` on `sha`, through `record_status`.
fn status(w: &mut World, sha: ObjectId, id: i64, state: StatusState) {
    let op = IssueOp::RecordStatus(StatusUpdate {
        id: StatusId(DbId(id)),
        sha,
        context: EXT.into(),
        state,
        target_url: None,
        description: None,
        creator: AccountId(DbId(WRITER)),
    });
    w.commit(issue(user(WRITER), op)).expect("the status is recorded");
}

/// The merge the planner commits after reading the fork's tip fresh: planned and pinned at `TIP`.
fn merge_at_tip() -> RepoCmd {
    let commit = oid(0x00ff_0001);
    let plan = MergePlan {
        base_old: oid(1),
        head: oid(TIP),
        commit,
        pack: DurablePack::trusted(PackRef::Inline(commit.0.to_vec())),
        method: MergeMethod::Merge,
        up_to_date: true,
        verified: TreeDiffDigest(Digest([1; 32])),
        engine: EngineVersion("git 2.51".into()),
        rules: None,
    };
    let m = Merge { n: IssueNumber(1), plan, expected_head: Some(oid(TIP)), actor: user(WRITER) };
    RepoCmd::Merge(Box::new(MergeCall { cmd: MergeCmd::Merge(m), render: serde_json::Value::Null }))
}

fn refusal(o: &RepoOutcome) -> Option<RuleViolation> {
    match o {
        Err(RepoErr::Merge { err: MergeError::Protection(v), .. }) => Some(v.clone()),
        _ => None,
    }
}

/// Every committed entry's events, from the leader's log.
fn committed(w: &World) -> Vec<RepoEvent> {
    let m = &w.repo.members[w.repo.leader().0 as usize];
    m.log()
        .iter()
        .filter_map(|e| match &e.body {
            graftyard_raft::EntryBody::Events(evs) => Some(evs.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn required_on_tip(w: &World) -> usize {
    committed(w).iter().filter(|e| matches!(e, RepoEvent::RequiredCheck { sha, .. } if *sha == oid(TIP))).count()
}

/// Every entry the group committed passes a fresh follower's `verify` in order.
fn verifies(w: &World) {
    let m = &w.repo.members[w.repo.leader().0 as usize];
    let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(REPO, AccountId(DbId(OWNER))));
    assert_eq!(m.log_base().index.0, 0, "the whole log is in memory");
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
        fold.apply(e);
    }
}

/// CI reports on the fork's tip and on the head recorded at open; only the tip's conclusions count. `record_check` and
/// `record_status` commit no `RequiredCheck` for the tip, and the merge appends both in its entry, before `Merged`.
#[test]
fn a_fork_merge_appends_the_tips_required_checks_and_merges() {
    let mut w = world();
    // Green on the head recorded at open, which is not the head being merged.
    check(&mut w, oid(AT_OPEN), 10, 1, Some(CheckConclusion::Success));
    status(&mut w, oid(AT_OPEN), 1 << 30, StatusState::Success);
    let r = refusal(&w.commit(merge_at_tip()));
    assert!(matches!(r, Some(RuleViolation::CheckExpected { .. })), "{r:?}");
    check(&mut w, oid(TIP), 11, 1, Some(CheckConclusion::Success));
    status(&mut w, oid(TIP), (1 << 30) + 1, StatusState::Success);
    assert_eq!(required_on_tip(&w), 0, "the base chain does not guard the fork's tip");
    let o = w.commit(merge_at_tip());
    assert!(matches!(o, Ok(RepoOut::Merge(_))), "{o:?}");
    let ph = tiers::pull_head(&*w.fold().core, IssueNumber(1)).unwrap();
    assert!(matches!(ph.state, PrState::Merged { final_head, .. } if final_head == oid(TIP)), "{:?}", ph.state);
    let evs = committed(&w);
    let at = evs.iter().position(|e| matches!(e, RepoEvent::Merged { .. })).expect("merged");
    let appended: Vec<_> = evs[..at]
        .iter()
        .rev()
        .take_while(|e| matches!(e, RepoEvent::RequiredCheck { .. }))
        .map(|e| match e {
            RepoEvent::RequiredCheck { sha, name, conclusion, .. } => (*sha, name.to_string(), *conclusion),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(appended.len(), 2, "{appended:?}");
    for want in [CI, EXT] {
        assert!(
            appended.contains(&(oid(TIP), want.to_string(), Some(CheckConclusion::Success))),
            "{want} on the tip: {appended:?}"
        );
    }
    verifies(&w);
}

/// The latest report on the tip decides: a failure refuses `CheckFailing`, the same run's re-request refuses
/// `CheckPending`, and a refused merge commits nothing, so the next merge reads the metadata tier again.
#[test]
fn a_fork_merge_refuses_a_failing_or_re_requested_check_on_the_tip() {
    let mut w = world();
    status(&mut w, oid(TIP), 1 << 30, StatusState::Success);
    check(&mut w, oid(TIP), 11, 1, Some(CheckConclusion::Failure));
    let r = refusal(&w.commit(merge_at_tip()));
    assert!(matches!(r, Some(RuleViolation::CheckFailing { .. })), "{r:?}");
    check(&mut w, oid(TIP), 11, 2, Some(CheckConclusion::Success));
    check(&mut w, oid(TIP), 11, 3, None);
    let r = refusal(&w.commit(merge_at_tip()));
    assert!(matches!(r, Some(RuleViolation::CheckPending { .. })), "{r:?}");
    // A newer status from the same creator fails the context.
    check(&mut w, oid(TIP), 11, 4, Some(CheckConclusion::Success));
    status(&mut w, oid(TIP), (1 << 30) + 1, StatusState::Failure);
    let r = refusal(&w.commit(merge_at_tip()));
    assert!(matches!(r, Some(RuleViolation::CheckFailing { .. })), "{r:?}");
    assert_eq!(required_on_tip(&w), 0, "a refused merge commits no row");
    status(&mut w, oid(TIP), (1 << 30) + 2, StatusState::Success);
    assert!(matches!(w.commit(merge_at_tip()), Ok(RepoOut::Merge(_))));
    verifies(&w);
}

/// A metadata tier that has not loaded.
#[derive(Debug, Clone, Default)]
struct Unloaded;

impl graftyard_fold::Store for Unloaded {
    fn get(&self, _: &str, _: &[graftyard_fold::Val]) -> Option<graftyard_fold::Stored> {
        None
    }
    fn put(&mut self, _: &str, _: graftyard_fold::Key, _: graftyard_fold::Stored) {}
    fn delete(&mut self, _: &str, _: &[graftyard_fold::Val]) {}
    fn scan(&self, _: &str, _: &[graftyard_fold::Val], _: usize) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        Vec::new()
    }
}

impl TierStore for Unloaded {
    fn clone_box(&self) -> Box<dyn TierStore> {
        Box::new(self.clone())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn loaded(&self) -> bool {
        false
    }
}

/// A fork merge that needs the tip's checks on a leader whose metadata tier is still loading is refused as a store
/// error (503 with Retry-After), never judged on an empty tier; a same-repository merge never reads it.
#[test]
fn a_fork_merge_waits_for_the_metadata_tier_only_when_it_needs_it() {
    let mut w = world();
    check(&mut w, oid(TIP), 11, 1, Some(CheckConclusion::Success));
    status(&mut w, oid(TIP), 1 << 30, StatusState::Success);
    let full = w.fold();
    let cut = RepoFold::with_tiers(full.repo, full.owner, full.core.clone(), Box::new(Unloaded));
    let install = w.install.fresh(w.now);
    let cmd = merge_at_tip();
    let decide = |f: &RepoFold| {
        let deps: Vec<_> = cmd.deps(f).into_iter().map(|ch| (ch, w.ident.dep(ch, &install))).collect();
        let s = graftyard_raft::Fold::scratch_at(f, w.now, graftyard_raft::TierSet(u8::MAX));
        cmd.decide(&s, &deps)
    };
    assert!(matches!(decide(&full), Ok((ref evs, _)) if evs.len() == 3), "two appended rows and `Merged`");
    let r = decide(&cut);
    assert!(matches!(r, Err(RepoErr::Merge { err: MergeError::Store(_), .. })), "{r:?}");
}

/// F202: the member's own command path. `IssueCall::deps` names the head repository's `Names` shard, so the leader
/// reads it and `decide` checks the network: a fork of the base opens, another network's root is refused `Invalid`,
/// which the edge renders 422. Without the shard both were refused `Unauthorized(NotRead(Names(..)))`, rendered 401.
#[test]
fn a_cross_repository_pull_request_through_the_member_checks_the_network() {
    use graftyard_identity::{NameKey, name_shard};
    use graftyard_types::NetworkId;
    let mut w = World::new();
    let owner = AccountId(DbId(OWNER));
    let other = RepoId(DbId(9));
    for row in [
        NamesEvent::RepoOwner { repo: REPO, owner },
        NamesEvent::ForkOwner { repo: FORK, owner, network: NetworkId::of_root(REPO) },
        NamesEvent::RepoOwner { repo: other, owner },
    ] {
        w.ident.names.apply(&row);
    }
    let base_sha = w.get("refs/heads/main").unwrap();
    let open = |head: RepoId| IssueOp::OpenPr {
        head: HeadSpec { repo: head, branch: name("refs/heads/f") },
        base: name("refs/heads/main"),
        title: "t".into(),
        body: "".into(),
        draft: false,
        head_sha: oid(5),
        base_sha,
    };
    let cmd = issue(user(WRITER), open(FORK));
    let fold = w.fold();
    let shard = ChainId::Names(name_shard(&NameKey::Repo(FORK)));
    let o = w.commit(cmd.clone());
    assert!(matches!(o, Ok(RepoOut::Issue(ref c)) if matches!(c.out, IssueOut::Number(_))), "{o:?}");
    let o = w.commit(issue(user(WRITER), open(other)));
    let refused = IssueErr::Invalid("the head repository is not in the base repository's network");
    assert!(matches!(o, Err(RepoErr::Issue { ref err, .. }) if *err == refused), "{o:?}");
    assert!(cmd.deps(&fold).contains(&shard), "the member reads the head repository's `Names` shard");
}
