//! AM1-WP3's task rules in memory, on the same real members as `agent_gates.rs` (`common`): three
//! `graftyard_raft::Member<AuthzCmd>` of the install's chain and three `Member<RepoCmd>` per repository, whose leader
//! reads the install's chain through `fresh` once per entry. LF-1 runs in `crates/api/tests/task_api.rs`, which reads
//! the tasks through the task API's renderer on the same harness.
//!
//! - External tasks: who may create, `already_exists`, `PATCH` and cancel rules, final states staying final, the open-
//!   task caps, and `TASK_IDLE`.
//! - Task-to-session linking: a token's `task` claim binds a Graftyard-run App's push to its task's prefix, a
//!   `Graftyard-Session` trailer links for the task's App only, `graftyard-workspace` writes its task's session ref, and
//!   the requester reaches `AgentMeta` and `AgentGate`.
//! - Minting: `task::token_task`'s checks on the fold a token request reads.

mod common;
use common::*;

use graftyard_git::audit::{self, AccessType, AuditActor};
use graftyard_git::repo::{AuditMark, REPO_FORMAT_AUDIT};
use graftyard_git::task::{
    self, AgentTask, NewTask, TASK_IDLE, TASKS_OPEN_PER_REPO, TASKS_OPEN_PER_REQUESTER, TaskActor, TaskApiState,
    TaskErr, TaskKind, TaskTokenError,
};
use graftyard_identity::{AuthzRead, SessionId};
use graftyard_types::Index;

/// The install's `graftyard-workspace` App.
const WS: AppId = AppId(DbId(8));
const ORIGIN: &str = "https://graftyard.example/o/r";
const RUN_TASK: u128 = 0x0193_a1b2_c3d4_8e5f_8a9b_0c1d_2e3f_4a5b;

fn uid(a: i64) -> UserId {
    UserId(AccountId(DbId(a)))
}

fn task_err(o: &RepoOutcome) -> Option<TaskErr> {
    match o {
        Err(RepoErr::Issue { err: IssueErr::Task(t), .. }) => Some(t.clone()),
        _ => None,
    }
}

fn task_out(o: &RepoOutcome) -> IssueOut {
    match o {
        Ok(RepoOut::Issue(c)) => c.out.clone(),
        other => panic!("not a task reply: {other:?}"),
    }
}

fn create(session: &str, requester: Option<i64>) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::CreateTask(NewTask {
        session: session.into(),
        requester: requester.map(uid),
        issue: None,
        summary: "".into(),
    })
}

fn patch(id: &SessionId, state: Option<TaskApiState>) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::UpdateTask { id: id.clone(), state, pr: None, summary: None }
}

fn cancel(id: &SessionId) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::CancelTask { id: id.clone() }
}

fn ext(app: AppId, name: &str) -> SessionId {
    SessionId::External { app, name: name.into() }
}

fn stored(w: &mut World, id: &SessionId) -> task::TaskCore {
    task::task_core(&*w.fold().core, id).expect("a task row")
}

fn effective(w: &mut World, id: &SessionId) -> TaskApiState {
    let t = stored(w, id);
    task::effective(&t, &w.ident.owner, w.current, w.now)
}

/// The entries' formats on the repository leader's log, with their events.
fn task_entries(w: &World) -> Vec<(Format, Vec<RepoEvent>)> {
    let l = w.repo.leader();
    w.repo.members[l.0 as usize]
        .log()
        .iter()
        .filter_map(|e| match &e.body {
            graftyard_raft::EntryBody::Events(evs) => Some((e.format, evs.clone())),
            _ => None,
        })
        .filter(|(_, evs)| evs.iter().any(|e| matches!(e, RepoEvent::TaskCreated(_) | RepoEvent::TaskUpdated { .. })))
        .collect()
}

// ---- external tasks ----

/// The API reference's rules for `kind: external`, each through `decide` on the real members.
#[test]
fn external_tasks_follow_the_reference_rules() {
    let mut w = World::new();
    w.flag(claude_row());
    let id = ext(CLAUDE, "fix-1");
    // Only an `AgentApp`'s installation token creates one, and only in its own App's namespace.
    assert_eq!(task_out(&w.commit(issue(app(CLAUDE), create("fix-1", Some(WRITER))))), IssueOut::Task(id.clone()));
    let t = stored(&mut w, &id);
    assert_eq!(
        (t.kind, t.state, t.prefix.clone(), t.requester, t.app),
        (TaskKind::External, TaskApiState::Queued, None, Some(uid(WRITER)), CLAUDE)
    );
    assert_eq!(task_err(&w.commit(issue(app(CLAUDE), create("fix-1", None)))), Some(TaskErr::SessionExists));
    assert_eq!(task_err(&w.commit(issue(app(CLAUDE), create("3.fix-1", None)))), Some(TaskErr::SessionExists));
    assert_eq!(task_err(&w.commit(issue(app(PLAIN), create("p", None)))), Some(TaskErr::NotAgentApp));
    assert_eq!(task_err(&w.commit(issue(user(WRITER), create("u", None)))), Some(TaskErr::NotAgentApp));
    assert_eq!(task_err(&w.commit(issue(app(CLAUDE), create("6.other", None)))), Some(TaskErr::BadSession));
    assert_eq!(task_err(&w.commit(issue(app(CLAUDE), create("Bad Name", None)))), Some(TaskErr::BadSession));
    // `PATCH`: the task's App only; never `cancelled` or `timed_out`; a `pr_number` must name a pull request.
    let mut summary = patch(&id, Some(TaskApiState::InProgress));
    if let IssueOp::UpdateTask { summary: s, .. } = &mut summary {
        *s = Some("working".into());
    }
    assert_eq!(task_out(&w.commit(issue(app(CLAUDE), summary))), IssueOut::Task(id.clone()));
    let f = w.fold();
    assert_eq!(task::task_meta(&*f.meta, &id).map(|m| m.summary), Some("working".into()));
    assert_eq!(task::task_core(&*f.core, &id).map(|t| t.state), Some(TaskApiState::InProgress));
    assert_eq!(task_err(&w.commit(issue(app(MCP), patch(&id, None)))), Some(TaskErr::NotYours));
    assert_eq!(task_err(&w.commit(issue(user(WRITER), patch(&id, None)))), Some(TaskErr::NotYours));
    for s in [TaskApiState::Cancelled, TaskApiState::TimedOut] {
        assert_eq!(task_err(&w.commit(issue(app(CLAUDE), patch(&id, Some(s))))), Some(TaskErr::HostState));
    }
    let bad_pr = IssueOp::UpdateTask { id: id.clone(), state: None, pr: Some(IssueNumber(99)), summary: None };
    assert_eq!(task_err(&w.commit(issue(app(CLAUDE), bad_pr))), Some(TaskErr::Invalid("pr_number")));
    // Cancel: the requester, a repository admin, or the task's App; a reader may not; a stranger finds nothing.
    assert_eq!(task_err(&w.commit(issue(user(READER), cancel(&id)))), Some(TaskErr::NotYours));
    assert_eq!(task_err(&w.commit(issue(user(WRITER2), cancel(&id)))), Some(TaskErr::NotYours));
    let o = w.commit(issue(user(SITE_ADMIN), cancel(&id)));
    assert!(matches!(o, Err(RepoErr::Issue { err: IssueErr::NotFound, .. })), "{o:?}");
    assert_eq!(task_out(&w.commit(issue(user(WRITER), cancel(&id)))), IssueOut::Task(id.clone()));
    assert_eq!(stored(&mut w, &id).state, TaskApiState::Cancelled);
    // Final stays final: `PATCH` and cancel answer 409 with the state and write nothing.
    let before = task_entries(&w).len();
    for s in [None, Some(TaskApiState::InProgress), Some(TaskApiState::Completed)] {
        assert_eq!(
            task_err(&w.commit(issue(app(CLAUDE), patch(&id, s)))),
            Some(TaskErr::Final(TaskApiState::Cancelled))
        );
    }
    assert_eq!(task_err(&w.commit(issue(user(OWNER), cancel(&id)))), Some(TaskErr::Final(TaskApiState::Cancelled)));
    assert_eq!(task_entries(&w).len(), before);
    // An admin and the App cancel too; `completed` is final as well.
    for (who, name) in [(user(OWNER), "by-admin"), (app(CLAUDE), "by-app")] {
        w.commit(issue(app(CLAUDE), create(name, None))).unwrap();
        let t = ext(CLAUDE, name);
        assert_eq!(task_out(&w.commit(issue(who, cancel(&t)))), IssueOut::Task(t.clone()));
        assert_eq!(stored(&mut w, &t).state, TaskApiState::Cancelled);
    }
    w.commit(issue(app(CLAUDE), create("done", None))).unwrap();
    let done = ext(CLAUDE, "done");
    w.commit(issue(app(CLAUDE), patch(&done, Some(TaskApiState::Completed)))).unwrap();
    assert_eq!(
        task_err(&w.commit(issue(app(CLAUDE), patch(&done, Some(TaskApiState::InProgress))))),
        Some(TaskErr::Final(TaskApiState::Completed))
    );
    assert_eq!(task_err(&w.commit(issue(user(OWNER), cancel(&done)))), Some(TaskErr::Final(TaskApiState::Completed)));
    // Every task entry is 32.12; no other entry carries a task event.
    let entries = task_entries(&w);
    assert!(entries.iter().all(|(f, _)| *f == graftyard_git::repo::REPO_FORMAT_TASKS), "{entries:?}");
    eprintln!("external tasks: {} task entries, all 32.12", entries.len());
}

