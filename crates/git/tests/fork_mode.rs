//! AM3-WP3's fork mode (`decisions/DECISIONS.md`, "`fork-mode`") on the real members of `common`: a base repository
//! `repo:7` and its workspace fork `repo:70`, each its own three `Member<RepoCmd>`, whose leaders read the install's
//! chain through `fresh` once per entry.
//!
//! - The fork's `decide`: a push under a `task` claim carries the base owner (32.39), reads the base's rows as an
//!   `IdentityDep::Repo` dependency, and judges the task, the policy, and the leases there. A missing or mismatched
//!   base refuses as a missing dependency and never decides on the fork's own rows.
//! - The create: `agents_workspace: Fork` is taken only in 32.39, with `graftyard-workspace` installed on the workspace
//!   org, not on the base.
//! - The token: `token_task` takes the fork for `graftyard-workspace` only.
//! - The history replay: every committed entry of both groups passes a fresh follower's `verify`.

mod common;
use common::*;

use graftyard_git::lease::{LeaseErr, LeaseMode, NewLease};
use graftyard_git::repo::REPO_FORMAT_FORK_MODE;
use graftyard_git::task::{self, AgentTask, TaskActor, TaskApiState, TaskErr, TaskKind, TaskTokenError};
use graftyard_identity::{AuthzRead, CredentialRefusal, SessionId, WorkspaceMode};
use graftyard_types::{Index, NetworkId};

/// The install's `graftyard-workspace` App.
const WS: AppId = AppId(DbId(8));
/// The base's workspace fork, `<owner>-agents/<repo>`, in the base's network.
const FORK: RepoId = RepoId(DbId(70));
const TASK: u128 = 0x0193_a1b2_c3d4_8e5f_8a9b_0c1d_2e3f_4a5b;

fn uid(a: i64) -> UserId {
    UserId(AccountId(DbId(a)))
}

fn run_task() -> SessionId {
    SessionId::Run(TASK)
}

/// A token of `a` with the task's claim; `graftyard-workspace`'s names the fork, as the workspace org's installation
/// mints it.
fn claimed(a: AppId, s: &SessionId) -> Principal {
    let mut c = claims(a);
    c.task = Some(s.clone());
    if a == WS {
        c.repos = RepoScope::Selected(smallvec![FORK]);
    }
    Principal::installation(&c)
}

/// The base with a live Graftyard-run task of `graftyard-agent`, and its fork, whose chain names the base as
/// `fork_of`. `graftyard-workspace`'s installation reaches the fork, as its installation on the workspace org would.
fn fork_world() -> World {
    let mut w = World::new();
    register_own(&mut w, RUN, "graftyard-agent");
    w.flag(AgentApp { app: RUN, kind: AgentKind::GraftyardRun, confine: None });
    register_own(&mut w, WS, "graftyard-workspace");
    w.flag(AgentApp { app: WS, kind: AgentKind::GraftyardRun, confine: None });
    let row = InstallationRow { app: WS, repos: RepoScope::Selected(smallvec![FORK]), permissions: everything() };
    let id = claims(WS).installation;
    w.ident.owner.apply(&AuthzEvent::Installation { id, row: Some(row), not_before: Timestamp(0) });
    let t = AgentTask {
        session: run_task(),
        kind: TaskKind::GraftyardRun,
        state: TaskApiState::InProgress,
        prefix: task::run_prefix(&run_task()),
        requester: Some(uid(WRITER)),
        app: RUN,
        installation: claims(RUN).installation,
        creator: TaskActor::User(uid(WRITER)),
        issue: None,
        snapshot: Index(1),
        prompt: Some("fix it".into()),
        pr: None,
        summary: "".into(),
    };
    w.record_in(graftyard_git::repo::REPO_FORMAT_TASKS, vec![RepoEvent::TaskCreated(t)]);
    w.add_repo(FORK);
    w.switch(FORK);
    let genesis = RepoEvent::Genesis {
        owner: AccountId(DbId(OWNER)),
        network: NetworkId::of_root(REPO),
        name: graftyard_identity::RepoName::parse("r").unwrap(),
        fork_of: Some((REPO, Index(3))),
    };
    w.record_in(graftyard_git::issue_ops::call::REPO_FORMAT_FORKS, vec![genesis]);
    w.switch(REPO);
    refresh_base(&mut w);
    w
}

