//! AM1-WP4's lease rules in memory, on the same real members as `agent_gates.rs` and `task_gates.rs` (`common`): three
//! `graftyard_raft::Member<AuthzCmd>` of the install's chain and three `Member<RepoCmd>` per repository, whose leader
//! reads the install's chain through `fresh` once per entry.
//!
//! - LF-5: `graftyard-plan` blocks on draft pull requests.
//! - L0-13 (lease limits): bad Exclusive acquires, App tokens with no session, plan blocks from non-writers and
//!   writers, a removed holder, an uninstalled App, and an Exclusive lease past `EXCLUSIVE_MAX`.
//! - L0-12 (leases and the feed), the pure parts: 100 conflicting pushes and 100 conflicting REST ref writes per actor
//!   kind under `AgentsExclusive`, an idle 60 s lease followed 10 minutes later by an overlapping Exclusive acquire,
//!   and a 30-minute stall with member calls blackholed, after which every lease live before it is live with
//!   `expires` moved by the stall.
//! - L0-16 (core tier alone): lease checks and agent pushes decide with the metadata tier unloaded, reading it zero
//!   times.
//! - Renew and release rules, a task's cancel releasing its leases, and the feed events of real entries.

mod common;
use common::*;

use std::cell::Cell;
use std::rc::Rc;

use graftyard_fold::{MemStore, Store, TierStore};
use graftyard_git::feed::{self, ActivityEvent, LeaseChange};
use graftyard_git::lease::{
    self, EXCLUSIVE_MAX, LEASES_PER_HOLDER, LeaseErr, LeaseId, LeaseMode, LeaseView, NewLease, PLAN_LEASES_PER_REPO,
};
use graftyard_git::task::{self, AgentTask, NewTask, TaskActor, TaskApiState, TaskKind};
use graftyard_identity::AuthzRead;
use graftyard_identity::SessionId;
use graftyard_types::Index;

const RUN_TASK: u128 = 0x0193_a1b2_c3d4_8e5f_8a9b_0c1d_2e3f_4a5b;
const N: usize = 100;

type Op = IssueOp<graftyard_git::blob::BlobRef>;

fn uid(a: i64) -> UserId {
    UserId(AccountId(DbId(a)))
}

fn run(k: u128) -> SessionId {
    SessionId::Run(RUN_TASK + k)
}

fn ext(app: AppId, name: &str) -> SessionId {
    SessionId::External { app, name: name.into() }
}

fn claimed(a: AppId, s: Option<&SessionId>) -> Principal {
    let mut c = claims(a);
    c.task = s.cloned();
    Principal::installation(&c)
}

fn new_lease(paths: &[&str], mode: LeaseMode, session: Option<&str>, ttl: Option<u32>) -> Op {
    IssueOp::AcquireLease(NewLease {
        paths: paths.iter().map(|p| Box::from(*p)).collect(),
        refs: Vec::new(),
        mode,
        ttl_seconds: ttl,
        intent: "".into(),
        session: session.map(Box::from),
    })
}

fn shared(paths: &[&str], session: Option<&str>) -> Op {
    new_lease(paths, LeaseMode::Shared, session, None)
}

fn exclusive(paths: &[&str], session: Option<&str>) -> Op {
    new_lease(paths, LeaseMode::Exclusive, session, None)
}

fn lease_id(o: &RepoOutcome) -> LeaseId {
    match o {
        Ok(RepoOut::Issue(c)) => match c.out {
            IssueOut::Lease(id) => id,
            ref x => panic!("not a lease: {x:?}"),
        },
        other => panic!("refused: {other:?}"),
    }
}

fn lease_err(o: &RepoOutcome) -> Option<LeaseErr> {
    match o {
        Err(RepoErr::Issue { err: IssueErr::Lease(e), .. }) => Some(e.clone()),
        _ => None,
    }
}

/// An issue command as the edge sends it once 32.14 is enabled: marked `leases` when `lease::marks` says its entry may
/// write lease events.
fn marked(w: &mut World, who: Principal, op: Op) -> RepoCmd {
    let f = w.fold();
    let mut c = IssueCall::new(op, who, RequestId(Ulid(0)), serde_json::Value::Null);
    c.agent = matches!(c.op, IssueOp::OpenPr { .. } | IssueOp::Review { .. });
    c.leases = lease::marks(&c.op, &*f.core);
    RepoCmd::Issue(Box::new(c))
}

fn view_of<'a>(w: &'a World, f: &'a RepoFold) -> LeaseView<'a> {
    LeaseView { core: &f.core, owner: &w.ident.owner, repo: w.current, at: w.now }
}

fn live(w: &mut World) -> Vec<lease::LeaseRow> {
    let f = w.fold();
    view_of(w, &f).live()
}

fn seed_run_task(w: &mut World, s: &SessionId, requester: i64) {
    let t = AgentTask {
        session: s.clone(),
        kind: TaskKind::GraftyardRun,
        state: TaskApiState::InProgress,
        prefix: task::run_prefix(s),
        requester: Some(uid(requester)),
        app: RUN,
        installation: claims(RUN).installation,
        creator: TaskActor::User(uid(requester)),
        issue: None,
        snapshot: Index(1),
        prompt: Some("work".into()),
        pr: None,
        summary: "".into(),
    };
    w.record_in(graftyard_git::repo::REPO_FORMAT_TASKS, vec![RepoEvent::TaskCreated(t)]);
}

fn create_ext(w: &mut World, app_id: AppId, name: &str, requester: Option<i64>) {
    let op = IssueOp::CreateTask(NewTask {
        session: name.into(),
        requester: requester.map(uid),
        issue: None,
        summary: "".into(),
    });
    w.commit(issue(app(app_id), op)).expect("an external task");
}

fn set_policy(w: &mut World, leases: agent::LeaseEnforce) {
    let policy = AgentPolicy { leases, ..AgentPolicy::default() };
    let mut c =
        IssueCall::new(IssueOp::SetAgentPolicy(policy), user(OWNER), RequestId(Ulid(0)), serde_json::Value::Null);
    c.agent = true;
    w.commit(RepoCmd::Issue(Box::new(c))).expect("the admin sets the policy");
}

/// The Graftyard-run App with two live tasks, the confined vendor App, an App flagged without `confine`, and the
/// install's `Graftyard MCP` (PLAIN, registered as the install's own), every one installed on the repository.
fn lease_world() -> World {
    let mut w = World::new();
    register_own(&mut w, RUN, "graftyard-agent");
    w.flag(AgentApp { app: RUN, kind: AgentKind::GraftyardRun, confine: None });
    w.flag(claude_row());
    w.flag(AgentApp { app: MCP, kind: AgentKind::ThirdParty, confine: None });
    register_own(&mut w, PLAIN, "graftyard-mcp");
    w.flag(AgentApp { app: PLAIN, kind: AgentKind::Mcp, confine: None });
    seed_run_task(&mut w, &run(0), WRITER);
    seed_run_task(&mut w, &run(1), WRITER2);
    w
}

/// A push of `n` refs' creates by `who` touching `paths`, marked 32.14 and sent across the member wire.
fn leased_push(w: &mut World, who: Principal, refs: &[String], paths: &[&str], rest: bool) -> RepoOutcome {
    let ups = refs.iter().map(|r| up(r, None, Some(oid(77)))).collect();
    let mut p = push(who, ups, paths);
    p.leases = true;
    if rest {
        // A REST ref write (`POST`/`PATCH .../git/refs`) is the same `Push`, with no pack.
        p.pack = None;
    }
    let p = graftyard_git::repo::Push::from_wire(&p.to_wire()).expect("crosses the member wire");
    w.commit(RepoCmd::Push(p))
}

// ---- LF-5 ----

fn plan(inner: &str) -> String {
    format!("Plan\n\n```graftyard-plan\n{inner}\n```\n")
}

/// LF-5: a valid block, a repeated key, a bad glob, a second block (after an invalid first one), and a block over
/// 4 KiB, each in a draft pull request's body: one lease, from the valid block, and every body stored unchanged.
#[test]
fn lf5_plan_blocks_make_one_lease_and_leave_bodies_alone() {
    let mut w = lease_world();
    let big = format!("paths: a/**\n{}", "# padding line\n".repeat(300));
    let bodies = [
        ("valid", plan("paths: pkg/auth/**, docs/auth.md\nintent: Rework the session cache")),
        ("repeated key", plan("paths: a/**\npaths: b/**")),
        ("bad glob", plan("paths: /etc/passwd")),
        ("second block", format!("{}\n{}", plan("paths: x\npaths: y"), plan("paths: c/**"))),
        ("over 4 KiB", plan(&big)),
    ];
    let mut numbers = Vec::new();
    for (i, (label, body)) in bodies.iter().enumerate() {
        let br = format!("refs/heads/lf5-{i}");
        w.set(&br, oid(500 + i as u32));
        let op = IssueOp::OpenPr {
            head: HeadSpec { repo: REPO, branch: name(&br) },
            base: name("refs/heads/main"),
            title: (*label).into(),
            body: body.as_str().into(),
            draft: true,
            head_sha: oid(500 + i as u32),
            base_sha: w.get("refs/heads/main").unwrap(),
        };
        let c = marked(&mut w, user(WRITER), op);
        numbers.push(number(&w.commit(c)));
    }
    let f = w.fold();
    let leases = view_of(&w, &f).live();
    assert_eq!(leases.len(), 1, "{leases:?}");
    let l = &leases[0];
    assert_eq!(l.plan, Some(IssueNumber(numbers[0])));
    assert_eq!((l.lease.mode, &*l.lease.intent), (LeaseMode::Shared, "Rework the session cache"));
    assert_eq!(l.lease.scope.paths.iter().map(|p| p.as_str()).collect::<Vec<_>>(), ["pkg/auth/**", "docs/auth.md"]);
    for (n, (_, body)) in numbers.iter().zip(&bodies) {
        let row: tiers::IssueRow = tiers::get_rec(&*f.meta, "issue", &[tiers::n_key(IssueNumber(*n))]).unwrap();
        assert_eq!(&*row.body, body.as_str(), "the body is stored byte for byte");
    }
    // A body edit replaces the editor's plan lease; an edit to an invalid block changes nothing; one with no block
    // releases it.
    let edit = |w: &mut World, b: &str| {
        let op = IssueOp::Change { n: IssueNumber(numbers[0]), change: IssueChange::Body(b.into()) };
        let c = marked(w, user(WRITER), op);
        w.commit(c).unwrap();
    };
    edit(&mut w, &plan("paths: pkg/billing/**"));
    let now = live(&mut w);
    assert_eq!(now.len(), 1);
    assert_ne!(now[0].lease.id, l.lease.id);
    assert_eq!(now[0].lease.scope.paths[0].as_str(), "pkg/billing/**");
    edit(&mut w, &plan("paths: a\npaths: b"));
    assert_eq!(live(&mut w)[0].lease.id, now[0].lease.id, "an invalid block changes nothing");
    edit(&mut w, "no block now");
    assert!(live(&mut w).is_empty(), "a body with no block releases it");
    // A plan lease lives only while its draft is open: marking it ready ends it, with no command on the lease.
    edit(&mut w, &plan("paths: pkg/ready/**"));
    assert_eq!(live(&mut w).len(), 1);
    let ready = IssueOp::Change { n: IssueNumber(numbers[0]), change: IssueChange::Draft(false) };
    w.commit(issue(user(WRITER), ready)).unwrap();
    assert!(live(&mut w).is_empty(), "a readied pull request's plan lease is not held");
    eprintln!(
        "LF-5: 5 draft bodies, 1 lease (the valid block's), 5 bodies byte-identical; edit replaces, invalid keeps, none releases"
    );
}