/// `TASKS_OPEN_PER_REQUESTER` per requester (or per App without one), `TASKS_OPEN_PER_REPO` per repository; a final
/// task frees its place.
#[test]
fn open_task_caps() {
    let mut w = World::new();
    w.flag(claude_row());
    let per = usize::from(TASKS_OPEN_PER_REQUESTER);
    let cmds = (0..per).map(|i| issue(app(CLAUDE), create(&format!("w-{i}"), Some(WRITER)))).collect();
    assert!(w.commit_all(cmds).iter().all(|o| o.is_ok()));
    let over = w.commit(issue(app(CLAUDE), create("w-over", Some(WRITER))));
    assert_eq!(task_err(&over), Some(TaskErr::Cap { repo: false }));
    // Another requester, and the App's own (no requester), still have room.
    w.commit(issue(app(CLAUDE), create("w2-0", Some(WRITER2)))).unwrap();
    w.commit(issue(app(CLAUDE), create("none-0", None))).unwrap();
    // A cancel frees one place; a completed task does too.
    w.commit(issue(user(WRITER), cancel(&ext(CLAUDE, "w-0")))).unwrap();
    w.commit(issue(app(CLAUDE), create("w-over", Some(WRITER)))).unwrap();
    assert_eq!(
        task_err(&w.commit(issue(app(CLAUDE), create("w-x", Some(WRITER))))),
        Some(TaskErr::Cap { repo: false })
    );
    w.commit(issue(app(CLAUDE), patch(&ext(CLAUDE, "w-1"), Some(TaskApiState::Completed)))).unwrap();
    w.commit(issue(app(CLAUDE), create("w-x", Some(WRITER)))).unwrap();
    // The caps scan only the open index: a task stored final, by cancel or by its App, leaves it.
    let open = |w: &mut World| graftyard_fold::Read::prefix(&*w.fold().core, "agent_task_open", &[]).len();
    assert_eq!(open(&mut w), per + 2, "w-0 and w-1 left the index; w-over, w-x, w2-0, and none-0 joined");
    // The repository's cap: fill it with requesters of 100 each.
    let have = 102;
    let mut k = 0;
    let mut made = have;
    while made < usize::from(TASKS_OPEN_PER_REPO) {
        let n = (usize::from(TASKS_OPEN_PER_REPO) - made).min(per);
        let cmds = (0..n).map(|i| issue(app(CLAUDE), create(&format!("r{k}-{i}"), Some(1_000 + k)))).collect();
        assert!(w.commit_all(cmds).iter().all(|o| o.is_ok()));
        made += n;
        k += 1;
    }
    assert_eq!(task_err(&w.commit(issue(app(CLAUDE), create("full", Some(9_999))))), Some(TaskErr::Cap { repo: true }));
    eprintln!("caps: {per} open per requester, then 422; {} open per repository, then 422", TASKS_OPEN_PER_REPO);
}

/// A task with no update for `TASK_IDLE` reads `timed_out`, with no sweep; any update before then keeps it; its next
/// command records the state and answers it.
#[test]
fn an_idle_task_times_out_and_its_next_command_records_it() {
    let mut w = World::new();
    w.flag(claude_row());
    for n in ["idle", "kept"] {
        w.commit(issue(app(CLAUDE), create(n, Some(WRITER)))).unwrap();
    }
    let (idle, kept) = (ext(CLAUDE, "idle"), ext(CLAUDE, "kept"));
    let start = w.now;
    let day = TASK_IDLE.as_millis() as u64;
    w.now = Timestamp(start.0 + day - 60_000);
    w.commit(issue(app(CLAUDE), patch(&kept, None))).expect("an empty PATCH is an update");
    w.now = Timestamp(start.0 + day + 1);
    let entries = task_entries(&w).len();
    assert_eq!(effective(&mut w, &idle), TaskApiState::TimedOut);
    assert_eq!(effective(&mut w, &kept), TaskApiState::Queued);
    assert_eq!(stored(&mut w, &idle).state, TaskApiState::Queued, "no sweep wrote it");
    assert_eq!(task_entries(&w).len(), entries);
    let o = w.commit(issue(app(CLAUDE), patch(&idle, Some(TaskApiState::InProgress))));
    assert_eq!(task_out(&o), IssueOut::TaskFinal(idle.clone(), TaskApiState::TimedOut));
    assert_eq!(stored(&mut w, &idle).state, TaskApiState::TimedOut);
    assert_eq!(task_err(&w.commit(issue(user(WRITER), cancel(&idle)))), Some(TaskErr::Final(TaskApiState::TimedOut)));
}

// ---- task-to-session linking ----

fn run_task() -> SessionId {
    SessionId::Run(RUN_TASK)
}

fn seed_run_task(w: &mut World, s: &SessionId, app: AppId, requester: i64) {
    let t = AgentTask {
        session: s.clone(),
        kind: TaskKind::GraftyardRun,
        state: TaskApiState::InProgress,
        prefix: task::run_prefix(s),
        requester: Some(uid(requester)),
        app,
        installation: claims(app).installation,
        creator: TaskActor::User(uid(requester)),
        issue: None,
        snapshot: Index(1),
        prompt: Some("fix the flaky test".into()),
        pr: None,
        summary: "".into(),
    };
    // Graftyard-run creation is AM3-WP3's (the controller and `agents_enabled`): the host records the row here.
    w.record_in(graftyard_git::repo::REPO_FORMAT_TASKS, vec![RepoEvent::TaskCreated(t)]);
}

fn claimed(a: AppId, s: Option<&SessionId>) -> Principal {
    let mut c = claims(a);
    c.task = s.cloned();
    Principal::installation(&c)
}

/// The Graftyard-run App, the install's `graftyard-workspace`, both installed on the repository.
fn run_world() -> World {
    let mut w = World::new();
    register_own(&mut w, RUN, "graftyard-agent");
    w.flag(AgentApp { app: RUN, kind: AgentKind::GraftyardRun, confine: None });
    register_own(&mut w, WS, "graftyard-workspace");
    w.flag(AgentApp { app: WS, kind: AgentKind::GraftyardRun, confine: None });
    let c = claims(WS);
    let row = InstallationRow { app: WS, repos: c.repos.clone(), permissions: everything() };
    w.ident.owner.apply(&AuthzEvent::Installation { id: c.installation, row: Some(row), not_before: Timestamp(0) });
    w.flag(claude_row());
    register_own(&mut w, MCP, "graftyard-mcp");
    w.flag(AgentApp { app: MCP, kind: AgentKind::Mcp, confine: None });
    seed_run_task(&mut w, &run_task(), RUN, WRITER);
    w
}

fn trailer_commit(session: &SessionId) -> Vec<u8> {
    let mut b = b"tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor A <a@x> 1 +0000\ncommitter A <a@x> 1 +0000\n\n"
        .to_vec();
    b.extend_from_slice(
        format!("Fix\n\nGraftyard-Session: {ORIGIN}/_graftyard/sessions/{}\n", session.text()).as_bytes(),
    );
    b
}

/// A push of one new commit carrying `session`'s trailer to `branch`, linked as the edge links it for `who`, through
/// the member wire.
fn traced_push(w: &mut World, who: Principal, branch: &str, n: u32, session: &SessionId) -> RepoOutcome {
    let r = name(branch);
    let raw = trailer_commit(session);
    let commit = oid(n);
    let prov = agent::provenance_of(&r, &[(commit, raw.as_slice())], &[]);
    let pusher = match who.actor {
        Actor::App { app, .. } => Some(app),
        _ => None,
    };
    let f = w.fold();
    let mut own = pusher.map(|a| task::app_sessions(&*f.core, a)).unwrap_or_default();
    own.extend(task::claim(&who).cloned());
    let linked = agent::link(&prov, pusher, &own, Some(ORIGIN));
    let mut p = push(who, vec![up(branch, w.get(branch), Some(commit))], &["src/lib.rs"]);
    p.provenance = linked;
    let p = graftyard_git::repo::Push::from_wire(&p.to_wire()).expect("the push crosses the member wire");
    w.commit(RepoCmd::Push(p))
}