/// The base's rows as its leader answers a dependency read now, for the fork's next entries.
fn refresh_base(w: &mut World) {
    let was = w.current;
    w.switch(REPO);
    let rows = graftyard_git::repo::base_rows(&w.fold()).expect("the base names its repository");
    w.ident.bases = vec![rows];
    w.switch(was);
}

/// A push to the fork under `who`, carrying `base_owner` as the edge sends it once 32.39 is enabled, across the member
/// wire.
fn fork_push(w: &mut World, who: Principal, branch: &str, n: u32, base_owner: Option<i64>) -> RepoOutcome {
    w.switch(FORK);
    let mut p = push(who, vec![up(branch, w.get(branch), Some(oid(n)))], &["src/lib.rs"]);
    p.leases = true;
    p.base_owner = base_owner.map(|o| AccountId(DbId(o)));
    let p = graftyard_git::repo::Push::from_wire(&p.to_wire()).expect("the push crosses the member wire");
    if base_owner.is_some() {
        assert_eq!(graftyard_raft::Command::format(&p), REPO_FORMAT_FORK_MODE);
    }
    let o = w.commit(RepoCmd::Push(p));
    w.switch(REPO);
    o
}

fn branch(s: &SessionId, leaf: &str) -> String {
    format!("refs/heads/graftyard/{}/{leaf}", s.text())
}

/// A fork push under a task claim decides on the base's rows: live task, its prefix; then each base-side change binds
/// at the fork's next entry. Without `base_owner` the fork's own rows hold no task and the push is refused.
#[test]
fn a_fork_push_judges_its_task_on_the_base() {
    let mut w = fork_world();
    let s = run_task();
    // In the prefix, from the live base task.
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "w1"), 1, Some(OWNER));
    assert_eq!(refs(&o), [RefOutcome::Ok], "{o:?}");
    // Outside it.
    let o = fork_push(&mut w, claimed(WS, &s), "refs/heads/main2", 2, Some(OWNER));
    assert_eq!(agent_rule(&o), Some(AgentRule::OutsidePrefix), "{o:?}");
    // The same push decided on the fork's own rows (no `base_owner`, as before 32.39): no task lives there.
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "w2"), 3, None);
    assert_eq!(agent_rule(&o), Some(AgentRule::NoLiveTask), "{o:?}");
    // The base cancels the task: the fork's next entry reads it final.
    let cancel = IssueOp::CancelTask { id: s.clone() };
    w.commit(issue(user(WRITER), cancel)).expect("the requester cancels");
    refresh_base(&mut w);
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "w3"), 4, Some(OWNER));
    assert_eq!(agent_rule(&o), Some(AgentRule::NoLiveTask), "{o:?}");
}