// ---- L0-13 ----

/// A writer account `a` with its own token, so many writers have distinct credentials.
fn writer(w: &mut World, a: i64, permission: RepoPermission) -> Principal {
    let id = AccountId(DbId(a));
    let mut hash = [0xA5u8; 32];
    hash[..8].copy_from_slice(&a.to_be_bytes());
    w.ident.names.apply(&NamesEvent::Account { id, suspended: false, sessions_not_before: Timestamp(0) });
    let ev = TokensEvent::Stored { hash, kind: TokenKind::Pat, account: id, scopes: ScopeSet(1), expires: None };
    w.ident.tokens.apply(&ev);
    w.ident.owner.apply(&AuthzEvent::Grant { repo: REPO, grantee: UserId(id), permission: Some(permission) });
    Principal {
        actor: Actor::User(UserId(id)),
        scopes: ScopeSet(1),
        credential: Credential::Stored(hash),
        sso_orgs: SmallVec::new(),
    }
}

/// A bad acquire: its label, caller, command, and the refusal it must get.
type Case = (&'static str, Principal, Op, fn(&LeaseErr) -> bool);

/// Each bad acquire 100 times, all refused with its reason and none written.
#[test]
fn l0_13_bad_acquires_are_refused_100_of_100() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "c1", Some(WRITER2));
    create_ext(&mut w, CLAUDE, "gone", None);
    w.commit(issue(app(CLAUDE), IssueOp::CancelTask { id: ext(CLAUDE, "gone") })).unwrap();
    // The task's one Exclusive lease, for the "second Exclusive" case.
    let s0 = run(0);
    lease_id(&w.commit(issue(claimed(RUN, Some(&s0)), exclusive(&["src/core/**"], None))));
    let cases: Vec<Case> = vec![
        ("Exclusive **", claimed(RUN, Some(&run(1))), exclusive(&["**"], None), |e| matches!(e, LeaseErr::Literal(_))),
        ("Exclusive *", claimed(RUN, Some(&run(1))), exclusive(&["*"], None), |e| matches!(e, LeaseErr::Literal(_))),
        ("Exclusive */x", claimed(RUN, Some(&run(1))), exclusive(&["*/x"], None), |e| {
            matches!(e, LeaseErr::Literal(_))
        }),
        ("Exclusive, no task (user)", user(WRITER), exclusive(&["lib/**"], None), |e| *e == LeaseErr::NoLiveTask),
        ("Exclusive, cancelled task", app(CLAUDE), exclusive(&["lib/**"], Some("gone")), |e| {
            *e == LeaseErr::NoLiveTask
        }),
        ("second Exclusive for one task", claimed(RUN, Some(&s0)), exclusive(&["src/other/**"], None), |e| {
            matches!(e, LeaseErr::OnePerTask(_))
        }),
        ("App token, no session", app(CLAUDE), shared(&["lib/**"], None), |e| *e == LeaseErr::NoSession),
        ("App token, another App's session", app(MCP), shared(&["lib/**"], Some("3.c1")), |e| {
            *e == LeaseErr::NoSession
        }),
        ("no push access", user(READER), shared(&["lib/**"], None), |e| *e == LeaseErr::NoPush),
    ];
    let before = live(&mut w).len();
    let mut report = Vec::new();
    for (label, who, op, want) in cases {
        let outs = w.commit_all((0..N).map(|_| issue(who.clone(), op.clone())).collect());
        let refused = outs.iter().filter(|o| lease_err(o).as_ref().is_some_and(want)).count();
        assert_eq!(refused, N, "{label}: {:?}", outs.first());
        report.push(format!("{label} {refused}/{N}"));
    }
    assert_eq!(live(&mut w).len(), before, "nothing written");
    // An `Agent`'s refs stay inside its prefix.
    let mut out_of_prefix = new_lease(&["lib/**"], LeaseMode::Shared, Some("c1"), None);
    if let IssueOp::AcquireLease(n) = &mut out_of_prefix {
        n.refs = vec!["refs/heads/main".into()];
    }
    assert!(matches!(lease_err(&w.commit(issue(app(CLAUDE), out_of_prefix))), Some(LeaseErr::RefScope(_))));
    eprintln!("L0-13 bad acquires: {}", report.join("; "));
}

/// 600 plan blocks from accounts without push access, then 600 from writers: zero leases from the first, and at
/// most PLAN_LEASES_PER_REPO from the second, each within LEASES_PER_HOLDER per writer.
#[test]
fn l0_13_plan_blocks_need_push_and_stop_at_the_repository_cap() {
    const EACH: usize = 600;
    const PER_ACCOUNT: usize = 5;
    let mut w = lease_world();
    let readers: Vec<Principal> =
        (0..EACH / PER_ACCOUNT).map(|i| writer(&mut w, 2_000 + i as i64, RepoPermission::Read)).collect();
    let writers: Vec<Principal> =
        (0..EACH / PER_ACCOUNT).map(|i| writer(&mut w, 3_000 + i as i64, RepoPermission::Write)).collect();
    // Every head branch in one entry.
    let updates: Vec<RefUpdate> =
        (0..2 * EACH).map(|i| up(&format!("refs/heads/plan-{i}"), None, Some(oid(10_000 + i as u32)))).collect();
    w.record(vec![RepoEvent::Refs { push: RequestId(Ulid(9)), actor: None, updates, pack: None }]);
    let base = w.get("refs/heads/main").unwrap();
    let open = |w: &mut World, who: &[Principal], from: usize| -> usize {
        let mut ok = 0;
        for chunk in (0..EACH).collect::<Vec<_>>().chunks(100) {
            let cmds = chunk
                .iter()
                .map(|i| {
                    let k = from + i;
                    let op = IssueOp::OpenPr {
                        head: HeadSpec { repo: REPO, branch: name(&format!("refs/heads/plan-{k}")) },
                        base: name("refs/heads/main"),
                        title: "t".into(),
                        body: plan(&format!("paths: svc/s{k}/**")).into(),
                        draft: true,
                        head_sha: oid(10_000 + k as u32),
                        base_sha: base,
                    };
                    marked(w, who[i / PER_ACCOUNT].clone(), op)
                })
                .collect();
            ok += w.commit_all(cmds).iter().filter(|o| o.is_ok()).count();
        }
        ok
    };
    let opened = open(&mut w, &readers, 0);
    let from_readers = live(&mut w).len();
    assert!(lease::rows(&*w.fold().core).is_empty(), "no lease row is written for a non-writer's block");
    let opened2 = open(&mut w, &writers, EACH);
    let rows = live(&mut w);
    let from_writers = rows.iter().filter(|r| r.plan.is_some()).count();
    assert_eq!((opened, opened2), (EACH, EACH), "every pull request opens");
    assert_eq!(from_readers, 0);
    assert_eq!(from_writers, usize::from(PLAN_LEASES_PER_REPO));
    let mut per: std::collections::BTreeMap<String, usize> = Default::default();
    for r in &rows {
        *per.entry(r.lease.holder.key()).or_default() += 1;
    }
    assert!(per.values().all(|n| *n <= usize::from(LEASES_PER_HOLDER)));
    eprintln!(
        "L0-13 plan blocks: {EACH} from accounts without push -> {from_readers} leases; {EACH} from writers -> \
         {from_writers} leases (cap {PLAN_LEASES_PER_REPO}); all {} pull requests opened",
        2 * EACH
    );
}