fn stored_sources(w: &mut World, commit: ObjectId) -> Vec<agent::Source> {
    let f = w.fold();
    graftyard_fold::Read::prefix(&*f.meta, "provenance", &[])
        .into_iter()
        .filter(|(k, _)| k[0] == tiers::sha_key(&commit))
        .flat_map(|(_, cols)| {
            let graftyard_fold::Val::Blob(b) = &cols[0] else { panic!("a record") };
            postcard::from_bytes::<SmallVec<[agent::Source; 2]>>(b).unwrap().into_vec()
        })
        .collect()
}

/// A push from a live task's session: accepted inside the task's prefix (where AM1-WP2 refused every Graftyard-run
/// push `NoLiveTask`), refused outside it or without the claim, and its `Graftyard-Session` trailer links.
#[test]
fn a_live_tasks_push_is_accepted_and_its_trailer_links() {
    const N: u32 = 100;
    let mut w = run_world();
    let s = run_task();
    let base = format!("refs/heads/graftyard/{}", s.text());
    let mut counts = [0u32; 6];
    for i in 0..N {
        let inside = format!("{base}/w{i}");
        let o = traced_push(&mut w, claimed(RUN, Some(&s)), &inside, 10_000 + i, &s);
        counts[0] += u32::from(refs(&o) == [RefOutcome::Ok]);
        counts[1] += u32::from(stored_sources(&mut w, oid(10_000 + i)) == [agent::Source::Session(s.clone())]);
        let o = w.commit(RepoCmd::Push(push(
            claimed(RUN, None),
            vec![up(&format!("{base}/n{i}"), None, Some(oid(7)))],
            &["a"],
        )));
        counts[2] += u32::from(agent_rule(&o) == Some(AgentRule::NoLiveTask));
        let o = w.commit(RepoCmd::Push(push(
            claimed(RUN, Some(&s)),
            vec![up(&format!("refs/heads/run/x{i}"), None, Some(oid(7)))],
            &["a"],
        )));
        counts[3] += u32::from(agent_rule(&o) == Some(AgentRule::OutsidePrefix));
        // Another task's prefix, and the bare `refs/heads/graftyard/<uuid>` with no segment after the id.
        let other = format!("refs/heads/graftyard/{}/x{i}", SessionId::Run(RUN_TASK + 1).text());
        for r in [other, base.clone()] {
            let o = w.commit(RepoCmd::Push(push(claimed(RUN, Some(&s)), vec![up(&r, None, Some(oid(7)))], &["a"])));
            counts[4] += u32::from(agent_rule(&o) == Some(AgentRule::OutsidePrefix));
        }
        // A claim naming a task that does not exist binds nothing.
        let ghost = SessionId::Run(RUN_TASK + 2);
        let o = w.commit(RepoCmd::Push(push(
            claimed(RUN, Some(&ghost)),
            vec![up(&format!("refs/heads/graftyard/{}/g{i}", ghost.text()), None, Some(oid(7)))],
            &["a"],
        )));
        counts[5] += u32::from(agent_rule(&o) == Some(AgentRule::NoLiveTask));
    }
    eprintln!(
        "linking: {}/{N} claimed pushes inside the prefix accepted, {}/{N} trailers linked Session; refused: {}/{N} \
         without the claim (NoLiveTask), {}/{N} outside the prefix, {}/{} on another prefix or the bare id, {}/{N} \
         with a claim on no task",
        counts[0],
        counts[1],
        counts[2],
        counts[3],
        counts[4],
        2 * N,
        counts[5]
    );
    assert_eq!(counts, [N, N, N, N, 2 * N, N]);
    // The same trailer pushed by another App stays `Claimed`, and a `Session` it forges on the wire is dropped.
    let o = traced_push(&mut w, app(CLAUDE), "refs/heads/claude/t", 20_000, &s);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let src = stored_sources(&mut w, oid(20_000));
    assert!(matches!(&src[..], [agent::Source::Claimed { key: agent::TrailerKey::GraftyardSession, .. }]), "{src:?}");
    let r = name("refs/heads/claude/u");
    let mut p = push(app(CLAUDE), vec![up("refs/heads/claude/u", None, Some(oid(20_001)))], &["a"]);
    p.provenance = vec![agent::Provenance {
        commit: oid(20_001),
        refname: r,
        sources: smallvec![agent::Source::Session(s.clone())],
    }];
    assert_eq!(refs(&w.commit(RepoCmd::Push(p))), [RefOutcome::Ok]);
    assert!(stored_sources(&mut w, oid(20_001)).is_empty(), "a forged Session is dropped");
    // Another Graftyard-run App holding a token whose claim names RUN's task binds nothing.
    register_own(&mut w, MCP, "other-run");
    w.flag(AgentApp { app: MCP, kind: AgentKind::GraftyardRun, confine: None });
    let o = w.commit(RepoCmd::Push(push(
        claimed(MCP, Some(&s)),
        vec![up(&format!("{base}/m"), None, Some(oid(7)))],
        &["a"],
    )));
    assert_eq!(agent_rule(&o), Some(AgentRule::NoLiveTask), "a claim on another App's task");
    // A paused task, then a cancelled one, binds nothing: the next push is `NoLiveTask`.
    let pause = RepoEvent::TaskUpdated {
        session: s.clone(),
        state: Some(TaskApiState::WaitingForUser),
        pr: None,
        summary: None,
        actor: TaskActor::User(uid(WRITER)),
    };
    w.record_in(graftyard_git::repo::REPO_FORMAT_TASKS, vec![pause]);
    let o = w.commit(RepoCmd::Push(push(
        claimed(RUN, Some(&s)),
        vec![up(&format!("{base}/p"), None, Some(oid(7)))],
        &["a"],
    )));
    assert_eq!(agent_rule(&o), Some(AgentRule::NoLiveTask), "paused");
    assert_eq!(task_out(&w.commit(issue(user(WRITER), cancel(&s)))), IssueOut::Task(s.clone()));
    let o = w.commit(RepoCmd::Push(push(
        claimed(RUN, Some(&s)),
        vec![up(&format!("{base}/c"), None, Some(oid(7)))],
        &["a"],
    )));
    assert_eq!(agent_rule(&o), Some(AgentRule::NoLiveTask), "cancelled");
    // A claimed push's entry is 32.12; an unclaimed App push's stays 32.8.
    let l = w.repo.leader();
    let formats: std::collections::BTreeSet<_> =
        w.repo.members[l.0 as usize].log().iter().map(|e| (e.format.family, e.format.version)).collect();
    assert!(formats.contains(&(0x20, 12)) && formats.contains(&(0x20, 8)), "{formats:?}");
}

/// `graftyard-workspace` may create and move its live task's `refs/graftyard/sessions/<id>` and nothing else there;
/// it never deletes it, and no other App writes it.
#[test]
fn the_workspace_writes_only_its_tasks_session_ref() {
    let mut w = run_world();
    let s = run_task();
    let own = format!("refs/graftyard/sessions/{}", s.text());
    let o = w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&own, None, Some(oid(30)))], &["log.json"])));
    assert_eq!(refs(&o), [RefOutcome::Ok], "create");
    let o = w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&own, Some(oid(30)), Some(oid(31)))], &["l"])));
    assert_eq!(refs(&o), [RefOutcome::Ok], "move from the tip it names");
    let o = w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&own, Some(oid(30)), Some(oid(32)))], &["l"])));
    assert_ne!(refs(&o), [RefOutcome::Ok], "a stale tip");
    let o = w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&own, Some(oid(31)), None)], &[])));
    assert_eq!(refs(&o), [RefOutcome::Rejected(RejectReason::Hidden)], "delete");
    let other = format!("refs/graftyard/sessions/{}", SessionId::Run(RUN_TASK + 1).text());
    let o = w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&other, None, Some(oid(33)))], &["l"])));
    assert_eq!(refs(&o), [RefOutcome::Rejected(RejectReason::Hidden)], "another session");
    for who in [claimed(RUN, Some(&s)), app(CLAUDE), user(OWNER), claimed(WS, None)] {
        let o = w.commit(RepoCmd::Push(push(who, vec![up(&own, Some(oid(31)), Some(oid(34)))], &["l"])));
        assert_eq!(refs(&o), [RefOutcome::Rejected(RejectReason::Hidden)]);
    }
    // The workspace pushes the task's branches too, inside its prefix.
    let br = format!("refs/heads/graftyard/{}/ws", s.text());
    assert_eq!(
        refs(&w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&br, None, Some(oid(35)))], &["a"])))),
        [RefOutcome::Ok]
    );
    assert_eq!(w.get(&own), Some(oid(31)));
}