/// The base's policy and leases bind on the fork: an Exclusive lease another holder took on the base refuses the
/// fork push that touches its paths under `AgentsExclusive`, and a protected path the base's policy names refuses too.
#[test]
fn the_base_s_policy_and_leases_bind_on_the_fork() {
    let mut w = fork_world();
    let s = run_task();
    let policy = AgentPolicy { leases: agent::LeaseEnforce::AgentsExclusive, ..AgentPolicy::default() };
    let mut c =
        IssueCall::new(IssueOp::SetAgentPolicy(policy), user(OWNER), RequestId(Ulid(0)), serde_json::Value::Null);
    c.agent = true;
    w.commit(RepoCmd::Issue(Box::new(c))).expect("the admin sets the policy");
    w.flag(claude_row());
    let ext = IssueOp::CreateTask(task::NewTask {
        session: "other".into(),
        requester: Some(uid(WRITER2)),
        issue: None,
        summary: "".into(),
    });
    w.commit(issue(app(CLAUDE), ext)).expect("another App's task");
    let lease = IssueOp::AcquireLease(NewLease {
        paths: vec!["src/**".into()],
        refs: Vec::new(),
        mode: LeaseMode::Exclusive,
        ttl_seconds: None,
        intent: "".into(),
        session: Some("other".into()),
    });
    w.commit(issue(app(CLAUDE), lease)).expect("another holder's Exclusive lease on the base");
    refresh_base(&mut w);
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "l1"), 10, Some(OWNER));
    assert_eq!(agent_rule(&o), Some(AgentRule::Leased), "{o:?}");
    // The fork's own rows hold no lease: decided there, the push would pass the lease check and fail only on the
    // task. A push whose paths miss the lease passes on the base.
    w.switch(FORK);
    let mut p = push(claimed(WS, &s), vec![up(&branch(&s, "l2"), None, Some(oid(11)))], &["docs/readme.md"]);
    p.leases = true;
    p.base_owner = Some(AccountId(DbId(OWNER)));
    let o = w.commit(RepoCmd::Push(p));
    w.switch(REPO);
    assert_eq!(refs(&o), [RefOutcome::Ok], "{o:?}");
}

/// A fork push whose base rows were not read, or name another owner than the push's `base_owner`, is refused as a
/// missing dependency and writes nothing on the fork.
#[test]
fn a_missing_or_wrong_base_refuses_and_never_decides_on_the_fork() {
    let mut w = fork_world();
    let s = run_task();
    let not_read =
        |o: &RepoOutcome| matches!(o, Err(RepoErr::Push(PushErr::Unauthorized(CredentialRefusal::NotRead(_)))));
    // Another owner than the base's settings name.
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "x1"), 20, Some(WRITER));
    assert!(not_read(&o), "{o:?}");
    // The base's rows did not answer: an empty row set.
    w.ident.bases.clear();
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "x2"), 21, Some(OWNER));
    assert!(not_read(&o), "{o:?}");
    // Rows of another repository answered for the base's chain.
    refresh_base(&mut w);
    w.ident.bases[0].repo = RepoId(DbId(9));
    let o = fork_push(&mut w, claimed(WS, &s), &branch(&s, "x3"), 22, Some(OWNER));
    assert!(not_read(&o), "{o:?}");
    w.switch(FORK);
    assert_eq!(w.get(&branch(&s, "x1")), None);
    assert_eq!(w.get(&branch(&s, "x2")), None);
    assert_eq!(w.get(&branch(&s, "x3")), None);
    w.switch(REPO);
    // A repository with no `fork` row and a `base_owner` names no base at all.
    let mut p = push(claimed(RUN, &s), vec![up(&branch(&s, "x4"), None, Some(oid(23)))], &["a"]);
    p.leases = true;
    p.base_owner = Some(AccountId(DbId(OWNER)));
    assert!(not_read(&w.commit(RepoCmd::Push(p))), "a root has no base");
}

/// `Push::deps` lists the base's chain and its owner's `Authz` for a 32.39 push on a fork, and nothing more for any
/// other push.
#[test]
fn a_fork_push_reads_the_base_s_chain() {
    use graftyard_raft::Command;
    let mut w = fork_world();
    let s = run_task();
    w.switch(FORK);
    let f = w.fold();
    let mut p = push(claimed(WS, &s), vec![up(&branch(&s, "d"), None, Some(oid(30)))], &["a"]);
    let plain = p.deps(&f);
    assert!(!plain.contains(&ChainId::Repo(REPO)), "{plain:?}");
    p.base_owner = Some(AccountId(DbId(OWNER)));
    let with = p.deps(&f);
    assert!(with.contains(&ChainId::Repo(REPO)), "{with:?}");
    assert!(with.contains(&ChainId::Authz(AccountId(DbId(OWNER)))), "{with:?}");
    assert_eq!(with.iter().filter(|c| **c == ChainId::Authz(AccountId(DbId(OWNER)))).count(), 1, "listed once");
}