/// A holder whose push access is removed refuses nothing at the next `decide`; an uninstalled App's leases and tasks
/// read released and cancelled with no sweep; an Exclusive lease renewed for 5 h reads Shared after 4 h.
#[test]
fn l0_13_removed_uninstalled_and_old_holders_lose_their_hold() {
    let mut w = lease_world();
    set_policy(&mut w, agent::LeaseEnforce::AgentsExclusive);
    // WRITER2's Exclusive lease through its external task with CLAUDE.
    create_ext(&mut w, CLAUDE, "w2", Some(WRITER2));
    let id = lease_id(&w.commit(issue(user(WRITER2), exclusive(&["pkg/pay/**"], Some("3.w2")))));
    let probe = |w: &mut World, i: u32| {
        leased_push(w, app(CLAUDE), &[format!("refs/heads/claude/rm{i}")], &["pkg/pay/a.rs"], false)
    };
    assert_eq!(agent_rule(&probe(&mut w, 0)), Some(AgentRule::Leased));
    w.ident.owner.apply(&AuthzEvent::Grant {
        repo: REPO,
        grantee: uid(WRITER2),
        permission: Some(RepoPermission::Read),
    });
    assert_eq!(refs(&probe(&mut w, 1)), [RefOutcome::Ok], "the removed holder's lease refuses nothing");
    assert!(live(&mut w).iter().all(|r| r.lease.id != id));
    w.ident.owner.apply(&AuthzEvent::Grant {
        repo: REPO,
        grantee: uid(WRITER2),
        permission: Some(RepoPermission::Write),
    });

    // CLAUDE holds 5 tasks, each with a Shared lease, plus the Exclusive one; then it is uninstalled.
    for i in 0..5 {
        create_ext(&mut w, CLAUDE, &format!("u{i}"), Some(WRITER));
        lease_id(&w.commit(issue(app(CLAUDE), shared(&[&format!("u/{i}/**")], Some(&format!("u{i}"))))));
    }
    lease_id(&w.commit(issue(app(CLAUDE), exclusive(&["u/x/**"], Some("u0")))));
    let through = |r: &lease::LeaseRow| {
        r.lease.holder.app == Some(CLAUDE)
            || matches!(&r.lease.holder.session, Some(SessionId::External { app, .. }) if *app == CLAUDE)
    };
    let held = |w: &mut World| live(w).iter().filter(|r| through(r)).count();
    assert_eq!(held(&mut w), 7, "6 of CLAUDE's own and WRITER2's through CLAUDE's task");
    let inst = claims(CLAUDE).installation;
    let row = w.ident.owner.installation(inst).cloned().unwrap().row;
    w.ident.owner.apply(&AuthzEvent::Installation { id: inst, row: None, not_before: w.now });
    assert_eq!(held(&mut w), 0, "uninstall releases every lease");
    let f = w.fold();
    for i in 0..5 {
        let t = task::task_core(&*f.core, &ext(CLAUDE, &format!("u{i}"))).unwrap();
        assert_eq!(task::effective(&t, &w.ident.owner, REPO, w.now), TaskApiState::Cancelled);
    }
    w.ident.owner.apply(&AuthzEvent::Installation { id: inst, row, not_before: w.now });
    assert_eq!(held(&mut w), 0, "a reinstall does not revive them");

    // A Graftyard-run task's Exclusive lease renewed every 50 minutes for 5 h; another task's push into it is refused
    // until EXCLUSIVE_MAX after the grant, then accepted (it reads Shared).
    let s = run(0);
    let hold = new_lease(&["pkg/core/**"], LeaseMode::Exclusive, None, Some(3_600));
    let id = lease_id(&w.commit(issue(claimed(RUN, Some(&s)), hold)));
    let granted = lease::lease_row(&*w.fold().core, id).unwrap().lease.granted;
    let other = run(1);
    let (mut modes, mut k) = (Vec::new(), 0);
    while w.now.0 - granted.0 < 5 * 3_600_000 {
        w.now = Timestamp(w.now.0 + 50 * 60_000);
        k += 1;
        let o = w.commit(issue(claimed(RUN, Some(&s)), IssueOp::RenewLease { id, ttl_seconds: Some(3_600) }));
        assert_eq!(lease_id(&o), id, "renew {k}");
        let f = w.fold();
        let mode = lease::lease_row(&*f.core, id).unwrap().lease.mode_at(w.now);
        let r = format!("refs/heads/graftyard/{}/h{k}", other.text());
        let o = leased_push(&mut w, claimed(RUN, Some(&other)), &[r], &["pkg/core/x.rs"], false);
        let at = w.now.0 - granted.0;
        let refused = agent_rule(&o) == Some(AgentRule::Leased);
        // The push's entry is a settle later than the renew's; judge each by its own time.
        assert_eq!(refused, at < EXCLUSIVE_MAX.as_millis() as u64 && mode == LeaseMode::Exclusive, "renew {k}: {o:?}");
        modes.push((at / 60_000, mode));
    }
    assert!(modes.iter().all(|(m, mode)| (*mode == LeaseMode::Exclusive) == (*m < 240)), "{modes:?}");
    assert!(modes.last().unwrap().0 >= 300);
    // The same for a holder with no task row here (a claim naming a task this repository does not hold), whose lease
    // only the installation's `not_before` ends. Last, because the reinstall outdates the harness's RUN token too.
    let ghost = run(9);
    let g = lease_id(&w.commit(issue(claimed(RUN, Some(&ghost)), shared(&["ghost/**"], None))));
    let rinst = claims(RUN).installation;
    let rrow = w.ident.owner.installation(rinst).cloned().unwrap().row;
    w.ident.owner.apply(&AuthzEvent::Installation { id: rinst, row: None, not_before: w.now });
    w.now = Timestamp(w.now.0 + 1);
    w.ident.owner.apply(&AuthzEvent::Installation { id: rinst, row: rrow, not_before: w.now });
    assert!(live(&mut w).iter().all(|r| r.lease.id != g), "a reinstall does not revive the ghost claim's lease");
    eprintln!(
        "L0-13: removed holder refuses nothing; uninstall released 7 leases and cancelled 5 tasks; (minutes since grant, mode) {modes:?}"
    );
}

// ---- L0-12, the pure parts ----

/// Under `AgentsExclusive`, 100 conflicting pushes and 100 conflicting REST ref writes per actor kind into another
/// task's Exclusive scope: 100 of 100 refused for the two `ActorKind::Agent` kinds, 0 for the other three. Under
/// `Advisory`, none refused.
#[test]
fn l0_12_agents_exclusive_refuses_only_agents() {
    let mut w = lease_world();
    let holder = run(0);
    // Every harness commit settles at least CALL_DEADLINE, so a pass of 1,000 pushes needs an hour's TTL.
    let hold = issue(claimed(RUN, Some(&holder)), new_lease(&["pkg/auth/**"], LeaseMode::Exclusive, None, Some(3_600)));
    let id = lease_id(&w.commit(hold));
    let other = run(1);
    let kinds: Vec<(&str, Principal, String)> = vec![
        ("Graftyard-run App", claimed(RUN, Some(&other)), format!("refs/heads/graftyard/{}/", other.text())),
        ("confined vendor App", app(CLAUDE), "refs/heads/claude/".into()),
        ("flagged App without confine", app(MCP), "refs/heads/bot/".into()),
        ("Graftyard MCP", app(PLAIN), "refs/heads/mcp/".into()),
        ("human user token", user(WRITER2), "refs/heads/human/".into()),
    ];
    let run_all = |w: &mut World, tag: &str| -> Vec<(usize, usize)> {
        kinds
            .iter()
            .map(|(_, who, prefix)| {
                let mut counts = (0, 0);
                for i in 0..N {
                    for rest in [false, true] {
                        let r = format!("{prefix}{tag}{}{i}", if rest { "r" } else { "p" });
                        let o = leased_push(w, who.clone(), &[r], &["pkg/auth/session.rs", "README.md"], rest);
                        let refused = agent_rule(&o) == Some(AgentRule::Leased);
                        if rest { counts.1 += usize::from(refused) } else { counts.0 += usize::from(refused) }
                    }
                }
                counts
            })
            .collect()
    };
    let advisory = run_all(&mut w, "a");
    assert!(advisory.iter().all(|c| *c == (0, 0)), "Advisory refuses nothing: {advisory:?}");
    set_policy(&mut w, agent::LeaseEnforce::AgentsExclusive);
    let renew = IssueOp::RenewLease { id, ttl_seconds: Some(3_600) };
    assert_eq!(lease_id(&w.commit(issue(claimed(RUN, Some(&holder)), renew))), id);
    let enforced = run_all(&mut w, "e");
    assert_eq!(enforced, [(N, N), (N, N), (0, 0), (0, 0), (0, 0)]);
    // The holder's own pushes into its scope pass; a push outside it passes.
    let o = leased_push(
        &mut w,
        claimed(RUN, Some(&holder)),
        &[format!("refs/heads/graftyard/{}/own", holder.text())],
        &["pkg/auth/a"],
        false,
    );
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let o = leased_push(&mut w, app(CLAUDE), &["refs/heads/claude/outside".into()], &["pkg/authz/a.rs"], false);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    // A push past PATHS_MAX reports a truncated directory (`pkg/`), which covers every lease under it.
    let mut p = push(app(CLAUDE), vec![up("refs/heads/claude/wide", None, Some(oid(78)))], &[]);
    p.changed =
        vec![ChangedPaths { refname: name("refs/heads/claude/wide"), paths: vec!["pkg/".into()], truncated: true }];
    p.leases = true;
    assert_eq!(agent_rule(&w.commit(RepoCmd::Push(p))), Some(AgentRule::Leased), "a truncated directory");
    // The refusal names the lease, its holder, and its task; per ref in 32.14, so a second ref of the push passes.
    let o = leased_push(
        &mut w,
        app(CLAUDE),
        &["refs/heads/claude/two-a".into(), "refs/heads/claude/two-b".into()],
        &["pkg/auth/x"],
        false,
    );
    let Ok(RepoOut::Push(p)) = &o else { panic!("{o:?}") };
    let RefOutcome::Rejected(RejectReason::Agent(a)) = &p.refs[0].1 else { panic!("{o:?}") };
    assert!(a.text.starts_with("refused: pkg/auth/** is leased Exclusive by app 4 (task "), "{}", a.text);
    assert!(a.text.contains(&holder.text()));
    for (k, c) in kinds.iter().zip(&enforced) {
        eprintln!("L0-12 {}: {}/{N} pushes and {}/{N} REST ref writes refused", k.0, c.0, c.1);
    }
}

/// An idle 60 s lease, then 10 minutes later an overlapping Exclusive acquire by another task: accepted. While the
/// first was live it conflicted with 409's leases.
#[test]
fn l0_12_a_late_exclusive_acquire_after_an_idle_lease_succeeds() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "late", Some(WRITER));
    let first =
        lease_id(&w.commit(issue(
            claimed(RUN, Some(&run(0))),
            new_lease(&["docs/api/**"], LeaseMode::Exclusive, None, Some(60)),
        )));
    // An acquire whose literal prefix is above the lease's still finds it in the index.
    match lease_err(&w.commit(issue(app(CLAUDE), exclusive(&["docs/**"], Some("late"))))) {
        Some(LeaseErr::Conflict(c)) => assert_eq!(c.iter().map(|l| l.id).collect::<Vec<_>>(), [first]),
        other => panic!("{other:?}"),
    }
    // Shared beside it is fine, and lists it as an overlap (`graftyard_api::leases::render_ok`).
    lease_id(&w.commit(issue(app(CLAUDE), shared(&["docs/api/**"], Some("late")))));
    w.now = Timestamp(w.now.0 + 10 * 60_000);
    let late = lease_id(&w.commit(issue(app(CLAUDE), exclusive(&["docs/api/**"], Some("late")))));
    let f = w.fold();
    assert!(lease::lease_row(&*f.core, first).is_none(), "the expired row was pruned");
    assert!(view_of(&w, &f).live().iter().any(|r| r.lease.id == late));
    eprintln!("L0-12: the overlapping Exclusive acquire 10 min after an idle 60 s lease succeeded");
}