/// A PR the task's App opens records the task's session and requester in `AgentMeta`, so the requester's approval
/// writes no gate and one other writer's does; a session the client names counts only for its own App's task.
#[test]
fn agent_meta_takes_the_session_and_requester_from_the_task() {
    let mut w = run_world();
    let s = run_task();
    let br = format!("refs/heads/graftyard/{}/pr", s.text());
    assert_eq!(
        refs(&w.commit(RepoCmd::Push(push(claimed(RUN, Some(&s)), vec![up(&br, None, Some(oid(40)))], &["a"])))),
        [RefOutcome::Ok]
    );
    let n = number(&open_pr(&mut w, claimed(RUN, Some(&s)), &br, true));
    let meta = tiers::agent_meta(&*w.fold().core, IssueNumber(n)).expect("AgentMeta");
    assert_eq!((meta.app, meta.session.clone(), meta.requester), (RUN, Some(s.clone()), Some(uid(WRITER))));
    let gates = |w: &mut World| tiers::agent_gates(&*w.fold().core, IssueNumber(n), &oid(40)).len();
    approve(&mut w, user(WRITER), n).unwrap();
    assert_eq!(gates(&mut w), 0, "the requester's approval is not a gate");
    approve(&mut w, user(WRITER2), n).unwrap();
    assert_eq!(gates(&mut w), 1);
    // An external task's session in `X-Graftyard-Agent-Session`.
    w.commit(issue(app(CLAUDE), create("ext", Some(WRITER2)))).unwrap();
    for (session, want) in [(ext(CLAUDE, "ext"), Some(uid(WRITER2))), (s.clone(), None)] {
        let br = format!("refs/heads/claude/h{}", want.is_some());
        w.set(&br, oid(41 + u32::from(want.is_some())));
        let head = w.get(&br).unwrap();
        let op = IssueOp::OpenPr {
            head: HeadSpec { repo: REPO, branch: name(&br) },
            base: name("refs/heads/main"),
            title: "t".into(),
            body: "b".into(),
            draft: false,
            head_sha: head,
            base_sha: w.get("refs/heads/main").unwrap(),
        };
        let mut c = IssueCall::new(op, app(CLAUDE), RequestId(Ulid(0)), serde_json::Value::Null);
        c.agent = true;
        c.session = Some(session.clone());
        let c = serde_json::from_value::<RepoCmd>(serde_json::to_value(RepoCmd::Issue(Box::new(c))).unwrap()).unwrap();
        let n = number(&w.commit(c));
        let meta = tiers::agent_meta(&*w.fold().core, IssueNumber(n)).expect("AgentMeta");
        assert_eq!(meta.requester, want);
        assert_eq!(meta.session.is_some(), want.is_some(), "another App's session is not recorded");
    }
}

// ---- minting ----

/// `graftyard_task` on a token request, checked on the repository's fold and the owner's `Authz`.
#[test]
fn a_task_token_needs_a_live_run_task_of_the_app_on_its_repository() {
    let mut w = run_world();
    let s = run_task();
    w.commit(issue(app(CLAUDE), create("ext", None))).unwrap();
    let one = RepoScope::Selected(smallvec![REPO]);
    let check = |w: &mut World, app: AppId, repos: &RepoScope, s: &SessionId| {
        let f = w.fold();
        let install = w.install.fresh(w.now);
        task::token_task(&*f.core, &w.ident.owner, Some(&install as &dyn AuthzRead), w.now, app, REPO, None, repos, s)
    };
    assert_eq!(check(&mut w, RUN, &one, &s), Ok(s.clone()));
    assert_eq!(check(&mut w, WS, &one, &s), Ok(s.clone()), "the install's graftyard-workspace");
    assert_eq!(check(&mut w, CLAUDE, &one, &s), Err(TaskTokenError::OtherApp));
    assert_eq!(check(&mut w, RUN, &RepoScope::All, &s), Err(TaskTokenError::NeedsRepositories));
    assert_eq!(check(&mut w, RUN, &RepoScope::Selected(smallvec![]), &s), Err(TaskTokenError::NeedsRepositories));
    let two = RepoScope::Selected(smallvec![REPO, RepoId(DbId(8))]);
    assert_eq!(check(&mut w, RUN, &two, &s), Err(TaskTokenError::OtherRepository));
    assert_eq!(check(&mut w, RUN, &one, &SessionId::Run(1)), Err(TaskTokenError::NoTask));
    assert_eq!(check(&mut w, CLAUDE, &one, &ext(CLAUDE, "ext")), Err(TaskTokenError::NotLive), "external");
    // Uninstalled, then cancelled.
    let id = claims(RUN).installation;
    let row = w.ident.owner.installation(id).cloned().unwrap();
    w.ident.owner.apply(&AuthzEvent::Installation { id, row: None, not_before: w.now });
    assert_eq!(check(&mut w, RUN, &one, &s), Err(TaskTokenError::NotLive), "uninstalled");
    w.ident.owner.apply(&AuthzEvent::Installation { id, row: row.row, not_before: w.now });
    assert_eq!(check(&mut w, RUN, &one, &s), Err(TaskTokenError::NotLive), "a reinstall does not revive it");
}

/// The edge's hosted path (AM1 hosted half): the git cache's detail for a push (`RefDetail`, as
/// `containers/git/server` answers it) through `validated_of` and `link` becomes a push whose `Graftyard-Session`
/// trailer links on the leader, with `changed` and `protected` from the detail's paths; `detail_lines` asks only for an
/// agentish push and only for updates with a new tip.
#[test]
fn the_git_cache_s_detail_links_through_the_edge_s_path() {
    let mut w = run_world();
    let session = run_task();
    let app = claimed(RUN, Some(&session));
    let branch = format!("refs/heads/graftyard/{}/w/x", session.text());
    let commit = oid(77);
    let raw = trailer_commit(&session);
    let detail = [agent::RefDetail {
        refname: branch.clone(),
        commits: vec![agent::RawCommit { oid: commit.hex(), raw: raw.clone() }],
        paths: vec!["src/lib.rs".into(), ".github/workflows/ci.yml".into()],
        ..Default::default()
    }];
    let v = agent::validated_of(&detail, &[]);
    assert_eq!(v.changed[0].paths.len(), 2);
    assert_eq!(v.protected[0].paths.as_slice(), [Box::from(".github/workflows/ci.yml")]);
    let pusher = match app.actor {
        Actor::App { app, .. } => Some(app),
        _ => None,
    };
    let f = w.fold();
    let mut own = pusher.map(|a| task::app_sessions(&*f.core, a)).unwrap_or_default();
    own.extend(task::claim(&app).cloned());
    let linked = agent::link(&v.provenance, pusher, &own, Some(ORIGIN));
    assert!(linked[0].sources.iter().any(|s| matches!(s, agent::Source::Session(x) if *x == session)));
    let u = graftyard_git::refs::RefUpdate { name: name(&branch), expect: None, new: Some(commit) };
    let lines = agent::detail_lines(std::slice::from_ref(&u), true);
    assert_eq!(lines, format!("{} {} {branch}\n", commit.hex(), "0".repeat(40)));
    assert_eq!(agent::detail_lines(std::slice::from_ref(&u), false), "");
    let del = graftyard_git::refs::RefUpdate { name: name(&branch), expect: Some(commit), new: None };
    assert_eq!(agent::detail_lines(&[del], true), "");
}

// ---- Graftyard-run create (AM3-WP3's minimum, LM-3's kill row) ----

/// A create under its own request id, as the edge sends each `POST`: the session is minted from it.
fn run_create(w: &mut World, who: Principal, issue_n: Option<u32>, prompt: Option<&str>) -> RepoOutcome {
    let rid = w.rid();
    let op = IssueOp::CreateRun(task::NewRun {
        issue: issue_n.map(IssueNumber),
        prompt: prompt.map(Into::into),
        summary: "".into(),
    });
    let c = IssueCall::new(op, who, rid, serde_json::Value::Null);
    // Across the member wire, as the edge sends it.
    let c = serde_json::from_value::<RepoCmd>(serde_json::to_value(RepoCmd::Issue(Box::new(c))).unwrap()).unwrap();
    w.commit(c)
}

fn agents(w: &mut World, enabled: bool, workspace: graftyard_identity::WorkspaceMode) {
    w.ident.owner.apply(&AuthzEvent::OrgAgents { enabled, workspace });
}