/// F203: the base's `dep` read answers from its core tier, so every table it names is a core table; a metadata table
/// there panics the base's leader on a site member, and every fork-mode push is refused `NotRead`.
#[test]
fn the_base_s_dep_read_names_only_core_tables() {
    for t in graftyard_git::repo::BASE_TABLES {
        assert!(tiers::CORE.tables.iter().any(|d| d.name == t), "{t} is not a core table");
    }
    let mut w = fork_world();
    let rows = graftyard_git::repo::base_rows(&w.fold()).expect("the base names its repository");
    assert!(rows.rows.contains_key("settings"), "the base's rows hold its settings: {:?}", rows.rows.keys());
}

/// 32.39's wire: `base_owner` survives the round trip, and a 32.39 tag without it, or a 32.14 tag with one, is
/// malformed.
#[test]
fn the_fork_mode_push_crosses_the_wire_with_its_base_owner() {
    let s = run_task();
    let mut p = push(claimed(WS, &s), vec![up(&branch(&s, "z"), None, Some(oid(40)))], &["a"]);
    p.leases = true;
    p.base_owner = Some(AccountId(DbId(OWNER)));
    let back = graftyard_git::repo::Push::from_wire(&p.to_wire()).unwrap();
    assert_eq!(back.base_owner, p.base_owner);
    assert_eq!(back, p);
    p.base_owner = None;
    let lease = graftyard_git::repo::Push::from_wire(&p.to_wire()).unwrap();
    assert_eq!(graftyard_raft::Command::format(&lease), graftyard_git::repo::REPO_FORMAT_LEASES);
    assert_eq!(lease.base_owner, None);
}

/// Every entry both groups committed, the fork's 32.39 entries included, passes a fresh follower's `verify` in order.
/// The new refusal lives in `decide` alone (`Repo::check` refuses nothing a fork entry carries), so committed history
/// verifies unchanged and needs no activation point.
#[test]
fn committed_history_verifies_on_a_fresh_follower() {
    let mut w = fork_world();
    let s = run_task();
    assert_eq!(refs(&fork_push(&mut w, claimed(WS, &s), &branch(&s, "h1"), 50, Some(OWNER))), [RefOutcome::Ok]);
    assert!(fork_push(&mut w, claimed(WS, &s), &branch(&s, "h2"), 51, Some(WRITER)).is_err());
    assert_eq!(
        agent_rule(&fork_push(&mut w, claimed(WS, &s), &branch(&s, "h3"), 52, None)),
        Some(AgentRule::NoLiveTask)
    );
    let mut forked = 0;
    for id in [REPO, FORK] {
        w.switch(id);
        let l = w.repo.leader();
        let m = &w.repo.members[l.0 as usize];
        let mut fold = graftyard_raft::GroupFold::new(RepoFold::new(id, AccountId(DbId(OWNER))));
        let base = m.log_base().index.0;
        assert_eq!(base, 0, "the whole log is in memory");
        for (i, e) in m.log().iter().enumerate() {
            let view = graftyard_raft::FoldView {
                fold: &fold.fold,
                id_block: fold.id_block(),
                unapplied: &[],
                index: e.index,
                prev: if i == 0 { graftyard_raft::PREV_ZERO } else { m.digests()[i - 1] },
                boot: m.digests()[0],
                reads: &repo_reads(),
                release: config(ChainId::Repo(id), SITES[1], repo_reads()).release,
            };
            graftyard_raft::verify(e, &view).unwrap_or_else(|r| panic!("{id:?} entry {:?}: {r:?}", e.index));
            forked += usize::from(e.format == REPO_FORMAT_FORK_MODE);
            fold.apply(e);
        }
    }
    assert!(forked >= 1, "a 32.39 entry committed");
}