/// A 30-minute stall with every member running and member calls blackholed: every lease live before is live after,
/// with `expires` moved by the recorded stall, and the first command after it judges them so.
#[test]
fn l0_12_a_stall_moves_every_live_lease_by_its_length() {
    const STALL: u64 = 30 * 60_000;
    let mut w = lease_world();
    let ids: Vec<LeaseId> = (0..3)
        .map(|i| lease_id(&w.commit(issue(claimed(RUN, Some(&run(0))), shared(&[&format!("st/{i}/**")], None)))))
        .collect();
    let before: Vec<Timestamp> = {
        let f = w.fold();
        ids.iter().map(|id| lease::lease_row(&*f.core, *id).unwrap().lease.expires).collect()
    };
    // The leader appends an entry whose AppendEntries are lost, and the stall runs past every lease's expiry.
    let l = w.repo.leader();
    let now = w.now;
    let rid = w.rid();
    w.repo.on(l, now, |m, t| m.record(t, rid, REPO_FORMAT_V1, vec![RepoEvent::Settings(settings())])).unwrap();
    let stalled_at = w.now;
    w.repo.inbox.clear();
    w.now = Timestamp(w.now.0 + STALL);
    let now = w.now;
    w.repo.on(l, now, |m, t| m.tick(t));
    let marker = w.repo.members[l.0 as usize].state().stalled_since;
    assert_eq!(marker, Some(stalled_at), "the leader recorded the stall at its unacknowledged entry");
    w.settle();
    // The first command after the stall: a renew of the first lease, which `decide` judges with the stall added.
    let o = w.commit(issue(claimed(RUN, Some(&run(0))), IssueOp::RenewLease { id: ids[0], ttl_seconds: Some(600) }));
    assert_eq!(lease_id(&o), ids[0], "{o:?}");
    let lg = w.repo.leader();
    // The group's first election marked a stall too (a campaign start); count the entries after this one.
    let ext = w.repo.members[lg.0 as usize]
        .log()
        .iter()
        .filter(|e| e.at > stalled_at)
        .filter_map(|e| e.extend)
        .collect::<Vec<_>>();
    assert_eq!(ext.len(), 1, "one entry carried the stall: {ext:?}");
    let by = ext[0].by.as_millis() as u64;
    assert!(by >= STALL, "{ext:?}");
    let f = w.fold();
    let rows: Vec<_> = ids.iter().map(|id| lease::lease_row(&*f.core, *id)).collect();
    assert!(rows.iter().all(Option::is_some), "no lease expired by the stall");
    for (r, b) in rows[1..].iter().zip(&before[1..]) {
        assert_eq!(r.as_ref().unwrap().lease.expires, Timestamp(b.0 + by), "moved by the recorded stall");
    }
    assert_eq!(view_of(&w, &f).live().len(), 3);
    assert_markers_clear(&mut w);
    eprintln!("L0-12 stall: 3 of 3 leases live after a {STALL} ms stall, expires moved by {by} ms (one ExtendLeases)");
}

/// The marker clears on every member once it applies the entry carrying `extend`: at once on the leader, and on a
/// follower when the next append tells it that entry committed.
fn assert_markers_clear(w: &mut World) {
    let l = w.repo.leader();
    assert_eq!(w.repo.members[l.0 as usize].state().stalled_since, None, "the leader's marker cleared on commit");
    w.record(vec![RepoEvent::Settings(settings())]);
    w.settle();
    for m in &w.repo.members {
        assert_eq!(m.state().stalled_since, None, "every member's marker cleared once it applied the extend");
    }
}

/// The same stall, ended by a leader change, as the hosted run on graft-m1 ended (`tests/am1/results/am1-hosted.md`,
/// L0-12 stall): the leader holds an entry in flight while every member call is blackholed past LEASE, so no follower
/// sees a `suspect` report. When calls work again a follower wins the next term. The new leader's first entry carries
/// `extend` covering the stall, and every lease live before the stall is live after it with `expires` moved by it.
#[test]
fn l0_12_a_stall_ended_by_a_leader_change_moves_every_live_lease() {
    const STALL: u64 = 30 * 60_000;
    let mut w = lease_world();
    let ids: Vec<LeaseId> = (0..3)
        .map(|i| lease_id(&w.commit(issue(claimed(RUN, Some(&run(0))), shared(&[&format!("lc/{i}/**")], None)))))
        .collect();
    let before: Vec<Timestamp> = {
        let f = w.fold();
        ids.iter().map(|id| lease::lease_row(&*f.core, *id).unwrap().lease.expires).collect()
    };
    let old = w.repo.leader();
    let now = w.now;
    let rid = w.rid();
    w.repo.on(old, now, |m, t| m.record(t, rid, REPO_FORMAT_V1, vec![RepoEvent::Settings(settings())])).unwrap();
    let stalled_at = w.now;
    w.repo.inbox.clear();
    w.now = Timestamp(w.now.0 + STALL);
    let now = w.now;
    // The calls work again: the old leader's tick records the stall at its entry and re-sends it, both followers store
    // it, and their answers are lost. Then the old leader is cut off for good.
    w.repo.on(old, now, |m, t| m.tick(t));
    assert_eq!(w.repo.members[old.0 as usize].state().stalled_since, Some(stalled_at));
    // An edge's `suspect` report reaches the follower that will win before the re-send does. It holds no entry above
    // its commit yet, so the report marks nothing (`idle-stall`): the re-send's entry carries the stall.
    let new = *SITES.iter().find(|s| **s != old).unwrap();
    w.repo.on(new, now, |m, t| m.suspect(t, graftyard_raft::Colo(1), old, m.term()));
    assert_eq!(w.repo.members[new.0 as usize].state().stalled_since, None);
    let resent: Vec<_> = std::mem::take(&mut w.repo.inbox).into_iter().filter(|e| e.from == old).collect();
    assert!(!resent.is_empty(), "the old leader re-sends its entry");
    for e in resent {
        w.repo.on(e.to, now, |m, t| m.step(t, e.from, e.msg));
    }
    w.repo.inbox.clear();
    // Once the followers' promises lapse, a `suspect` report starts a campaign on one of them, which wins.
    w.now = Timestamp(w.now.0 + graftyard_raft::ELECTION_AFTER.as_millis() as u64 + 1_000);
    let now = w.now;
    w.repo.on(new, now, |m, t| m.suspect(t, graftyard_raft::Colo(1), old, m.term()));
    w.repo.deliver(now);
    assert_eq!(w.repo.leader(), new, "a follower took over");
    let term = w.repo.members[new.0 as usize].term();
    let first = w.repo.members[new.0 as usize].log().iter().find(|e| e.term == term).cloned().unwrap();
    assert!(first.index <= w.repo.members[new.0 as usize].state().commit, "the term's first entry committed");
    let ext = first.extend.unwrap_or_else(|| panic!("the new leader's first entry carries no extend: {first:?}"));
    let by = ext.by.as_millis() as u64;
    assert!(ext.since <= stalled_at && by >= STALL, "the extension covers the stall: {ext:?}");
    w.settle();
    let o = w.commit(issue(claimed(RUN, Some(&run(0))), IssueOp::RenewLease { id: ids[0], ttl_seconds: Some(600) }));
    assert_eq!(lease_id(&o), ids[0], "{o:?}");
    let f = w.fold();
    let rows: Vec<_> = ids.iter().map(|id| lease::lease_row(&*f.core, *id)).collect();
    assert!(rows.iter().all(Option::is_some), "no lease expired by the stall");
    for (r, b) in rows[1..].iter().zip(&before[1..]) {
        assert_eq!(r.as_ref().unwrap().lease.expires, Timestamp(b.0 + by), "moved by the recorded stall");
    }
    let all = w.repo.members[w.repo.leader().0 as usize].log().iter().filter(|e| e.at > stalled_at);
    assert_eq!(all.filter(|e| e.extend.is_some()).count(), 1, "one entry carried the stall");
    assert_markers_clear(&mut w);
    eprintln!("L0-12 stall with a leader change: 3 of 3 leases live after {STALL} ms, expires moved by {by} ms");
}

// ---- L0-16 ----

/// A metadata tier that has not loaded, and counts every read.
#[derive(Debug, Clone, Default)]
struct Unloaded(Rc<Cell<u32>>);