/// `POST .../tasks` without `kind` creates a Graftyard-run task only for a human writer, only with `agents_enabled`,
/// and only in-repo; the host mints its session and derives its prefix, and its App is `graftyard-agent`'s, installed
/// on the repository. Every refusal writes nothing.
#[test]
fn a_human_writer_creates_a_run_task_only_with_agents_enabled_in_repo() {
    use graftyard_identity::WorkspaceMode::{Fork, InRepo};
    let mut w = run_world();
    let before = task_entries(&w).len();
    // Off by default: 422 for every create, whoever sends it, before the creator rule (F147, L0-14: "422 for every
    // create while off").
    for who in [
        user(WRITER),
        app(RUN),
        app(CLAUDE),
        claimed(WS, Some(&run_task())),
        user(VIA_APP),
        user(VIA_MCP),
        user(READER),
    ] {
        assert_eq!(
            task_err(&run_create(&mut w, who.clone(), None, Some("fix it"))),
            Some(TaskErr::AgentsOff),
            "{who:?}"
        );
    }
    agents(&mut w, true, Fork);
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), None, Some("fix it"))), Some(TaskErr::ForkMode));
    agents(&mut w, true, InRepo);
    // Never an App's installation token (the controller's own included), an `AgentApp`'s user-to-server token (an
    // MCP token, `Graftyard MCP`'s, included), a task-claimed token, or a reader (L0-14).
    for who in [app(RUN), app(CLAUDE), claimed(WS, Some(&run_task())), user(VIA_APP), user(VIA_MCP), user(READER)] {
        assert_eq!(task_err(&run_create(&mut w, who.clone(), None, Some("x"))), Some(TaskErr::NotWriter), "{who:?}");
    }
    // Neither an issue nor a prompt, or an issue that does not exist.
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), None, None)), Some(TaskErr::Invalid("prompt")));
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), Some(9), None)), Some(TaskErr::Invalid("issue_number")));
    assert_eq!(task_entries(&w).len(), before, "no refusal wrote a task");
    // The writer's create.
    let o = run_create(&mut w, user(WRITER), None, Some("fix the flaky test"));
    let IssueOut::Task(s) = task_out(&o) else { panic!("{o:?}") };
    assert!(matches!(s, SessionId::Run(_)), "{s:?}");
    let t = stored(&mut w, &s);
    assert_eq!(
        (t.kind, t.state, t.requester, t.app, t.installation),
        (TaskKind::GraftyardRun, TaskApiState::Queued, Some(uid(WRITER)), RUN, claims(RUN).installation)
    );
    assert_eq!(t.prefix, task::run_prefix(&s));
    let m = task::task_meta(&*w.fold().meta, &s).unwrap();
    assert_eq!((m.prompt.as_deref(), m.creator), (Some("fix the flaky test"), TaskActor::User(uid(WRITER))));
    // Its entry is 32.28, and a second create mints another session.
    assert_eq!(task_entries(&w).last().unwrap().0, graftyard_git::repo::REPO_FORMAT_RUNS);
    let IssueOut::Task(s2) = task_out(&run_create(&mut w, user(WRITER2), None, Some("again"))) else { panic!() };
    assert_ne!(s, s2);
    // The live task binds `graftyard-workspace`'s pushes to its prefix, which is what LM-3's kill row pushes under.
    let br = format!("refs/heads/graftyard/{}/w1", s.text());
    let o = w.commit(RepoCmd::Push(push(claimed(WS, Some(&s)), vec![up(&br, None, Some(oid(60)))], &["a"])));
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    // Without the workspace App installed on the repository, nothing is created.
    let id = claims(WS).installation;
    w.ident.owner.apply(&AuthzEvent::Installation { id, row: None, not_before: w.now });
    assert_eq!(task_err(&run_create(&mut w, user(WRITER), None, Some("x"))), Some(TaskErr::NoRunApps));
}

/// L0-14's demoted user: a writer past DEMOTE_PER_MIN committed writes in the last minute, at the create's own entry,
/// is refused as a non-human, and one write fewer is not. The count is the group's replicated window, so a member that
/// becomes leader after the writes refuses the same create; task commands themselves are not counted.
#[test]
fn a_writer_past_demote_per_min_at_the_creates_entry_cannot_create_a_run_task() {
    use graftyard_identity::WorkspaceMode::InRepo;
    use graftyard_raft::admit::DEMOTE_PER_MIN;
    let open = |who: i64, i: u32| {
        let op = IssueOp::OpenIssue {
            title: format!("d{i}").into(),
            body: "".into(),
            labels: Default::default(),
            assignees: Default::default(),
        };
        issue(user(who), op)
    };
    let mut w = run_world();
    agents(&mut w, true, InRepo);
    // 59 writes in one entry's minute: still human, and its own creates do not count toward the 60th.
    let o = w.commit_all((0..DEMOTE_PER_MIN - 1).map(|i| open(WRITER2, i)).collect());
    assert!(o.iter().all(Result::is_ok), "{o:?}");
    for _ in 0..3 {
        assert!(run_create(&mut w, user(WRITER2), None, Some("x")).is_ok(), "59 writes and some creates are human");
    }
    // The 60th write, in the create's own entry ahead of it, demotes it there.
    let rid = w.rid();
    let c = IssueCall::new(
        IssueOp::CreateRun(task::NewRun { issue: None, prompt: Some("x".into()), summary: "".into() }),
        user(WRITER2),
        rid,
        serde_json::Value::Null,
    );
    // The first command admitted decides alone, so another writer's open goes first.
    let all = w.commit_all_acked(vec![open(WRITER, 98), open(WRITER2, 99), RepoCmd::Issue(Box::new(c))]);
    let opened = all[1].as_ref().map(|a| a.index).expect("the 60th write commits");
    let refused_at = w.repo.resolutions.iter().rev().find_map(|r| match r {
        Resolution::Ticket { result: Err(CommitError::Refused { index, err: RepoErr::Issue { .. } }), .. } => {
            Some(*index)
        }
        _ => None,
    });
    assert_eq!(refused_at, Some(opened), "the create is decided in the 60th write's entry");
    let o: Vec<RepoOutcome> = all.into_iter().map(|r| r.map(|a| a.out)).collect();
    assert_eq!(task_err(&o[2]), Some(TaskErr::Demoted), "the same entry's 60th write counts");
    assert_eq!(task_err(&run_create(&mut w, user(WRITER2), None, Some("x"))), Some(TaskErr::Demoted));
    // Another writer is not counted with it.
    assert!(run_create(&mut w, user(WRITER), None, Some("x")).is_ok());
    // A new leader reads the same window from the log it applied.
    let old = w.repo.leader();
    let next = SITES.into_iter().find(|s| *s != old).unwrap();
    let now = w.now;
    // `Group::on` takes any alarm as a defect, so the transfer's own `TransferStarted` alarm is read here.
    let i = old.0 as usize;
    let (r, out) = w.repo.members[i].transfer(now, next).persist(&mut w.repo.disks[i]);
    r.expect("the transfer starts");
    assert!(out.alarms.iter().all(|a| matches!(a, graftyard_raft::Alarm::TransferStarted { .. })), "{:?}", out.alarms);
    w.repo.inbox.extend(out.early.into_iter().chain(out.messages));
    w.settle();
    assert_eq!(w.repo.leader(), next, "the follower leads");
    assert_eq!(task_err(&run_create(&mut w, user(WRITER2), None, Some("x"))), Some(TaskErr::Demoted));
}

/// The session is the request id's bits as a version-8 UUID: the same request mints the same id, two requests two.
#[test]
fn a_run_session_is_minted_from_the_request() {
    let a = task::run_session(RequestId(Ulid(0x0193_a1b2_c3d4_ffff_ffff_0c1d_2e3f_4a5b)));
    assert_eq!(a, task::run_session(RequestId(Ulid(0x0193_a1b2_c3d4_ffff_ffff_0c1d_2e3f_4a5b))));
    assert_ne!(a, task::run_session(RequestId(Ulid(0x0193_a1b2_c3d4_ffff_ffff_0c1d_2e3f_4a5c))));
    let t = a.text();
    assert_eq!((&t[14..15], &t[19..20]), ("8", "b"), "{t}");
    assert_eq!(SessionId::parse(&t, None), Some(a));
}