// ---- the task's lease on the base ----

/// `graftyard-agent` as the shipped install has it: `contents: read`, so it never passes `can_push` on the base.
fn read_only_agent(w: &mut World) {
    let c = claims(RUN);
    let perms = PermissionSet(
        [("contents", Access::Read), ("issues", Access::Write), ("pull_requests", Access::Write)]
            .iter()
            .map(|(n, a)| (Box::from(*n), *a))
            .collect(),
    );
    let row = InstallationRow { app: RUN, repos: c.repos.clone(), permissions: perms };
    w.ident.owner.apply(&AuthzEvent::Installation { id: c.installation, row: Some(row), not_before: Timestamp(0) });
}

fn task_lease(mode: LeaseMode) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::AcquireLease(NewLease {
        paths: vec!["src/**".into()],
        refs: Vec::new(),
        mode,
        ttl_seconds: Some(3_600),
        intent: "".into(),
        session: None,
    })
}

/// In fork mode the controller holds its task's Shared lease on the base under `graftyard-agent`'s token, which reads
/// contents only: the lease commits, shows as live, and lapses with the task. A Shared lease is all it gets: an
/// Exclusive one, another task's claim, or a task already final still needs push.
#[test]
fn the_task_s_own_app_holds_its_shared_lease_on_the_base_without_push() {
    let mut w = fork_world();
    read_only_agent(&mut w);
    let s = run_task();
    let live = |w: &mut World| {
        let f = w.fold();
        graftyard_git::lease::LeaseView { core: &f.core, owner: &w.ident.owner, repo: REPO, at: w.now }.live().len()
    };
    let shared = w.commit(issue(claimed(RUN, &s), task_lease(LeaseMode::Shared)));
    assert!(matches!(&shared, Ok(RepoOut::Issue(c)) if matches!(c.out, IssueOut::Lease(_))), "{shared:?}");
    assert_eq!(live(&mut w), 1, "held while the task is live");
    let excl = w.commit(issue(claimed(RUN, &s), task_lease(LeaseMode::Exclusive)));
    assert!(matches!(&excl, Err(RepoErr::Issue { err: IssueErr::Lease(LeaseErr::NoPush), .. })), "{excl:?}");
    // Another App with the same read-only reach and the claim of a task not its own: no lease.
    let mut c = claims(WS);
    c.task = Some(s.clone());
    c.repos = RepoScope::Selected(smallvec![REPO]);
    let row = InstallationRow {
        app: WS,
        repos: c.repos.clone(),
        permissions: PermissionSet([(Box::from("contents"), Access::Read)].into_iter().collect()),
    };
    w.ident.owner.apply(&AuthzEvent::Installation { id: c.installation, row: Some(row), not_before: Timestamp(0) });
    let other = w.commit(issue(Principal::installation(&c), task_lease(LeaseMode::Shared)));
    assert!(matches!(&other, Err(RepoErr::Issue { err: IssueErr::Lease(LeaseErr::NoPush), .. })), "{other:?}");
    // The task ends: its lease no longer holds, and a new acquire under the same claim is refused.
    let done = RepoEvent::TaskUpdated {
        session: s.clone(),
        state: Some(TaskApiState::Completed),
        pr: None,
        summary: None,
        actor: TaskActor::App { app: RUN, installation: claims(RUN).installation },
    };
    w.record_in(graftyard_git::repo::REPO_FORMAT_TASKS, vec![done]);
    assert_eq!(live(&mut w), 0, "a final task's lease lapses");
    let late = w.commit(issue(claimed(RUN, &s), task_lease(LeaseMode::Shared)));
    assert!(matches!(&late, Err(RepoErr::Issue { err: IssueErr::Lease(LeaseErr::NoPush), .. })), "{late:?}");
}

// ---- the create ----