impl Store for Unloaded {
    fn get(&self, _: &str, _: &[graftyard_fold::Val]) -> Option<graftyard_fold::Stored> {
        self.0.set(self.0.get() + 1);
        None
    }
    fn put(&mut self, _: &str, _: graftyard_fold::Key, _: graftyard_fold::Stored) {}
    fn delete(&mut self, _: &str, _: &[graftyard_fold::Val]) {}
    fn scan(&self, _: &str, _: &[graftyard_fold::Val], _: usize) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        self.0.set(self.0.get() + 1);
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

/// L0-16: pushes and lease commands decide on the leader's core tier with the metadata tier unloaded: every check
/// passes or refuses as on the full fold, with zero metadata loads.
#[test]
fn l0_16_lease_checks_read_the_core_tier_alone() {
    let mut w = lease_world();
    set_policy(&mut w, agent::LeaseEnforce::AgentsExclusive);
    create_ext(&mut w, CLAUDE, "core", Some(WRITER));
    let id = lease_id(&w.commit(issue(claimed(RUN, Some(&run(0))), exclusive(&["pkg/auth/**"], None))));
    let full = w.fold();
    let loads = Rc::new(Cell::new(0));
    let core: Box<dyn TierStore> = full.core.clone();
    let cut =
        RepoFold::with_tiers(full.repo, full.owner, Box::new(MemStore::default()), Box::new(Unloaded(loads.clone())));
    let cut = RepoFold { core, ..cut };
    let install = w.install.fresh(w.now);
    let decide = |f: &RepoFold, c: &RepoCmd| {
        let deps: Vec<_> = c.deps(f).into_iter().map(|ch| (ch, w.ident.dep(ch, &install))).collect();
        let s = graftyard_raft::Fold::scratch_at(f, w.now, graftyard_raft::TierSet(u8::MAX));
        c.decide(&s, &deps).map(|(evs, _)| evs.len())
    };
    let mut p = push(app(CLAUDE), vec![up("refs/heads/claude/c16", None, Some(oid(5)))], &["pkg/auth/x.rs"]);
    p.leases = true;
    let cmds = vec![
        ("conflicting agent push", RepoCmd::Push(p)),
        ("Shared acquire", issue(app(CLAUDE), shared(&["pkg/auth/**"], Some("core")))),
        ("conflicting Exclusive acquire", issue(app(CLAUDE), exclusive(&["pkg/auth/a/**"], Some("core")))),
        ("renew", issue(claimed(RUN, Some(&run(0))), IssueOp::RenewLease { id, ttl_seconds: None })),
        ("release", issue(claimed(RUN, Some(&run(0))), IssueOp::ReleaseLease { id })),
    ];
    for (label, c) in &cmds {
        let a = decide(&full, c);
        let b = decide(&cut, c);
        assert_eq!(a, b, "{label}: the same decision with the metadata tier unloaded");
    }
    assert_eq!(loads.get(), 0, "zero metadata loads");
    eprintln!("L0-16: {} lease-path decisions identical with the metadata tier unloaded, 0 metadata loads", cmds.len());
}

// ---- renew, release, task cancel, feed ----

#[test]
fn renew_and_release_follow_the_holder_and_admin_rules() {
    let mut w = lease_world();
    let s = run(0);
    let me = claimed(RUN, Some(&s));
    let id = lease_id(&w.commit(issue(me.clone(), shared(&["r/**"], None))));
    let renew = |ttl| IssueOp::RenewLease { id, ttl_seconds: ttl };
    assert_eq!(lease_err(&w.commit(issue(user(WRITER), renew(None)))), Some(LeaseErr::NotHolder));
    assert_eq!(lease_err(&w.commit(issue(me.clone(), renew(Some(30))))), Some(LeaseErr::Invalid("ttl_seconds")));
    assert_eq!(lease_err(&w.commit(issue(me.clone(), renew(Some(3_601))))), Some(LeaseErr::Invalid("ttl_seconds")));
    let at = w.now;
    assert_eq!(lease_id(&w.commit(issue(me.clone(), renew(Some(3_600))))), id);
    let row = lease::lease_row(&*w.fold().core, id).unwrap();
    assert!(row.lease.expires.0 >= at.0 + 3_600_000);
    assert_eq!(lease_err(&w.commit(issue(user(WRITER), IssueOp::ReleaseLease { id }))), Some(LeaseErr::NotHolder));
    assert!(w.commit(issue(user(OWNER), IssueOp::ReleaseLease { id })).is_ok(), "a repository admin releases");
    assert_eq!(lease_err(&w.commit(issue(me.clone(), renew(None)))), Some(LeaseErr::NotFound));
    assert_eq!(lease_err(&w.commit(issue(me, IssueOp::ReleaseLease { id }))), Some(LeaseErr::NotFound));
}

/// Cancelling a task releases its leases in the same command (32.14), and the feed reports each lease change from the
/// real entries: acquired, released by the cancel, and expired.
#[test]
fn a_cancel_releases_the_tasks_leases_and_the_feed_reports_each_change() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "feed", Some(WRITER));
    let s = ext(CLAUDE, "feed");
    let feed_of = |w: &mut World, c: RepoCmd| -> Vec<ActivityEvent> {
        let before = w.fold();
        // The member reads the state before an entry at the previous entry's `at`.
        let l = w.repo.leader();
        let at0 = w.repo.members[l.0 as usize].log().last().unwrap().at;
        w.commit(c).unwrap();
        let after = w.fold();
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = &e.body else { unreachable!() };
        feed::events(REPO, &w.ident.owner, (&before.core, at0), (&after.core, &after.meta, e.at), evs)
    };
    let c = issue(app(CLAUDE), new_lease(&["f/**"], LeaseMode::Shared, Some("feed"), Some(60)));
    let got = feed_of(&mut w, c);
    assert!(matches!(&got[..], [ActivityEvent::Lease { change: LeaseChange::Acquired, .. }]), "{got:?}");
    let c = issue(app(CLAUDE), shared(&["g/**"], Some("feed")));
    feed_of(&mut w, c);
    let c = issue(app(CLAUDE), shared(&["h/**"], Some("feed")));
    let h = match feed_of(&mut w, c).as_slice() {
        [ActivityEvent::Lease { lease, change: LeaseChange::Acquired }] => lease.id,
        other => panic!("{other:?}"),
    };
    let got = feed_of(&mut w, issue(app(CLAUDE), IssueOp::ReleaseLease { id: h }));
    assert!(matches!(&got[..], [ActivityEvent::Lease { change: LeaseChange::Released, .. }]), "{got:?}");
    // A cancel marked 32.14 releases both in its own command.
    let cancel = marked(&mut w, user(WRITER), IssueOp::CancelTask { id: s.clone() });
    let got = feed_of(&mut w, cancel);
    let changes: Vec<_> = got
        .iter()
        .filter_map(|e| match e {
            ActivityEvent::Lease { change, .. } => Some(*change),
            _ => None,
        })
        .collect();
    assert_eq!(changes, [LeaseChange::Released, LeaseChange::Released], "{got:?}");
    assert!(got.iter().any(|e| matches!(e, ActivityEvent::Task { state: TaskApiState::Cancelled, .. })));
    assert!(lease::session_rows(&*w.fold().core, &s).is_empty(), "the rows are gone");
    // Expiry: a 60 s lease, then any entry after it.
    create_ext(&mut w, CLAUDE, "exp", None);
    let c = issue(app(CLAUDE), new_lease(&["e/**"], LeaseMode::Shared, Some("exp"), Some(60)));
    feed_of(&mut w, c);
    w.now = Timestamp(w.now.0 + 61_000);
    let c = issue(app(CLAUDE), shared(&["z/**"], Some("exp")));
    let got = feed_of(&mut w, c);
    assert!(got.iter().any(|e| matches!(e, ActivityEvent::Lease { change: LeaseChange::Expired, .. })), "{got:?}");
    // An agent push writes `PathSet` and an `agent_push` event.
    let br = "refs/heads/claude/feed";
    let mut p = push(app(CLAUDE), vec![up(br, None, Some(oid(91)))], &["f/a.rs", "f/b.rs"]);
    p.leases = true;
    let got = feed_of(&mut w, RepoCmd::Push(p));
    assert!(matches!(&got[..], [ActivityEvent::AgentPush { paths, .. }] if paths.len() == 2), "{got:?}");
    assert!(got[0].matches(&["f/**"]) && !got[0].matches(&["docs/**"]));
}

/// The serving member's `feed::Ring` (AM1 hosted half), fed each applied entry as the site host feeds it, gives the
/// same events as `feed::events` on the same real entries, in order, and serves a poll past a cursor with `paths`.
#[test]
fn the_ring_a_serving_member_keeps_matches_the_pure_feed() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "ring", Some(WRITER));
    let mut ring = feed::Ring::default();
    let mut want: Vec<(graftyard_types::Index, ActivityEvent)> = Vec::new();
    let step = |w: &mut World, ring: &mut feed::Ring, c: RepoCmd, want: &mut Vec<_>| {
        let before = w.fold();
        let l = w.repo.leader();
        let at0 = w.repo.members[l.0 as usize].log().last().unwrap().at;
        w.commit(c).unwrap();
        let after = w.fold();
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = &e.body else { unreachable!() };
        for x in feed::events(REPO, &w.ident.owner, (&before.core, at0), (&after.core, &after.meta, e.at), evs) {
            want.push((e.index, x));
        }
        ring.feed(REPO, &w.ident.owner, &after.core, &after.meta, (e.index, e.at, evs));
    };
    let c = issue(app(CLAUDE), new_lease(&["f/**"], LeaseMode::Shared, Some("ring"), Some(60)));
    step(&mut w, &mut ring, c, &mut want);
    let start = ring.through;
    let c = issue(app(CLAUDE), shared(&["h/**"], Some("ring")));
    step(&mut w, &mut ring, c, &mut want);
    w.now = graftyard_types::Timestamp(w.now.0 + 61_000);
    let mut p = push(app(CLAUDE), vec![up("refs/heads/claude/ring", None, Some(oid(92)))], &["f/a.rs"]);
    p.leases = true;
    step(&mut w, &mut ring, RepoCmd::Push(p), &mut want);
    let s = ext(CLAUDE, "ring");
    let cancel = marked(&mut w, user(WRITER), IssueOp::CancelTask { id: s });
    step(&mut w, &mut ring, cancel, &mut want);
    let got: Vec<(graftyard_types::Index, ActivityEvent)> =
        ring.events.iter().map(|(i, _, e)| (*i, e.clone())).collect();
    assert_eq!(got, want);
    assert!(want.iter().any(|(_, e)| matches!(e, ActivityEvent::Lease { change: LeaseChange::Expired, .. })));
    // A poll past the first entry with `paths=f/**` sees the push and the f lease's expiry, not the h lease.
    let past = ring.past(start, &["f/**"]);
    assert!(past.iter().all(|(i, _, e)| *i > start && e.matches(&["f/**"])), "{past:?}");
    assert!(past.iter().any(|(_, _, e)| matches!(e, ActivityEvent::AgentPush { .. })));
    let (floor, newest) = ring.bounds();
    assert!(floor < start && newest == ring.through);
    assert_eq!(feed::learners_for_feed(&[(900, 0), (1_000, 300)]), 5);
    assert_eq!(feed::learners_for_feed(&[(0, 0)]), 0);
}