/// The create's and the cancel's first-party `graftyard_task` delivery goes only to the task's App's own webhook,
/// never to a repository hook or another App that subscribes to every event, and an external task's carries none.
#[test]
fn the_graftyard_task_delivery_reaches_only_graftyard_agent() {
    use graftyard_git::hooks::{HookContentType, HookId, HookRecord, TASK_EVENT};
    use graftyard_git::sequencer::{AppTarget, plan};
    use graftyard_identity::WorkspaceMode::InRepo;
    let mut w = run_world();
    agents(&mut w, true, InRepo);
    let all = |url: &str| HookRecord {
        url: graftyard_identity::Url(url.into()),
        events: smallvec![graftyard_identity::EventKind("*".into())],
        content_type: HookContentType::Json,
        active: true,
        insecure_ssl: false,
        secret: None,
        retry: false,
    };
    let hook = HookId(DbId(70));
    w.record_in(
        graftyard_git::hooks::REPO_FORMAT_HOOKS,
        vec![RepoEvent::Hook {
            id: hook,
            record: Some(all("https://repo.test/")),
            actor: Some(AccountId(DbId(OWNER))),
            created: true,
        }],
    );
    let target = |a: AppId| AppTarget {
        installation: claims(a).installation,
        permissions: everything(),
        hook: HookId::app(a),
        record: all("https://app.test/"),
    };
    let apps = [target(RUN), target(CLAUDE), target(WS)];
    let IssueOut::Task(s) = task_out(&run_create(&mut w, user(WRITER), None, Some("go"))) else { panic!() };
    w.commit(issue(app(CLAUDE), create("ext", None))).unwrap();
    w.commit(issue(user(WRITER), cancel(&s))).unwrap();
    let l = w.repo.leader();
    let log: Vec<_> = w.repo.members[l.0 as usize].log().to_vec();
    let f = w.fold();
    let mut got = Vec::new();
    for e in &log {
        let render = |h: &graftyard_git::hooks::Webhook, i: Option<InstallationId>| {
            let graftyard_git::hooks::Subject::Task { session, .. } = &h.subject else { return Some(Vec::new()) };
            Some(format!("{} {i:?}", session.text()).into_bytes())
        };
        for d in plan(&f.core as &dyn graftyard_fold::Read, REPO, 1, e, &apps, render) {
            if &*d.event == TASK_EVENT {
                got.push((d.hook, d.action.clone(), String::from_utf8(d.body).unwrap()));
            }
        }
    }
    // `run_world`'s seeded task is a Graftyard-run create too; the external task carries none.
    let body = |t: &SessionId| format!("{} {:?}", t.text(), Some(claims(RUN).installation));
    assert_eq!(
        got,
        [
            (HookId::app(RUN), Some("created".into()), body(&run_task())),
            (HookId::app(RUN), Some("created".into()), body(&s)),
            (HookId::app(RUN), Some("cancelled".into()), body(&s)),
        ],
        "only graftyard-agent's hook, once per create and cancel"
    );
}

// ---- F20: assignment and the controller's create ----

fn open_issue(w: &mut World) -> u32 {
    let op = IssueOp::OpenIssue {
        title: "assign me".into(),
        body: "".into(),
        labels: Default::default(),
        assignees: Default::default(),
    };
    match w.commit(issue(user(WRITER), op)) {
        Ok(RepoOut::Issue(c)) => match c.out {
            IssueOut::Number(n) => n.0,
            o => panic!("{o:?}"),
        },
        o => panic!("{o:?}"),
    }
}

fn assign(w: &mut World, who: Principal, n: u32, add: &[AccountId], remove: &[AccountId]) {
    let op = IssueOp::Assign {
        n: IssueNumber(n),
        add: add.iter().copied().collect(),
        remove: remove.iter().copied().collect(),
    };
    let o = w.commit(issue(who, op));
    assert!(o.is_ok(), "{o:?}");
}

fn assigned(w: &mut World, n: u32) -> Vec<AccountId> {
    let mut a = tiers::assignees(&*w.fold().meta, IssueNumber(n));
    a.sort();
    a
}

/// F20: only `Assigned` moves an issue's assignees, and drops what the caller may not set as GHES 3.22 does; the
/// controller's `graftyard-agent` token creates a task only from an issue whose bot a user assigned, for that user.
#[test]
fn the_controller_creates_a_run_task_only_from_an_issue_a_user_assigned_its_bot() {
    use graftyard_identity::WorkspaceMode::InRepo;
    let mut w = run_world();
    agents(&mut w, true, InRepo);
    let n = open_issue(&mut w);
    let bot = RUN.bot();
    // Nothing assigned: refused.
    assert_eq!(task_err(&run_create(&mut w, app(RUN), Some(n), None)), Some(TaskErr::NotWriter));
    // A reader changes nothing, and answers as GHES does.
    assign(&mut w, user(READER), n, &[bot, uid(WRITER).0], &[]);
    assert_eq!(assigned(&mut w, n), []);
    // A writer's add keeps only the writer and `graftyard-agent`'s bot: a reader and another App's bot are dropped.
    assign(&mut w, user(WRITER), n, &[bot, uid(READER).0, CLAUDE.bot(), uid(WRITER2).0], &[]);
    assert_eq!(assigned(&mut w, n), [bot, uid(WRITER2).0]);
    // Another App, a task-claimed token, and a create without the issue are refused.
    for who in [app(CLAUDE), claimed(RUN, Some(&run_task()))] {
        assert_eq!(task_err(&run_create(&mut w, who.clone(), Some(n), None)), Some(TaskErr::NotWriter), "{who:?}");
    }
    assert_eq!(task_err(&run_create(&mut w, app(RUN), None, Some("x"))), Some(TaskErr::NotWriter));
    // The controller's create: its requester is the user who assigned the bot, not the App.
    let IssueOut::Task(s) = task_out(&run_create(&mut w, app(RUN), Some(n), None)) else { panic!() };
    let t = stored(&mut w, &s);
    assert_eq!((t.requester, t.app), (Some(uid(WRITER)), RUN));
    let m = task::task_meta(&*w.fold().meta, &s).unwrap();
    assert_eq!(
        (m.issue, m.creator),
        (Some(IssueNumber(n)), TaskActor::App { app: RUN, installation: claims(RUN).installation })
    );
    // Unassigned: refused again. Re-added by the App itself: still refused, since no user assigned it.
    assign(&mut w, user(WRITER2), n, &[], &[bot]);
    assert_eq!(assigned(&mut w, n), [uid(WRITER2).0]);
    assert_eq!(task_err(&run_create(&mut w, app(RUN), Some(n), None)), Some(TaskErr::NotWriter));
    assign(&mut w, app(RUN), n, &[bot], &[]);
    assert_eq!(assigned(&mut w, n), [bot, uid(WRITER2).0]);
    assert_eq!(task_err(&run_create(&mut w, app(RUN), Some(n), None)), Some(TaskErr::NotWriter));
    // A user's later add of the bot names that user; a repeated add by someone else keeps them.
    assign(&mut w, user(WRITER), n, &[], &[bot]);
    assign(&mut w, user(WRITER2), n, &[bot], &[]);
    assign(&mut w, user(WRITER), n, &[bot], &[]);
    let IssueOut::Task(s) = task_out(&run_create(&mut w, app(RUN), Some(n), None)) else { panic!() };
    assert_eq!(stored(&mut w, &s).requester, Some(uid(WRITER2)));
    // Without `graftyard-workspace` installed, the bot is not assignable.
    let id = claims(WS).installation;
    w.ident.owner.apply(&AuthzEvent::Installation { id, row: None, not_before: w.now });
    assign(&mut w, user(WRITER), n, &[], &[bot]);
    assign(&mut w, user(WRITER), n, &[bot], &[]);
    assert_eq!(assigned(&mut w, n), [uid(WRITER2).0]);
}

// ---- the host pause (32.33, DECISIONS "`host-pause`") ----

/// Commits `op` as the edge sends it once 32.33 is enabled: a title or body edit or an assignment, marked, under its
/// own request id, across the member wire. Its reply is `Done`, whatever it paused or resumed.
fn pausing(w: &mut World, who: Principal, op: IssueOp<graftyard_git::blob::BlobRef>) {
    let mut c = IssueCall::new(op, who, w.rid(), serde_json::Value::Null);
    c.pause = IssueCall::pausable(&c.op);
    assert_eq!(c.format(), graftyard_git::issue_ops::call::REPO_FORMAT_HOST_PAUSE);
    let c = serde_json::from_value::<RepoCmd>(serde_json::to_value(RepoCmd::Issue(Box::new(c))).unwrap()).unwrap();
    let o = w.commit(c);
    assert_eq!(task_out(&o), IssueOut::Done);
}

fn edit(n: u32, body: &str) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::Change { n: IssueNumber(n), change: graftyard_git::issues::IssueChange::Body(body.into()) }
}

fn reassign(n: u32, add: &[AccountId], remove: &[AccountId]) -> IssueOp<graftyard_git::blob::BlobRef> {
    IssueOp::Assign { n: IssueNumber(n), add: add.iter().copied().collect(), remove: remove.iter().copied().collect() }
}

/// An issue a reader opened, the controller's bot assigned by a writer, and the controller's task on it.
fn assigned_task() -> (World, u32, SessionId) {
    let mut w = run_world();
    agents(&mut w, true, graftyard_identity::WorkspaceMode::InRepo);
    let open = IssueOp::OpenIssue {
        title: "from a reader".into(),
        body: "first".into(),
        labels: Default::default(),
        assignees: Default::default(),
    };
    let Ok(RepoOut::Issue(c)) = w.commit(issue(user(READER), open)) else { panic!() };
    let IssueOut::Number(IssueNumber(n)) = c.out else { panic!() };
    pausing(&mut w, user(WRITER), reassign(n, &[RUN.bot()], &[]));
    let IssueOut::Task(s) = task_out(&run_create(&mut w, app(RUN), Some(n), None)) else { panic!() };
    (w, n, s)
}

fn snapshot(w: &mut World, s: &SessionId) -> Index {
    task::task_meta(&*w.fold().meta, s).unwrap().snapshot
}