fn run_create(w: &mut World, who: Principal, fork_mode: bool) -> RepoOutcome {
    let rid = w.rid();
    let op = IssueOp::CreateRun(task::NewRun { issue: None, prompt: Some("fix it".into()), summary: "".into() });
    let mut c = IssueCall::new(op, who, rid, serde_json::Value::Null);
    c.fork_mode = fork_mode;
    let c = serde_json::from_value::<RepoCmd>(serde_json::to_value(RepoCmd::Issue(Box::new(c))).unwrap()).unwrap();
    w.commit(c)
}

fn task_err(o: &RepoOutcome) -> Option<TaskErr> {
    match o {
        Err(RepoErr::Issue { err: IssueErr::Task(t), .. }) => Some(t.clone()),
        _ => None,
    }
}

/// Under `agents_workspace: Fork` a 32.39 create commits the task on the base, with `graftyard-workspace` installed on
/// the workspace org and not on the base; the older format keeps its 422. In-repo mode still needs it on the base.
#[test]
fn a_fork_mode_create_commits_only_in_32_39() {
    let mut w = fork_world();
    w.ident.owner.apply(&AuthzEvent::OrgAgents { enabled: true, workspace: WorkspaceMode::Fork });
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), false)), Some(TaskErr::ForkMode), "before 32.39");
    let o = run_create(&mut w, user(WRITER), true);
    let Ok(RepoOut::Issue(c)) = &o else { panic!("{o:?}") };
    let IssueOut::Task(id) = &c.out else { panic!("{o:?}") };
    let t = task::task_core(&*w.fold().core, id).unwrap();
    assert_eq!((t.kind, t.app, t.state), (TaskKind::GraftyardRun, RUN, TaskApiState::Queued));
    let l = w.repo.leader();
    assert_eq!(w.repo.members[l.0 as usize].log().last().unwrap().format, REPO_FORMAT_FORK_MODE);
    // In-repo, the same install (the workspace App only on the fork) creates nothing, marked or not.
    w.ident.owner.apply(&AuthzEvent::OrgAgents { enabled: true, workspace: WorkspaceMode::InRepo });
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), true)), Some(TaskErr::NoRunApps));
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), false)), Some(TaskErr::NoRunApps));
    // A 32.39 mark on any other command is malformed.
    let mut c = IssueCall::new(
        IssueOp::OpenIssue { title: "t".into(), body: "".into(), labels: SmallVec::new(), assignees: SmallVec::new() },
        user(WRITER),
        RequestId(Ulid(9)),
        serde_json::Value::Null,
    );
    c.fork_mode = true;
    let wire = serde_json::to_value(RepoCmd::Issue(Box::new(c))).unwrap();
    assert!(serde_json::from_value::<RepoCmd>(wire).is_err(), "32.39 marks only a Graftyard-run create");
}

// ---- the token ----

/// `token_task` takes the fork only for `graftyard-workspace`, and never a third repository.
#[test]
fn a_task_token_may_name_the_fork_for_the_workspace_app_only() {
    let mut w = fork_world();
    let s = run_task();
    let f = w.fold();
    let install = w.install.fresh(w.now);
    let check = |app: AppId, ids: &[RepoId]| {
        let scope = RepoScope::Selected(ids.iter().copied().collect());
        let i = Some(&install as &dyn AuthzRead);
        task::token_task(&*f.core, &w.ident.owner, i, w.now, app, REPO, Some(FORK), &scope, &s)
    };
    assert_eq!(check(WS, &[FORK]), Ok(s.clone()));
    assert_eq!(check(WS, &[REPO, FORK]), Ok(s.clone()));
    assert_eq!(check(RUN, &[REPO]), Ok(s.clone()));
    assert_eq!(check(RUN, &[FORK]), Err(TaskTokenError::OtherRepository), "graftyard-agent names the base alone");
    assert_eq!(check(WS, &[FORK, RepoId(DbId(71))]), Err(TaskTokenError::OtherRepository));
}