/// LF-13 hosted, gap mode (`tests/am1/results/fanout.md`, r3 gap 2: one lease event fewer on F's ring than on the
/// third voter): a follower catching up applies many entries in one input, and the host feeds the ring each of them
/// with the tiers that input left. A lease acquired and released inside that batch is gone from those tiers at its
/// acquire's entry, but its release must still reach the ring, as it does on a member that applied them one by one.
#[test]
fn a_lease_acquired_and_released_in_one_catch_up_batch_reports_both() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "batch", Some(WRITER));
    let mut entries = Vec::new();
    let last_events = |w: &mut World| {
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = e.body else { unreachable!() };
        (e.index, e.at, evs)
    };
    let id = lease_id(&w.commit(issue(app(CLAUDE), shared(&["batch/**"], Some("batch")))));
    entries.push(last_events(&mut w));
    w.commit(issue(app(CLAUDE), IssueOp::ReleaseLease { id })).unwrap();
    entries.push(last_events(&mut w));
    let after = w.fold();
    assert!(lease::lease_row(&*after.core, id).is_none(), "the batch's final tiers no longer hold the lease");
    // Both entries fed with the batch's final tiers, as a follower's catch-up input feeds them.
    let mut batch = feed::Ring::default();
    for (i, at, evs) in &entries {
        batch.feed(REPO, &w.ident.owner, &after.core, &after.meta, (*i, *at, evs));
    }
    let changes: Vec<LeaseChange> = batch
        .past(Index(0), &["batch/**"])
        .into_iter()
        .filter_map(|(_, _, e)| match e {
            ActivityEvent::Lease { lease, change } if lease.id == id => Some(change),
            _ => None,
        })
        .collect();
    assert_eq!(changes, vec![LeaseChange::Acquired, LeaseChange::Released], "the catch-up batch's ring");
}

/// LF-13 hosted, install mode (`tests/am1/results/am1-runs.md`): a follower sent `InstallSnapshot` never feeds its ring
/// the entries the snapshot covered. A cursor from before that hole must get `gone` (410 with the oldest cursor it can
/// serve), never a `hold` past it that skips the events in between.
#[test]
fn a_ring_fed_past_a_hole_refuses_cursors_from_before_it() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "hole", Some(WRITER));
    let mut ring = feed::Ring::default();
    let mut fed = Vec::new();
    for k in 0..3 {
        let c = issue(app(CLAUDE), shared(&[&format!("hole/{k}/**")], Some("hole")));
        w.commit(c).unwrap();
        let after = w.fold();
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = &e.body else { unreachable!() };
        fed.push((e.index, e.at, evs.clone(), after));
    }
    // The first entry reaches the ring; the second does not (installed); the third does.
    let (i0, at0, evs0, f0) = &fed[0];
    ring.feed(REPO, &w.ident.owner, &f0.core, &f0.meta, (*i0, *at0, evs0));
    let cursor = ring.through;
    let (i2, at2, evs2, f2) = &fed[2];
    assert!(i2.0 > cursor.0 + 1, "the third entry is past a hole");
    ring.feed(REPO, &w.ident.owner, &f2.core, &f2.meta, (*i2, *at2, evs2));
    let (oldest, newest) = ring.bounds();
    let c = feed::FeedCursor { group: REPO, index: cursor }.encode();
    assert!(
        matches!(feed::start(REPO, Some(&c), oldest, newest, newest), feed::Start::Gone { .. }),
        "a cursor from before the hole is gone, not served past it: oldest {oldest:?}, cursor {cursor:?}"
    );
    // A cursor inside the hole, just before the first entry fed after it, would skip that entry's events too.
    let inside = feed::FeedCursor { group: REPO, index: Index(i2.0 - 1) }.encode();
    assert!(matches!(feed::start(REPO, Some(&inside), oldest, newest, newest), feed::Start::Gone { .. }), "{oldest:?}");
    assert!(ring.past(Index(0), &[]).is_empty(), "no event from before the hole, or of the baseline entry, is kept");
    let c2 = feed::FeedCursor { group: REPO, index: *i2 }.encode();
    assert_eq!(feed::start(REPO, Some(&c2), oldest, newest, newest), feed::Start::After(*i2), "the new floor serves");
}

/// LF-13 on graft-m3c: the install's own input moves the member's base past the ring with no entry to feed, and the
/// member follows again at once. A cursor from before the install must get `gone` then, not a `hold` that skips
/// what the snapshot covered, even before any later entry arrives. A lease the snapshot holds and the next entry
/// releases still reports `Released` (the second hosted batch: 2 such events missing on F).
#[test]
fn a_ring_skipped_past_an_install_refuses_older_cursors_before_the_next_entry() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "skip", Some(WRITER));
    let last = |w: &mut World| {
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = e.body else { unreachable!() };
        (e.index, e.at, evs, w.fold())
    };
    let mut ring = feed::Ring::default();
    w.commit(issue(app(CLAUDE), shared(&["skip/0/**"], Some("skip")))).unwrap();
    let (i0, at0, evs0, f0) = last(&mut w);
    ring.feed(REPO, &w.ident.owner, &f0.core, &f0.meta, (i0, at0, &evs0));
    let before = feed::FeedCursor { group: REPO, index: ring.through }.encode();
    // The snapshot covers an acquire the ring never saw; the entry after it releases that lease.
    let id = lease_id(&w.commit(issue(app(CLAUDE), shared(&["skip/1/**"], Some("skip")))));
    let (through, at1, _, snap) = last(&mut w);
    ring.skip(REPO, &w.ident.owner, &snap.core, (through, at1));
    let (oldest, newest) = ring.bounds();
    assert!(
        matches!(feed::start(REPO, Some(&before), oldest, newest, newest), feed::Start::Gone { .. }),
        "a cursor from before the install is gone at once: oldest {oldest:?}, newest {newest:?}"
    );
    assert!(ring.past(Index(0), &[]).is_empty(), "no event from before the install is served");
    w.commit(issue(app(CLAUDE), IssueOp::ReleaseLease { id })).unwrap();
    let (i2, at2, evs2, f2) = last(&mut w);
    assert_eq!(i2.0, through.0 + 1, "the next entry follows the snapshot");
    ring.feed(REPO, &w.ident.owner, &f2.core, &f2.meta, (i2, at2, &evs2));
    let (oldest, newest) = ring.bounds();
    let at_snapshot = feed::FeedCursor { group: REPO, index: through }.encode();
    assert_eq!(feed::start(REPO, Some(&at_snapshot), oldest, newest, newest), feed::Start::After(through));
    let served: Vec<(Index, LeaseId, LeaseChange)> = ring
        .past(through, &[])
        .into_iter()
        .filter_map(|(i, _, e)| match e {
            ActivityEvent::Lease { lease, change } => Some((i, lease.id, change)),
            _ => None,
        })
        .collect();
    assert_eq!(served, vec![(i2, id, LeaseChange::Released)], "the snapshot's lease, released after it");
}

/// LM-1 round 7: a member keeps nothing for its ring until a poll reads the owner's `Authz`; that poll starts the
/// ring at the member's applied entry with the leases live there, so a later release still reports `Released` and a
/// cursor from before gets 410 instead of a hold that served nothing it skipped. A ring already serving is left as it
/// is: a second owner read neither moves it nor drops what it serves.
#[test]
fn a_first_poll_starts_the_ring_at_the_applied_entry_and_a_serving_ring_keeps_its_events() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "fill", Some(WRITER));
    let last = |w: &mut World| {
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = e.body else { unreachable!() };
        (e.index, e.at, evs.to_vec(), w.fold())
    };
    let mut ids = Vec::new();
    for k in 0..3 {
        ids.push(lease_id(&w.commit(issue(app(CLAUDE), shared(&[&format!("fill/{k}/**")], Some("fill"))))));
    }
    let (through, at, _, f) = last(&mut w);
    let mut ring = feed::Ring::default();
    ring.start(REPO, &w.ident.owner, &f.core, (through, at));
    assert_eq!(ring.through, through, "a new ring starts at the applied entry");
    assert!(ring.past(Index(0), &[]).is_empty(), "and serves no event from before it");
    let (oldest, newest) = ring.bounds();
    let before = feed::FeedCursor { group: REPO, index: Index(through.0 - 1) }.encode();
    assert!(matches!(feed::start(REPO, Some(&before), oldest, newest, newest), feed::Start::Gone { .. }), "{oldest:?}");
    w.commit(issue(app(CLAUDE), IssueOp::ReleaseLease { id: ids[0] })).unwrap();
    let (i, at2, evs, f2) = last(&mut w);
    ring.feed(REPO, &w.ident.owner, &f2.core, &f2.meta, (i, at2, &evs));
    let changes: Vec<(LeaseId, LeaseChange)> = ring
        .past(through, &[])
        .into_iter()
        .filter_map(|(_, _, e)| match e {
            ActivityEvent::Lease { lease, change } => Some((lease.id, change)),
            _ => None,
        })
        .collect();
    assert_eq!(changes, vec![(ids[0], LeaseChange::Released)], "the live set came from the start");

    // Serving: a later owner read starts nothing again, so the release stays served and the cursor stays good.
    let (i3, at3, _, f3) = last(&mut w);
    ring.start(REPO, &w.ident.owner, &f3.core, (Index(i3.0 + 5), at3));
    assert_eq!(ring.through, i, "a serving ring is not moved");
    let (oldest, newest) = ring.bounds();
    let at_start = feed::FeedCursor { group: REPO, index: through }.encode();
    assert_eq!(feed::start(REPO, Some(&at_start), oldest, newest, newest), feed::Start::After(through));
    assert_eq!(ring.past(through, &[]).len(), 1, "the release is still served");
}