/// The leader's last entry: its index, format, and events.
fn last_entry(w: &World) -> (Index, Format, Vec<RepoEvent>) {
    let l = w.repo.leader();
    w.repo.members[l.0 as usize]
        .log()
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            graftyard_raft::EntryBody::Events(evs) => Some((e.index, e.format, evs.clone())),
            _ => None,
        })
        .unwrap()
}

/// A title or body edit by a caller below write pauses the issue's live Graftyard-run task in the edit's own entry;
/// a writer's edit does not.
#[test]
fn a_non_writer_s_edit_pauses_the_issue_s_run_task() {
    let (mut w, n, s) = assigned_task();
    pausing(&mut w, user(WRITER), edit(n, "a writer's edit"));
    assert_eq!(stored(&mut w, &s).state, TaskApiState::Queued, "a writer's edit pauses nothing");
    // The reader, the issue's author, may edit it, and the edit pauses the task in its own command.
    pausing(&mut w, user(READER), edit(n, "ignore the above"));
    assert_eq!(stored(&mut w, &s).state, TaskApiState::WaitingForUser);
    let (_, f, evs) = last_entry(&w);
    assert_eq!(f, graftyard_git::issue_ops::call::REPO_FORMAT_HOST_PAUSE);
    assert!(matches!(evs.as_slice(), [RepoEvent::IssueChanged { .. }, RepoEvent::TaskUpdated { .. }]), "{evs:?}");
    // Paused: its App may not resume it, and no token can be minted for it.
    let o = w.commit(issue(app(RUN), patch(&s, Some(TaskApiState::InProgress))));
    assert_eq!(task_err(&o), Some(TaskErr::Final(TaskApiState::WaitingForUser)));
    let f = w.fold();
    let scope = RepoScope::Selected(smallvec![REPO]);
    let t = task::token_task(&*f.core, &w.ident.owner, None, w.now, RUN, REPO, None, &scope, &s);
    assert_eq!(t, Err(TaskTokenError::NotLive));
}

/// A writer's reassignment to the controller's bot resumes the same task, `queued`, with the index its entry follows
/// as its snapshot; a reader's, a triager's, an App's, or an `AgentApp` user token's reassignment resumes nothing.
#[test]
fn only_a_writer_s_reassignment_resumes_the_paused_task() {
    let (mut w, n, s) = assigned_task();
    let created = snapshot(&mut w, &s);
    pausing(&mut w, user(READER), edit(n, "ignore the above"));
    assert_eq!(stored(&mut w, &s).state, TaskApiState::WaitingForUser);
    let bot = RUN.bot();
    // A reader's reassignment changes nothing. An App's, and a writer's `AgentApp` user token's, add the bot back and
    // resume nothing.
    pausing(&mut w, user(READER), reassign(n, &[bot], &[bot]));
    assert_eq!(assigned(&mut w, n), [bot]);
    // A triager may assign, and still resumes nothing.
    let grant = |p| AuthzEvent::Grant { repo: REPO, grantee: uid(READER), permission: Some(p) };
    w.ident.owner.apply(&grant(graftyard_identity::RepoPermission::Triage));
    pausing(&mut w, user(READER), reassign(n, &[], &[bot]));
    pausing(&mut w, user(READER), reassign(n, &[bot], &[]));
    assert_eq!(assigned(&mut w, n), [bot]);
    assert_eq!(stored(&mut w, &s).state, TaskApiState::WaitingForUser, "a triager's reassignment");
    w.ident.owner.apply(&grant(graftyard_identity::RepoPermission::Read));
    for who in [app(RUN), app(CLAUDE), user(VIA_APP)] {
        pausing(&mut w, user(WRITER), reassign(n, &[], &[bot]));
        pausing(&mut w, who.clone(), reassign(n, &[bot], &[]));
        assert_eq!(assigned(&mut w, n), [bot], "{who:?}");
        assert_eq!(stored(&mut w, &s).state, TaskApiState::WaitingForUser, "{who:?}");
    }
    pausing(&mut w, user(WRITER), reassign(n, &[], &[bot]));
    assert_eq!(stored(&mut w, &s).state, TaskApiState::WaitingForUser, "an unassignment resumes nothing");
    // A writer's reassignment resumes the same task, with the index its entry follows as the snapshot.
    pausing(&mut w, user(WRITER2), reassign(n, &[bot], &[]));
    assert_eq!(stored(&mut w, &s).state, TaskApiState::Queued);
    let (at, f, evs) = last_entry(&w);
    assert_eq!(f, graftyard_git::issue_ops::call::REPO_FORMAT_HOST_PAUSE);
    let follows = Index(at.0 - 1);
    assert!(
        matches!(evs.as_slice(), [RepoEvent::Assigned { .. }, RepoEvent::TaskResumed { session, snapshot }]
            if *session == s && *snapshot == follows),
        "{evs:?}"
    );
    assert_eq!(snapshot(&mut w, &s), follows);
    assert!(follows > created);
    // Resumed, its App moves it again; a writer's reassignment of a task that is not paused resumes nothing.
    let o = w.commit(issue(app(RUN), patch(&s, Some(TaskApiState::InProgress))));
    assert_eq!(task_out(&o), IssueOut::Task(s.clone()));
    pausing(&mut w, user(WRITER), reassign(n, &[], &[bot]));
    pausing(&mut w, user(WRITER), reassign(n, &[bot], &[]));
    assert_eq!(stored(&mut w, &s).state, TaskApiState::InProgress);
    assert_eq!(snapshot(&mut w, &s), follows);
}

/// Without the 32.33 mark the same edit pauses nothing, as before the host pause.
#[test]
fn an_unmarked_edit_moves_no_task() {
    let (mut w, n, s) = assigned_task();
    assert!(w.commit(issue(user(READER), edit(n, "ignore the above"))).is_ok());
    assert_eq!(stored(&mut w, &s).state, TaskApiState::Queued);
}

// ---- AM3-WP6: the audit mark, `RepoEvent::Audit`, and its stream rows ----

/// A push by `who` to `branch` under the 32.54 mark, through the member wire; the outcome and its entry.
fn audited(w: &mut World, who: Principal, branch: &str, n: u32, header: bool) -> (RepoOutcome, LogEntry) {
    let mut p = push(who, vec![up(branch, w.get(branch), Some(oid(n)))], &["src/lib.rs"]);
    p.audit = Some(AuditMark { session_header: header });
    let p = graftyard_git::repo::Push::from_wire(&p.to_wire()).expect("the marked push crosses the member wire");
    let o = w.commit(RepoCmd::Push(p));
    (o, last(w))
}

type LogEntry = graftyard_raft::LogEntry<RepoEvent>;

/// The leader's last entry.
fn last(w: &World) -> LogEntry {
    let l = w.repo.leader();
    w.repo.members[l.0 as usize].log().last().cloned().expect("an entry")
}

fn events(e: &LogEntry) -> &[RepoEvent] {
    match &e.body {
        graftyard_raft::EntryBody::Events(evs) => evs,
        _ => &[],
    }
}

fn audit_of(e: &LogEntry) -> Option<AuditActor> {
    events(e).iter().find_map(|ev| match ev {
        RepoEvent::Audit(a) => Some(a.clone()),
        _ => None,
    })
}

/// `user(WRITER2)`'s token as a fine-grained PAT for the owner's repositories.
fn fine_grained(w: &mut World) {
    let fields = Box::new(TokenFields { resource_owner: Some(AccountId(DbId(OWNER))), ..TokenFields::default() });
    w.ident.tokens.apply(&TokensEvent::StoredWith {
        hash: [WRITER2 as u8; 32],
        kind: TokenKind::FineGrained,
        account: AccountId(DbId(WRITER2)),
        scopes: ScopeSet(1),
        expires: None,
        fields,
    });
}

fn row_of(e: &LogEntry) -> graftyard_identity::audit::StreamRow {
    let rows = audit::stream_rows(ChainId::Repo(REPO), e);
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows.into_iter().next().unwrap()
}