/// L0-12 m3fr7: a poller held on a caught-up learner carries that learner's cursor to the next member it asks. A
/// learner behind that cursor must answer `lagging`, so the edge asks the next member, never 410: the cursor is not
/// older than the ring, and a 410 sends the client to reload its leases and tasks. As a 410, 6,176 of an apac
/// learner pair's 20,670 polls came back in under 20 ms (`tests/am1/results/lm1-rows-m3f.md`). It still serves a
/// cursor inside its ring and refuses one below it.
#[test]
fn a_learner_behind_the_cursor_answers_lagging_not_gone() {
    let mut w = lease_world();
    create_ext(&mut w, CLAUDE, "ahead", Some(WRITER));
    let mut entries = Vec::new();
    for k in 0..3 {
        w.commit(issue(app(CLAUDE), shared(&[&format!("ahead/{k}/**")], Some("ahead")))).unwrap();
        let after = w.fold();
        let l = w.repo.leader();
        let e = w.repo.members[l.0 as usize]
            .log()
            .iter()
            .rev()
            .find(|e| matches!(e.body, graftyard_raft::EntryBody::Events(_)))
            .unwrap()
            .clone();
        let graftyard_raft::EntryBody::Events(evs) = &e.body else { unreachable!() };
        entries.push((e.index, e.at, evs.clone(), after));
    }
    // The caught-up learner applied all three; the one behind it applied only the first.
    let (mut ahead, mut behind) = (feed::Ring::default(), feed::Ring::default());
    for (n, (i, at, evs, f)) in entries.iter().enumerate() {
        ahead.feed(REPO, &w.ident.owner, &f.core, &f.meta, (*i, *at, evs));
        if n == 0 {
            behind.feed(REPO, &w.ident.owner, &f.core, &f.meta, (*i, *at, evs));
        }
    }
    let cursor = feed::FeedCursor { group: REPO, index: ahead.through }.encode();
    let (oldest, newest) = behind.bounds();
    assert!(ahead.through > newest, "the cursor is past the behind learner's last entry");
    // The member heard from its leader that the group committed through the caught-up learner's last entry.
    let committed = ahead.through;
    let start = feed::start(REPO, Some(&cursor), oldest, newest, committed);
    assert!(!matches!(start, feed::Start::Gone { .. }), "a cursor ahead of the member is no 410: {start:?}");
    assert_eq!(start, feed::Start::Ahead(ahead.through));
    // Its own last entry is recent (lag 0), yet it lags the poll: `lagging`, and the edge routes on.
    let fresh = feed::Following { gap: false, installing: false, lag: std::time::Duration::ZERO };
    let mut s = feed::Serving::default();
    assert_eq!(s.admit(feed::FeedRole::Learner, false, fresh.behind_cursor()), feed::Admit::Lagging);
    assert_eq!(s.held, 0, "nothing held on the member behind");
    let lagged = |l: feed::Following| feed::Answer::Admit(feed::Admit::Lagging, feed::FeedRole::Learner, l.lag);
    let answers =
        [lagged(fresh.behind_cursor()), feed::Answer::Admit(feed::Admit::Hold, feed::FeedRole::Learner, fresh.lag)];
    assert_eq!(feed::route(&answers), feed::Route::Held(1), "the caught-up learner holds it");
    // A cursor inside the ring is served as before, and one below the ring's floor is still gone.
    let inside = feed::FeedCursor { group: REPO, index: newest }.encode();
    assert_eq!(feed::start(REPO, Some(&inside), oldest, newest, newest), feed::Start::After(newest));
    assert!(oldest.0 > 0, "the ring has a floor to fall below");
    let below = feed::FeedCursor { group: REPO, index: Index(oldest.0 - 1) }.encode();
    assert!(matches!(feed::start(REPO, Some(&below), oldest, newest, newest), feed::Start::Gone { .. }));
}

/// The bound on `Ahead`: a cursor past every index the member knows the group committed is gone. After a
/// whole-install restore the group keeps its `RepoId`, and its log can end below a cursor a client holds; every member
/// is then behind that cursor with no committed entry there. Held as `Ahead` (and by the edge's `lagging_ok` last
/// resort), the poll would serve only events after the cursor once the restored log grew past it, and skip every one
/// between the restore point and the cursor. It must get 410 and reload, as before a restore.
#[test]
fn a_cursor_past_the_groups_commit_index_is_gone() {
    let (oldest, newest) = (Index(3), Index(40));
    let at = |i: u64| feed::FeedCursor { group: REPO, index: Index(i) }.encode();
    let gone = feed::Start::Gone { oldest: feed::FeedCursor { group: REPO, index: oldest } };
    // Restored: the log ends at 40, every member knows commit 40, and the client's cursor is 55.
    assert_eq!(feed::start(REPO, Some(&at(55)), oldest, newest, newest), gone, "past the commit index: 410");
    assert_eq!(feed::start(REPO, Some(&at(41)), oldest, newest, newest), gone, "one past it: 410");
    // A member behind its leader, which committed through 50: up to 50 it lags, past 50 it is gone.
    assert_eq!(feed::start(REPO, Some(&at(50)), oldest, newest, Index(50)), feed::Start::Ahead(Index(50)));
    assert_eq!(feed::start(REPO, Some(&at(51)), oldest, newest, Index(50)), gone);
    assert_eq!(feed::start(REPO, Some(&at(40)), oldest, newest, Index(50)), feed::Start::After(Index(40)));
}

/// One member's 410 is not the poll's (`design/AGENT-LAYER.md`, "Activity feed", the `FeedCursor` paragraph). A poller
/// held on a caught-up learner carries a cursor to an apac learner that has applied less and has not yet heard its
/// leader commit that index, so `start` answers it `gone` there, rightly for that member. The edge used to return that
/// 410 at once, and the poller reloaded from `oldest`: L0-12 m3fr9's two apac learners answered 858 of 869 `gone`
/// while every learner was within 15 entries of the leader (`tests/am1/results/lm1-rows-m3f.md`). The edge now asks
/// the next member, which holds it; the 410 is the poll's only when every member asked answered it.
#[test]
fn a_learner_that_has_not_heard_the_cursor_committed_does_not_end_the_poll() {
    let (oldest, behind, committed_here, cursor) = (Index(3), Index(3_560), Index(3_562), Index(3_565));
    let c = feed::FeedCursor { group: REPO, index: cursor }.encode();
    // The apac learner: applied through 3,560, heard commit 3,562, so a cursor at 3,565 names no entry it knows.
    let here = feed::start(REPO, Some(&c), oldest, behind, committed_here);
    assert!(matches!(here, feed::Start::Gone { .. }), "{here:?}");
    // The next learner applied through the cursor: it holds the poll.
    let caught_up = Index(3_566);
    assert_eq!(feed::start(REPO, Some(&c), oldest, caught_up, caught_up), feed::Start::After(cursor));
    let ok = std::time::Duration::from_millis(200);
    let held = feed::Answer::Admit(feed::Admit::Hold, feed::FeedRole::Learner, ok);
    let lagging = feed::Answer::Admit(feed::Admit::Lagging, feed::FeedRole::Learner, ok);
    assert_eq!(feed::route(&[feed::Answer::Gone, held]), feed::Route::Held(1), "the next learner holds it");
    assert_eq!(feed::route(&[feed::Answer::Gone, lagging]), feed::Route::Held(1), "a lagging learner holds it last");
    // Only when every member asked answered `gone` is the 410 the poll's: a cursor older than every ring, or past every
    // member's commit index, as after a whole-install restore.
    let all = [feed::Answer::Gone, feed::Answer::Gone, feed::Answer::Gone];
    assert_eq!(feed::route(&all), feed::Route::Gone(0));
    // A full member still answers 429 at once, and `gone` beside a lagging follower is a 429, not a 410.
    let full = feed::Answer::Admit(feed::Admit::Full, feed::FeedRole::Learner, std::time::Duration::ZERO);
    let too_many = feed::Route::TooMany { retry_after: feed::FEED_BATCH_ALL };
    assert_eq!(feed::route(&[feed::Answer::Gone, full]), too_many);
    let follower = feed::Answer::Admit(feed::Admit::Lagging, feed::FeedRole::Follower, ok);
    assert_eq!(feed::route(&[feed::Answer::Gone, follower]), too_many);
}

/// write-cuts cut (2): stalls under EXTEND_MIN move no lease, so a lease its holder does not renew lapses at its
/// wall-clock `expires` however many of them came before; a stall of EXTEND_MIN or more still moves it by that stall
/// alone. On a build with no floor, three 1.5 s stalls moved it 4.5 s.
#[test]
fn repeated_stalls_under_extend_min_leave_an_unrenewed_lease_at_its_wall_clock_expires() {
    let mut w = lease_world();
    let id = lease_id(&w.commit(issue(claimed(RUN, Some(&run(0))), shared(&["floor/**"], None))));
    let expires = |w: &mut World| lease::lease_row(&*w.fold().core, id).unwrap().lease.expires;
    let granted = expires(&mut w);
    // One stall of `ms`: the leader's entry and its first AppendEntries are lost, its tick `ms` later re-sends it, and
    // the next entry is appended as the stall ends. Returns that entry's `extend`.
    let stall = |w: &mut World, ms: u64| {
        let l = w.repo.leader();
        let (now, rid) = (w.now, w.rid());
        w.repo.on(l, now, |m, t| m.record(t, rid, REPO_FORMAT_V1, vec![RepoEvent::Settings(settings())])).unwrap();
        w.repo.inbox.clear();
        w.now = Timestamp(w.now.0 + ms);
        let now = w.now;
        w.repo.on(l, now, |m, t| m.tick(t));
        assert!(w.repo.members[l.0 as usize].state().stalled_since.is_some(), "the leader marked the stall");
        w.repo.deliver(now);
        let rid = w.rid();
        w.repo.on(l, now, |m, t| m.record(t, rid, REPO_FORMAT_V1, vec![RepoEvent::Settings(settings())])).unwrap();
        w.repo.deliver(now);
        let x = w.repo.members[l.0 as usize].log().last().unwrap().extend;
        w.settle();
        x
    };
    for _ in 0..3 {
        let x = stall(&mut w, 1_500);
        assert_eq!(expires(&mut w), granted, "a sub-floor stall moved the lease");
        assert_eq!(x, None, "a 1.5 s stall stamps no extend");
    }
    let x = stall(&mut w, 3_000).expect("a 3 s stall stamps an extend");
    assert_eq!(x.by.as_millis(), 3_000, "{x:?}");
    let moved = expires(&mut w);
    assert_eq!(moved, Timestamp(granted.0 + 3_000), "moved by the 3 s stall alone, not the 4.5 s before it");
    // Unrenewed, it lapses at its wall-clock expiry plus the one stall that counted.
    w.now = Timestamp(moved.0 - 1);
    assert!(live(&mut w).iter().any(|r| r.lease.id == id), "live until its moved expiry");
    w.now = moved;
    assert!(!live(&mut w).iter().any(|r| r.lease.id == id), "lapsed at its moved expiry");
}

// ---- reads bounded by the branch, not the open pull requests ----

/// A core tier that counts the rows storage reads for each table, as the site's `TierSql` reads them: one per `get`
/// that finds a row, every row a `scan` reads up to its limit, and for `prefix` only the rows under the prefix (one
/// indexed range of the primary key). A read layer that does not pass `prefix` down to the store reads whole `scan`
/// batches here, as it did in SQL.
#[derive(Debug, Clone)]
struct Counted(MemStore, Rc<std::cell::RefCell<std::collections::BTreeMap<String, usize>>>);

impl Counted {
    fn add(&self, table: &str, n: usize) {
        *self.1.borrow_mut().entry(table.to_owned()).or_default() += n;
    }
    fn take(&self, table: &str) -> usize {
        std::mem::take(self.1.borrow_mut().entry(table.to_owned()).or_default())
    }
}