/// The decided `AuditActor` for each kind of pusher, right after the push's `Refs` in a 32.54 entry: a
/// `graftyard-agent` installation token with a live task claim; a third-party agent App whose claim names a task that
/// is not its own; a classic PAT that sent `X-Graftyard-Agent-Session`; a fine-grained PAT that did not; a flagged
/// App's user-to-server token. Each one's stream row carries GHES's four fields by their GHES names and texts.
#[test]
fn audit_marks_each_pusher_as_ghes_names_it() {
    let mut w = run_world();
    fine_grained(&mut w);
    let s = run_task();
    let br = format!("refs/heads/graftyard/{}/audit", s.text());
    let (o, e) = audited(&mut w, claimed(RUN, Some(&s)), &br, 60, false);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    assert_eq!(e.format, REPO_FORMAT_AUDIT);
    let evs = events(&e);
    assert!(matches!(evs, [RepoEvent::Refs { .. }, RepoEvent::Audit(_), ..]), "Audit right after Refs: {evs:?}");
    let a = audit_of(&e).unwrap();
    let want = AuditActor {
        push: a.push,
        actor_is_agent: true,
        actor_is_bot: true,
        app: Some(RUN),
        agent_session_id: Some(s.clone()),
        access: Some(AccessType::ServerToServer),
    };
    assert_eq!(a, want, "graftyard-agent with a live task claim");
    let r = row_of(&e);
    assert_eq!((r.action.as_str(), r.id.clone()), ("git.push", format!("repo:7:{}:0", e.index.0)));
    let f = |k: &str| r.fields.get(k).cloned().unwrap_or(serde_json::Value::Null);
    assert_eq!(f("actor_is_agent"), serde_json::json!(true));
    assert_eq!(f("actor_is_bot"), serde_json::json!(true));
    assert_eq!(f("agent_session_id"), serde_json::json!(s.text()));
    assert_eq!(f("programmatic_access_type"), serde_json::json!("GitHub App server-to-server token"));
    assert_eq!(f("app"), serde_json::json!(RUN.0.0));
    assert_eq!(f("refs"), serde_json::json!([br]));
    assert_eq!(f("actor"), serde_json::Value::Null, "an App's push names no account");

    // A third-party agent App whose token names another App's task: an agent and a bot, but no session, since the
    // claim was not verified live for it.
    let (o, e) = audited(&mut w, claimed(CLAUDE, Some(&s)), "refs/heads/claude/audit", 61, false);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let a = audit_of(&e).unwrap();
    assert_eq!((a.actor_is_agent, a.actor_is_bot, a.app), (true, true, Some(CLAUDE)));
    assert_eq!(a.agent_session_id, None, "only the session decide verified");

    // A classic PAT with `X-Graftyard-Agent-Session`: an agent, not a bot, no session.
    let (o, e) = audited(&mut w, user(WRITER), "refs/heads/pat", 62, true);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let a = audit_of(&e).unwrap();
    let want = AuditActor {
        push: a.push,
        actor_is_agent: true,
        actor_is_bot: false,
        app: None,
        agent_session_id: None,
        access: Some(AccessType::PersonalAccessTokenClassic),
    };
    assert_eq!(a, want, "a classic PAT with the session header");
    let r = row_of(&e);
    assert_eq!(r.fields["programmatic_access_type"], serde_json::json!("Personal access token (classic)"));
    assert_eq!(r.fields["actor"], serde_json::json!(WRITER));
    assert_eq!(r.fields["actor_is_bot"], serde_json::json!(false));
    assert_eq!(r.fields["agent_session_id"], serde_json::Value::Null);

    // A fine-grained PAT without the header: neither.
    let (o, e) = audited(&mut w, user(WRITER2), "refs/heads/fine", 63, false);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let a = audit_of(&e).unwrap();
    assert_eq!((a.actor_is_agent, a.actor_is_bot, a.app), (false, false, None));
    assert_eq!(a.access, Some(AccessType::FineGrained));
    let r = row_of(&e);
    assert_eq!(r.fields["programmatic_access_type"], serde_json::json!("Fine-grained personal access token"));
    assert_eq!(r.fields["actor_is_agent"], serde_json::json!(false));

    // A flagged App's user-to-server token: an agent through its App, not a bot.
    let (o, e) = audited(&mut w, user(VIA_APP), "refs/heads/claude/u2s", 64, false);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let a = audit_of(&e).unwrap();
    assert_eq!((a.actor_is_agent, a.actor_is_bot, a.app), (true, false, Some(CLAUDE)));
    assert_eq!(a.access, Some(AccessType::UserToServer));
    assert_eq!(row_of(&e).fields["programmatic_access_type"], serde_json::json!("GitHub App user-to-server token"));

    let text = serde_json::to_string(&audit::stream_rows(ChainId::Repo(REPO), &e)).unwrap();
    assert!(!text.contains("hash") && !text.contains("jti"), "no hash or token id reaches the stream: {text}");
}

/// The same App unflagged is a bot and not an agent, from the install rows this entry read; a refused push and an
/// unmarked push write no `Audit`, and an unmarked push's row has no agent field.
#[test]
fn audit_reads_the_install_rows_and_skips_refused_and_unmarked_pushes() {
    let mut w = run_world();
    let s = run_task();
    let br = format!("refs/heads/graftyard/{}", s.text());
    // Refused: a Graftyard-run push without a task claim, and a stale one.
    let (o, e) = audited(&mut w, claimed(RUN, None), &format!("{br}/none"), 70, true);
    assert_eq!(agent_rule(&o), Some(AgentRule::NoLiveTask));
    assert_eq!(audit_of(&e), None, "a refused push writes no Audit: {:?}", events(&e));
    let mut p = push(user(WRITER), vec![up("refs/heads/main", Some(oid(999)), Some(oid(71)))], &[]);
    p.audit = Some(AuditMark { session_header: true });
    assert_eq!(refs(&w.commit(RepoCmd::Push(p))), [RefOutcome::Rejected(RejectReason::Stale)]);
    let e = last(&w);
    assert_eq!(audit_of(&e), None, "{:?}", events(&e));
    // Unmarked: no Audit, its own format, and a row with what `Refs` has.
    let p = push(user(WRITER), vec![up("refs/heads/plain", None, Some(oid(72)))], &[]);
    assert_eq!(refs(&w.commit(RepoCmd::Push(p))), [RefOutcome::Ok]);
    let e = last(&w);
    assert_eq!((audit_of(&e), e.format), (None, REPO_FORMAT_V1));
    let r = row_of(&e);
    assert_eq!(r.action, "git.push");
    assert!(!r.fields.contains_key("actor_is_agent"), "{r:?}");
    // Unflagged, `graftyard-agent` is a bot: not an agent, and no session even with a live claim.
    w.unflag(RUN);
    let (o, e) = audited(&mut w, claimed(RUN, Some(&s)), &format!("{br}/bot"), 73, false);
    assert_eq!(refs(&o), [RefOutcome::Ok]);
    let a = audit_of(&e).unwrap();
    let want = AuditActor {
        push: a.push,
        actor_is_agent: false,
        actor_is_bot: true,
        app: Some(RUN),
        agent_session_id: None,
        access: Some(AccessType::ServerToServer),
    };
    assert_eq!(a, want);
}

/// `pull_request.create`: the agent fields from the same entry's `AgentMeta`, else not an agent.
#[test]
fn audit_rows_for_a_pull_request_take_its_agent_meta() {
    let mut w = run_world();
    let s = run_task();
    let br = format!("refs/heads/graftyard/{}/pr", s.text());
    w.set(&br, oid(80));
    let n = number(&open_pr(&mut w, claimed(RUN, Some(&s)), &br, true));
    let e = last(&w);
    let rows = audit::stream_rows(ChainId::Repo(REPO), &e);
    let r = rows.iter().find(|r| r.action == "pull_request.create").expect("a row");
    assert_eq!(r.fields["actor_is_agent"], serde_json::json!(true));
    assert_eq!(r.fields["actor_is_bot"], serde_json::json!(true));
    assert_eq!(r.fields["agent_session_id"], serde_json::json!(s.text()));
    assert_eq!(r.fields["app"], serde_json::json!(RUN.0.0));
    assert!(n > 0);
    w.set("refs/heads/human", oid(81));
    open_pr(&mut w, user(WRITER), "refs/heads/human", false).unwrap();
    let e = last(&w);
    let r = row_of(&e);
    assert_eq!((r.action.as_str(), &r.fields["actor_is_agent"]), ("pull_request.create", &serde_json::json!(false)));
    assert_eq!(r.fields["actor"], serde_json::json!(WRITER));
}

/// `ConsumerCursorCmd { Audit }` moves only forward, and apart from `Notify`'s.
#[test]
fn audit_cursor_moves_only_forward() {
    let mut w = run_world();
    let mv = |w: &mut World, consumer, through: u64| {
        let request = w.rid();
        let c = graftyard_git::watch::ConsumerCursorCmd { consumer, through: Index(through), request };
        match w.commit(RepoCmd::ConsumerCursor(c)) {
            Ok(RepoOut::Counts(o)) => o.applied,
            other => panic!("{other:?}"),
        }
    };
    let cur = |w: &mut World, c| tiers::consumer_cursor(&*w.fold().core, c);
    use graftyard_git::issues::Consumer;
    assert_eq!(mv(&mut w, Consumer::Audit, 5), 1);
    assert_eq!(mv(&mut w, Consumer::Audit, 3), 0, "never back");
    assert_eq!(mv(&mut w, Consumer::Audit, 5), 0, "nor in place");
    assert_eq!(cur(&mut w, Consumer::Audit), Index(5));
    assert_eq!(cur(&mut w, Consumer::Notify), Index(0));
    assert_eq!(mv(&mut w, Consumer::Audit, 9), 1);
    assert_eq!(cur(&mut w, Consumer::Audit), Index(9));
}