impl Store for Counted {
    fn get(&self, t: &str, k: &[graftyard_fold::Val]) -> Option<graftyard_fold::Stored> {
        let r = self.0.get(t, k);
        self.add(t, usize::from(r.is_some()));
        r
    }
    fn put(&mut self, t: &str, k: graftyard_fold::Key, r: graftyard_fold::Stored) {
        self.0.put(t, k, r)
    }
    fn delete(&mut self, t: &str, k: &[graftyard_fold::Val]) {
        self.0.delete(t, k)
    }
    fn scan(&self, t: &str, f: &[graftyard_fold::Val], n: usize) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        let r = self.0.scan(t, f, n);
        self.add(t, r.len());
        r
    }
    fn prefix(&self, t: &str, p: &[graftyard_fold::Val]) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        let r = self.0.prefix(t, p);
        self.add(t, r.len());
        r
    }
}

impl TierStore for Counted {
    fn clone_box(&self) -> Box<dyn TierStore> {
        Box::new(self.clone())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `exact-prefix`: with 1,000 open pull requests, an agent push to a branch that has none reads no other pull
/// request's `pull_by_head` row in `decide` (its `PathSet`), in `apply` (`write_ref`), or in the leader's PrSync and
/// merge-queue scans (`prsync::touched`, `queue_consumer::touched`), and a push to a pull request's head reads only
/// that pull request's row. Read in 256-row batches, each of the four read up to 256 rows that belong to other
/// branches, and the leader's CPU per push grew with the repository's open pull requests
/// (`tests/am1/results/b033-profile.md`).
#[test]
fn a_push_reads_only_its_own_branchs_pull_requests_whatever_the_open_count() {
    const OPEN: u32 = 1_000;
    let mut w = lease_world();
    // 1,000 open pull requests on agent branches `claude/a1-<i>`, as a1 opens them, 100 an entry.
    let main = w.get("refs/heads/main").unwrap();
    for chunk in 0..OPEN / 100 {
        let evs = (0..100)
            .map(|j| {
                let i = chunk * 100 + j;
                let capture = graftyard_git::issues::PrCapture {
                    head_sha: oid(20_000 + i),
                    base_sha: main,
                    state: graftyard_git::issues::PrState::Open { draft: true },
                    labels: Vec::new(),
                    issue: graftyard_git::issues::IssueCapture {
                        id: DbId((1 << 40) + i64::from(i)),
                        author: None,
                        title: "a1".into(),
                        body: "".into(),
                        labels: Default::default(),
                        assignees: Default::default(),
                    },
                    changes_from: None,
                };
                RepoEvent::PrOpened {
                    n: IssueNumber(10 + i),
                    head: HeadSpec { repo: REPO, branch: name(&format!("refs/heads/claude/a1-{i:04}")) },
                    base: name("refs/heads/main"),
                    capture,
                }
            })
            .collect();
        w.record(evs);
    }
    // A branch with no pull request that sorts among the heads (the next agent's), then the head of PR 10 + 500.
    for (branch, own) in [("refs/heads/claude/a1-0500x", 0usize), ("refs/heads/claude/a1-0500", 1)] {
        let before = w.fold();
        let rows = Rc::new(std::cell::RefCell::new(std::collections::BTreeMap::new()));
        let mut core = MemStore::default();
        let all: &dyn Store = &*before.core;
        for t in graftyard_git::tiers::CORE.tables.iter().map(|t| t.name).chain([graftyard_fold::META]) {
            for (k, v) in all.scan(t, &[], usize::MAX) {
                core.put(t, k, v);
            }
        }
        let counted = Counted(core, rows.clone());
        let fold = RepoFold { core: Box::new(counted.clone()), ..before.clone() };
        let mut p = push(app(CLAUDE), vec![up(branch, None, Some(oid(31_000 + own as u32)))], &["a1/x.rs"]);
        p.leases = true;
        let c = RepoCmd::Push(p);
        // `decide`, on the leader's scratch view.
        let install = w.install.fresh(w.now);
        let deps: Vec<_> = c.deps(&fold).into_iter().map(|ch| (ch, w.ident.dep(ch, &install))).collect();
        let s = graftyard_raft::Fold::scratch_at(&fold, w.now, graftyard_raft::TierSet(u8::MAX));
        let (evs, _) = c.decide(&s, &deps).expect("the push decides");
        drop(s);
        assert!(evs.iter().any(|e| matches!(e, RepoEvent::PathSet(_))), "a 32.14 push writes PathSet: {evs:?}");
        assert_eq!(counted.take("pull_by_head"), own, "{branch}: decide");
        // `apply`, of the entry the leader committed for it, on the fold as it stood before.
        let applied = graftyard_fold::meta(&*before.core).applied;
        assert!(w.commit(c).is_ok());
        let l = w.repo.leader();
        let log: Vec<_> = w.repo.members[l.0 as usize].log().iter().filter(|e| e.index > applied).cloned().collect();
        let e = log
            .iter()
            .find(|e| {
                matches!(&e.body, graftyard_raft::EntryBody::Events(evs)
            if evs.iter().any(|ev| matches!(ev, RepoEvent::Refs { .. })))
            })
            .expect("the push's entry");
        let mut fold = fold;
        for x in log.iter().take_while(|x| x.index <= e.index) {
            counted.take("pull_by_head");
            graftyard_raft::Fold::apply_entry(&mut fold, x);
        }
        assert_eq!(counted.take("pull_by_head"), own, "{branch}: apply");
        // The leader's consumer scans of the entry.
        let at: &dyn graftyard_fold::Read = &fold.core;
        assert_eq!(graftyard_git::prsync::touched(at, REPO, e).len(), own, "{branch}: PrSync's pull requests");
        assert_eq!(counted.take("pull_by_head"), own, "{branch}: PrSync scan");
        graftyard_git::queue_consumer::touched(at, REPO, e);
        assert_eq!(counted.take("pull_by_head"), own, "{branch}: merge-queue scan");
    }
}

/// An Exclusive acquire over `docs/**` finds every live Exclusive lease under it, however many batches of the
/// `lease_exclusive` index they span: 12 tasks each hold one under `docs/<k>/`.
#[test]
fn an_exclusive_acquire_finds_every_lease_under_its_prefix() {
    let mut w = lease_world();
    let mut held = Vec::new();
    for k in 0..12 {
        let name = format!("under{k}");
        create_ext(&mut w, CLAUDE, &name, Some(WRITER));
        let path = format!("docs/d{k:02}/**");
        held.push(lease_id(&w.commit(issue(app(CLAUDE), exclusive(&[&path], Some(&name))))));
    }
    create_ext(&mut w, CLAUDE, "over", Some(WRITER));
    match lease_err(&w.commit(issue(app(CLAUDE), exclusive(&["docs/**"], Some("over"))))) {
        Some(LeaseErr::Conflict(c)) => {
            let mut got: Vec<LeaseId> = c.iter().map(|l| l.id).collect();
            got.sort();
            held.sort();
            assert_eq!(got, held);
        }
        other => panic!("{other:?}"),
    }
}

/// `feed-ring-miss` (BF-62's fifth run, `tests/m7/results/m7-wp4-bf62.md`, F316): `before` opened a cursor at 973 on
/// site a, a follower then. Site a became the leader; sites b and c started their rings at their first poll, the one
/// that carried that cursor, so each answered `gone` with a floor of 8,836, and the edge returned 410 although site a's
/// ring still held 973. A cursor below a member's floor is a ring miss: the edge asks every member, then the leader,
/// and only a cursor below every ring, or one no member can hold (another group's, or past every commit index), is the
/// poll's 410.
#[test]
fn a_cursor_below_a_rings_floor_is_a_miss_the_leader_may_still_hold() {
    let (cursor, later_floor, newest) = (Index(973), Index(8_836), Index(8_836));
    let c = feed::FeedCursor { group: REPO, index: cursor }.encode();
    // Sites b and c: rings started at 8,836, so 973 is below the floor and `start` answers `gone`, as a miss.
    assert!(matches!(feed::start(REPO, Some(&c), later_floor, newest, newest), feed::Start::Gone { .. }));
    assert!(feed::ring_miss(REPO, Some(&c), later_floor), "below the floor: a miss");
    // Site a, the leader now: its ring's floor is 973, so it holds the cursor.
    assert_eq!(feed::start(REPO, Some(&c), cursor, newest, newest), feed::Start::After(cursor));
    let (miss, gone) = (feed::Answer::Miss, feed::Answer::Gone);
    assert!(feed::ask_leader(&[miss, miss]), "both followers missed: the leader is asked");
    // Not a miss: another group's cursor, or one past every commit index (a restore), is gone everywhere.
    let other = feed::FeedCursor { group: graftyard_types::RepoId(graftyard_types::DbId(REPO.0.0 + 1)), index: cursor };
    assert!(!feed::ring_miss(REPO, Some(&other.encode()), later_floor));
    let past = feed::FeedCursor { group: REPO, index: Index(9_000) }.encode();
    assert!(!feed::ring_miss(REPO, Some(&past), later_floor), "past the commit index is not below the floor");
    assert!(!feed::ring_miss(REPO, Some("not a cursor"), later_floor));
    assert!(!feed::ask_leader(&[miss, gone]), "a member that proved it gone ends the poll without the leader");
    assert!(!feed::ask_leader(&[]), "no answer: no leader poll");
    // A miss is not one of the three tried: four learners missed, and the fifth member holds the poll.
    let ok = std::time::Duration::from_millis(200);
    let held = feed::Answer::Admit(feed::Admit::Hold, feed::FeedRole::Follower, ok);
    assert_eq!(feed::route(&[miss, miss, miss, miss, held]), feed::Route::Held(4));
    // With no holder, a miss is the 410 it is, after the others: their `gone` comes first.
    assert_eq!(feed::route(&[miss, gone]), feed::Route::Gone(1));
    assert_eq!(feed::route(&[miss, miss]), feed::Route::Gone(0));
    // Three answers that are not misses still end the tries: a full member is a 429 even beside misses.
    let full = feed::Answer::Admit(feed::Admit::Full, feed::FeedRole::Learner, std::time::Duration::ZERO);
    assert_eq!(feed::route(&[miss, full]), feed::Route::TooMany { retry_after: feed::FEED_BATCH_ALL });
}
