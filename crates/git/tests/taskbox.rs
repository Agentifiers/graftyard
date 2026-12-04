//! The controller's `TaskBox` rules in memory (`crates/git/src/taskbox.rs`): LM-3's kill row with its three kill
//! points, late reports from an old Sandbox, the version restart, and acked-push detection from a receive-pack
//! response.

use graftyard_git::controller::{
    RepoRef, Resume, SandboxId, StepErr, TASK_WALL, Task, TaskBudget, TaskEvent, TaskState,
};
use graftyard_git::pkt::{self, Band};
use graftyard_git::refs::ObjectId;
use graftyard_git::task::run_refs;
use graftyard_git::taskbox::{
    Act, HEARTBEAT, Input, Pointer, Report, SILENT_MAX, TaskBox, acked_pushes, arms, refused,
};
use graftyard_identity::{Login, RepoName, SessionId, UserId, WorkspaceMode};
use graftyard_types::{AccountId, DbId, Index};

const RUN: u128 = 0x0e6a_1b2c_0000_4000_8000_0000_0000_0001;
const ID: &str = "0e6a1b2c-0000-4000-8000-000000000001";

fn task() -> Task {
    let base = RepoRef { owner: Login::parse("acme").unwrap(), name: RepoName::parse("app").unwrap() };
    let budget = TaskBudget { task_tokens: 1_000, org_month_tokens: 50_000, wall: TASK_WALL };
    Task::new(
        SessionId::Run(RUN),
        None,
        Some(Index(4)),
        UserId(AccountId(DbId(7))),
        base,
        WorkspaceMode::InRepo,
        budget,
    )
    .unwrap()
}

fn sb(n: u32) -> SandboxId {
    SandboxId(format!("{ID}-{n}").into())
}

fn alarm(running: bool, version: &str) -> Input {
    Input::Alarm { running, version: version.into(), pointer: Pointer::Clear, slot: true }
}

fn pinned(running: bool, version: &str, pointer: &str) -> Input {
    Input::Alarm { running, version: version.into(), pointer: Pointer::To(pointer.into()), slot: true }
}

fn pushed(from: SandboxId, head: ObjectId) -> Input {
    Input::Report { from, event: TaskEvent::Pushed { head } }
}

/// Starts a box on version `v1` at t = 0.
fn started() -> TaskBox {
    let mut b = TaskBox::new(task());
    assert_eq!(b.start("v1", 0), Ok(Act::Start { sandbox: sb(1), from: Resume::Base }));
    b
}

/// LM-3's kill row, its three kill points: before the first push the next Sandbox starts from the base; between
/// pushes from the last acked one; during a push whose `ok` never came back from the last acked one before it.
#[test]
fn a_killed_sandbox_restarts_from_its_last_acked_push_at_each_kill_point() {
    let (h1, h2) = (ObjectId([1; 20]), ObjectId([2; 20]));
    let hb = HEARTBEAT.as_millis() as u64;

    // Before the first push.
    let mut b = started();
    assert_eq!(b.on(alarm(true, "v1"), hb), Ok(Act::Renew), "a running Sandbox only renews its timeout");
    assert_eq!(b.on(alarm(false, "v1"), 2 * hb), Ok(Act::Start { sandbox: sb(2), from: Resume::Base }));
    assert_eq!(b.task.state, TaskState::Running { sandbox: sb(2), last_push: None });

    // Between pushes: h1 acked, then killed.
    let mut b = started();
    b.on(pushed(sb(1), h1), 10).unwrap();
    assert_eq!(b.on(alarm(false, "v1"), hb), Ok(Act::Start { sandbox: sb(2), from: Resume::Push(h1) }));

    // During a push: h1 acked, h2 sent but never acked (the router saw no `ok`, so no report came), then killed.
    let mut b = started();
    b.on(pushed(sb(1), h1), 10).unwrap();
    assert_eq!(b.on(alarm(false, "v1"), hb), Ok(Act::Start { sandbox: sb(2), from: Resume::Push(h1) }));
    // The new Sandbox goes on from h1 and pushes h2 itself.
    b.on(pushed(sb(2), h2), hb + 10).unwrap();
    assert_eq!(b.task.resume(), Some(Resume::Push(h2)));
    assert_eq!(b.generation, 2, "one Sandbox per generation, never two at once");
}

/// Every report from a Sandbox the task no longer holds is refused, counted, and moves nothing: a late push, a late
/// usage report, a late finish, and a report from a Sandbox that never existed.
#[test]
fn every_late_report_from_an_old_sandbox_is_refused_and_counted() {
    let (h1, h9) = (ObjectId([1; 20]), ObjectId([9; 20]));
    let mut b = started();
    b.on(pushed(sb(1), h1), 10).unwrap();
    b.on(alarm(false, "v1"), 20).unwrap();
    let before = b.task.clone();
    for (i, ev) in [TaskEvent::Pushed { head: h9 }, TaskEvent::Finished, TaskEvent::Failed { reason: "x".into() }]
        .into_iter()
        .enumerate()
    {
        assert_eq!(b.on(Input::Report { from: sb(1), event: ev }, 30), Err(Report::Late { from: sb(1) }));
        assert_eq!(b.late, i as u64 + 1);
    }
    assert_eq!(b.on(pushed(sb(7), h9), 30), Err(Report::Late { from: sb(7) }));
    assert_eq!((b.task.clone(), b.late), (before, 4), "nothing moved, all four counted");
    // The current Sandbox's report is taken.
    b.on(pushed(sb(2), h9), 40).unwrap();
    assert_eq!(b.task.resume(), Some(Resume::Push(h9)));
    // A queued task holds no Sandbox, so any report is late.
    let mut q = TaskBox::new(task());
    assert_eq!(q.on(pushed(sb(1), h1), 0), Err(Report::Late { from: sb(1) }));
    // A current Sandbox's report the task refuses is refused, not counted late.
    let mut d = started();
    d.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 5).unwrap();
    assert_eq!(d.task.state, TaskState::Done);
    assert_eq!(
        d.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 6),
        Err(Report::Refused(StepErr::Final))
    );
    assert_eq!(d.late, 0);
}

/// LM-3's kill row's late-traffic line: after a kill, the old Sandbox's report and its outbound request are each
/// refused 403, counted, and logged with the Sandbox and the count; a final task's report is refused 409, not logged.
#[test]
fn a_killed_sandboxs_late_report_and_request_are_refused_counted_and_logged() {
    let mut b = started();
    b.on(alarm(false, "v1"), 10).unwrap();
    for n in 1..=2u64 {
        let r = b.admit(&sb(1), 20).unwrap_err();
        let (status, line) = refused(&b, &r);
        assert_eq!(status, 403);
        assert_eq!(b.late, n);
        let line = line.expect("a late refusal is logged");
        assert!(line.contains(&*sb(1).0) && line.contains(&format!("({n} late)")), "{line}");
    }
    let mut d = started();
    d.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 5).unwrap();
    let r = d.admit(&sb(1), 6).unwrap_err();
    assert_eq!(refused(&d, &r), (409, None));
    assert_eq!(d.late, 0);
}

/// The alarm moves a task's Sandbox onto the version the object runs now, so a roll and its swap-back both reach a
/// running task by its next alarm; a silent Sandbox is lost; a final task stops its container and starts none.
#[test]
fn the_alarm_restarts_on_a_new_version_or_a_silent_sandbox_and_a_final_task_stops() {
    let h1 = ObjectId([1; 20]);
    let mut b = started();
    b.on(pushed(sb(1), h1), 10).unwrap();
    // The object now runs v2 (a roll assigned it): restart there from the acked push.
    assert_eq!(b.on(alarm(true, "v2"), 20), Ok(Act::Start { sandbox: sb(2), from: Resume::Push(h1) }));
    assert_eq!(b.version.as_deref(), Some("v2"));
    assert_eq!(b.on(alarm(true, "v2"), 30), Ok(Act::Renew));
    // Swapped back to v1: again at the next alarm.
    assert_eq!(b.on(alarm(true, "v1"), 40), Ok(Act::Start { sandbox: sb(3), from: Resume::Push(h1) }));
    // Silent for SILENT_MAX while its container runs: lost.
    let quiet = 40 + SILENT_MAX.as_millis() as u64;
    assert_eq!(b.on(alarm(true, "v1"), quiet - 1), Ok(Act::Renew));
    assert_eq!(b.on(alarm(true, "v1"), quiet), Ok(Act::Start { sandbox: sb(4), from: Resume::Push(h1) }));
    // Final: the container stops and no alarm starts another.
    b.on(Input::Report { from: sb(4), event: TaskEvent::Cancelled }, quiet + 1).unwrap();
    assert_eq!(b.on(alarm(true, "v2"), quiet + 2), Ok(Act::Stop));
    assert_eq!(b.on(alarm(false, "v2"), quiet + 3), Ok(Act::Keep));
    // A queued task's alarm starts nothing; only `start` does, and only once.
    let mut q = TaskBox::new(task());
    assert_eq!(q.on(alarm(false, "v1"), 0), Ok(Act::Keep));
    q.start("v1", 0).unwrap();
    assert_eq!(q.start("v1", 1), Err(StepErr::NotNow));
    assert_eq!(q.generation, 1, "a refused start takes no generation");
}

/// A `ControllerPointer` deploys nothing, so a box on N+1 stays on N+1 until the agents `graft-ops` deploys N: an alarm
/// that sees a pointer to N holds the box (its Sandbox stopped, every report and request late) for as long as the
/// object still runs N+1, and the first alarm without such a pointer (the object on N, or the pointer gone) starts the
/// next Sandbox from the last acked push. A pointer to the version the box runs is no hold, a queued task takes none,
/// and a hold past `HOLD_MAX` fails the task.
#[test]
fn a_pointer_to_another_version_holds_the_box_until_its_object_runs_that_version() {
    use graftyard_git::taskbox::HOLD_MAX;
    let h1 = ObjectId([1; 20]);
    let mut b = TaskBox::new(task());
    b.start("n1", 0).unwrap();
    b.on(pushed(sb(1), h1), 10).unwrap();
    assert_eq!(b.on(pinned(true, "n1", "n1"), 15), Ok(Act::Renew), "a pointer to the version the box runs is no hold");
    assert_eq!(b.on(pinned(true, "n1", "n"), 20), Ok(Act::Stop));
    assert_eq!(b.hold, Some(("n".into(), 20)));
    // Held: the old Sandbox's late push and its outbound traffic are refused and counted; alarms on N+1 keep it down.
    assert_eq!(b.on(pushed(sb(1), ObjectId([9; 20])), 25), Err(Report::Late { from: sb(1) }));
    assert_eq!(b.admit(&sb(1), 26), Err(Report::Late { from: sb(1) }));
    assert_eq!(b.late, 2);
    assert_eq!(b.on(pinned(true, "n1", "n"), 30), Ok(Act::Stop));
    assert_eq!(b.on(pinned(false, "n1", "n"), 40), Ok(Act::Keep));
    assert_eq!(b.hold, Some(("n".into(), 20)), "the hold keeps its first time");
    // A failed read of the view on N+1 releases nothing.
    let unread = |running, version: &str| {
        let version = version.into();
        Input::Alarm { running, version, pointer: Pointer::Unread, slot: true }
    };
    assert_eq!(b.on(unread(false, "n1"), 45), Ok(Act::Keep));
    assert_eq!(b.hold, Some(("n".into(), 20)));
    // The ops deployed N: the first alarm there starts the next Sandbox from the acked push.
    assert_eq!(b.on(pinned(false, "n", "n"), 50), Ok(Act::Start { sandbox: sb(2), from: Resume::Push(h1) }));
    assert_eq!((b.hold.clone(), b.version.as_deref()), (None, Some("n")));
    assert_eq!(b.admit(&sb(2), 55), Ok(()));
    // An unheld box with a failed read goes on as with no pointer.
    assert_eq!(b.on(unread(true, "n"), 60), Ok(Act::Renew));
    // The pointer cleared while still on N+1 (a later roll moved on): released there too.
    let mut c = TaskBox::new(task());
    c.start("n1", 0).unwrap();
    c.on(pinned(true, "n1", "n"), 10).unwrap();
    assert_eq!(c.on(alarm(false, "n1"), 20), Ok(Act::Start { sandbox: sb(2), from: Resume::Base }));
    // A queued task takes no hold.
    let mut q = TaskBox::new(task());
    assert_eq!(q.on(pinned(false, "n1", "n"), 0), Ok(Act::Keep));
    assert_eq!(q.hold, None);
    // Held past HOLD_MAX with N never deployed: the task fails and its container stops.
    let mut h = TaskBox::new(task());
    h.start("n1", 0).unwrap();
    h.on(pinned(true, "n1", "n"), 100).unwrap();
    let max = HOLD_MAX.as_millis() as u64;
    assert_eq!(h.on(pinned(false, "n1", "n"), 100 + max - 1), Ok(Act::Keep));
    assert_eq!(h.on(pinned(false, "n1", "n"), 100 + max), Ok(Act::Stop));
    assert!(matches!(h.task.state, TaskState::Failed { .. }));
}

fn request(cmds: &[(&str, ObjectId)]) -> Vec<u8> {
    let mut b = Vec::new();
    for (i, (r, id)) in cmds.iter().enumerate() {
        let caps = if i == 0 { "\0report-status side-band-64k" } else { "" };
        pkt::line(&mut b, &format!("{} {} {r}{caps}", "0".repeat(40), id.hex()));
    }
    pkt::flush(&mut b);
    b.extend_from_slice(b"PACK....");
    b
}

fn status(lines: &[&str]) -> Vec<u8> {
    let mut s = Vec::new();
    for l in lines {
        pkt::line(&mut s, l);
    }
    pkt::flush(&mut s);
    s
}

fn banded(inner: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    pkt::sideband(&mut b, Band::Large, 2, b"remote: resolving\n");
    pkt::sideband(&mut b, Band::Large, 1, inner);
    pkt::flush(&mut b);
    b
}

#[test]
fn acked_pushes_are_the_hosts_ok_lines_for_the_tasks_refs_with_the_requests_ids() {
    let refs = run_refs(&SessionId::Run(RUN)).unwrap();
    let (a, b) = (format!("refs/heads/graftyard/{ID}/a"), format!("refs/heads/graftyard/{ID}/b"));
    let (h1, h2) = (ObjectId([1; 20]), ObjectId([2; 20]));
    let req = request(&[(&a, h1), (&b, h2)]);
    // Plain and side-band: both refs ok.
    let ok = status(&["unpack ok", &format!("ok {a}"), &format!("ok {b}")]);
    assert_eq!(acked_pushes(&req, &ok, &refs), vec![(a.clone(), h1), (b.clone(), h2)]);
    assert_eq!(acked_pushes(&req, &banded(&ok), &refs), vec![(a.clone(), h1), (b.clone(), h2)]);
    // An `ng` ref, an unpack failure, a ref outside the task's refs, a delete, and garbage give nothing for them.
    let ng = status(&["unpack ok", &format!("ok {a}"), &format!("ng {b} fetch first")]);
    assert_eq!(acked_pushes(&req, &banded(&ng), &refs), vec![(a.clone(), h1)]);
    let unpack = status(&["unpack index-pack failed", &format!("ok {a}")]);
    assert!(acked_pushes(&req, &unpack, &refs).is_empty());
    let other = request(&[("refs/heads/main", h1)]);
    assert!(acked_pushes(&other, &status(&["unpack ok", "ok refs/heads/main"]), &refs).is_empty());
    let del = request(&[(&a, ObjectId::ZERO)]);
    assert!(acked_pushes(&del, &status(&["unpack ok", &format!("ok {a}")]), &refs).is_empty());
    assert!(acked_pushes(&req, b"zz", &refs).is_empty());
    // An `ok` for a ref the request never named is not an ack of any id.
    let stray = status(&["unpack ok", &format!("ok refs/heads/graftyard/{ID}/c")]);
    assert!(acked_pushes(&req, &stray, &refs).is_empty());
}

/// The first-party delivery's `cancelled` ends the task and stops its Sandbox; the old Sandbox's next report is
/// refused as final, and a second cancel changes nothing.
#[test]
fn a_cancel_delivery_stops_the_box_and_refuses_its_sandbox() {
    let mut b = started();
    assert_eq!(b.cancel(), Act::Stop);
    assert_eq!(b.task.state, TaskState::Cancelled);
    assert_eq!(b.on(pushed(sb(1), ObjectId([7; 20])), 1), Err(Report::Refused(StepErr::Final)));
    assert_eq!(b.cancel(), Act::Stop);
    assert_eq!(b.task.state, TaskState::Cancelled);
    assert_eq!(b.on(alarm(false, "v1"), HEARTBEAT.as_millis() as u64), Ok(Act::Keep), "a final box starts nothing");
}

/// OPEN-QUESTIONS A59: the base's task follows the box. A new box owes the base `in_progress`; each answered state is
/// owed no more; a 5xx leaves it owed and a 4xx does not; the final state is owed after the Sandbox finishes; a cancel,
/// which only the cancel endpoint sets, is never owed.
#[test]
fn the_base_task_is_sent_each_state_until_the_base_answers_it() {
    use graftyard_git::task::TaskApiState::{Completed, Failed, InProgress};
    let fresh = TaskBox::new(task());
    assert_eq!(fresh.unreported(), None, "a queued box owes nothing: the base created it queued");
    let mut b = started();
    assert_eq!(b.unreported(), Some(InProgress));
    b.answered(InProgress, 503);
    assert_eq!(b.unreported(), Some(InProgress), "a 5xx is sent again at the next alarm");
    b.answered(InProgress, 200);
    assert_eq!(b.unreported(), None);
    // A restart keeps the task running: nothing new to send.
    assert!(matches!(b.on(alarm(false, "v1"), HEARTBEAT.as_millis() as u64), Ok(Act::Start { .. })));
    assert_eq!(b.unreported(), None);
    assert_eq!(b.on(Input::Report { from: sb(2), event: TaskEvent::Finished }, 1), Ok(Act::Stop));
    assert_eq!(b.unreported(), Some(Completed));
    b.answered(Completed, 422);
    assert_eq!(b.unreported(), None, "a 4xx is final: the base already reads the task final");
    // A failed task owes `failed`; a cancelled one owes nothing.
    let mut f = started();
    f.answered(InProgress, 200);
    let _ = f.on(Input::Report { from: sb(1), event: TaskEvent::Failed { reason: "x".into() } }, 1);
    assert_eq!(f.unreported(), Some(Failed));
    let mut c = started();
    c.cancel();
    assert_eq!(c.unreported(), None);
}

/// F145: a finished box whose task the base cancelled owes its final state, and the base refuses the token its `PATCH`
/// needs with a 422, since the task is no longer live. That refusal settles the debt, so the box owes nothing and its
/// alarm stops; a mint with no answer leaves it owed. The same holds for the session log's push.
#[test]
fn a_refused_mint_settles_what_the_box_owes_the_base() {
    use graftyard_git::session_log::Pushed;
    use graftyard_git::task::TaskApiState::{Completed, InProgress};
    use graftyard_git::taskbox::LogState;
    let mut b = started();
    b.answered(InProgress, 200);
    assert!(b.log_reported());
    assert_eq!(b.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 1), Ok(Act::Stop));
    b.unminted(None, 503);
    assert!(b.log_due(), "no answer to the mint is a push with no answer");
    b.unminted(None, 422);
    assert_eq!(b.log, LogState::Done(Pushed::Refused));
    assert_eq!(b.unreported(), Some(Completed));
    b.unminted(Some(Completed), 500);
    assert_eq!(b.unreported(), Some(Completed), "a 5xx mint is tried again at the next alarm");
    b.unminted(Some(Completed), 422);
    assert_eq!(b.unreported(), None, "the base refused the task's token for good");
    assert!(!b.log_due());
}

/// A3 step 6: a running task owes its Shared lease and its draft until both are held, and a new draft makes the base
/// owe the task's state again, so the next `PATCH` carries `pr_number`. A partial try counts, and after `OPEN_TRIES`
/// the task goes on without them; a queued or final task owes neither.
#[test]
fn a_running_task_opens_its_lease_and_draft_once() {
    use graftyard_git::issues::IssueNumber;
    use graftyard_git::task::TaskApiState::InProgress;
    use graftyard_git::taskbox::OPEN_TRIES;
    assert!(!TaskBox::new(task()).open_due(), "a queued task opens nothing");
    let mut b = started();
    b.answered(InProgress, 200);
    assert!(b.open_due());
    b.opened(true, None);
    assert!(b.leased && b.open_due(), "the lease alone leaves the draft owed");
    assert_eq!(b.unreported(), None);
    b.opened(false, Some(IssueNumber(7)));
    assert_eq!(b.draft, Some(IssueNumber(7)));
    assert!(b.leased, "a later try that did not lease keeps the lease held");
    assert!(!b.open_due());
    assert_eq!(b.unreported(), Some(InProgress), "the draft is sent with the next PATCH");
    b.opened(true, Some(IssueNumber(9)));
    assert_eq!(b.draft, Some(IssueNumber(7)), "a task has one draft");
    let mut f = started();
    for _ in 0..OPEN_TRIES {
        assert!(f.open_due());
        f.opened(false, None);
    }
    assert!(!f.open_due(), "after OPEN_TRIES the task goes on without them");
    let mut d = started();
    d.cancel();
    assert!(!d.open_due());
}

/// The draft's empty commit is the base's tree on the base's head, and its push creates the task's work branch with
/// a pack of that commit alone, which git indexes once the base's objects are there.
#[test]
fn the_draft_push_is_an_empty_commit_on_the_base_head() {
    use graftyard_git::init::Signature;
    use graftyard_git::taskbox::{draft_push, work_branch};
    use graftyard_types::Timestamp;
    let dir = std::env::temp_dir().join(format!("graftyard-draft-push-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str], input: Option<&[u8]>| -> String {
        use std::io::Write;
        let mut p = std::process::Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@b")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@b")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(i) = input {
            p.stdin.take().unwrap().write_all(i).unwrap();
        }
        let o = p.wait_with_output().unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    };
    git(&["init", "-q"], None);
    std::fs::write(dir.join("README.md"), "base\n").unwrap();
    git(&["add", "README.md"], None);
    git(&["commit", "-q", "-m", "base"], None);
    let head = ObjectId::parse_hex(git(&["rev-parse", "HEAD"], None).as_bytes()).unwrap();
    let tree = ObjectId::parse_hex(git(&["rev-parse", "HEAD^{tree}"], None).as_bytes()).unwrap();
    let id = SessionId::parse(ID, None).unwrap();
    let who =
        Signature { name: "graftyard-workspace[bot]", email: "w@users.noreply.h", at: Timestamp(1_793_000_000_000) };
    let (c, req) = draft_push(&id, head, tree, "https://h.example/o/r", &who);
    // The request: one command creating the work branch at `c`, a flush, then the pack.
    let mut r = pkt::Reader::new(&req);
    let line = r.next_pkt().unwrap().unwrap().text().unwrap().to_vec();
    let want = format!("{} {} {}\0", ObjectId::ZERO.hex(), c.hex(), work_branch(&id));
    assert!(line.starts_with(want.as_bytes()), "{}", String::from_utf8_lossy(&line));
    assert_eq!(work_branch(&id), format!("refs/heads/graftyard/{ID}/work"));
    let pack = &req[req.windows(4).position(|w| w == b"PACK").unwrap()..];
    git(&["index-pack", "--strict", "--stdin"], Some(pack));
    let hex = c.hex();
    git(&["fsck", "--strict", "--no-dangling", &hex], None);
    assert_eq!(git(&["rev-parse", &format!("{hex}^{{tree}}")], None), tree.hex(), "an empty commit");
    assert_eq!(git(&["rev-parse", &format!("{hex}^")], None), head.hex());
    let msg = git(&["log", "-1", "--format=%B", &hex], None);
    assert!(msg.contains(&format!("Graftyard-Session: https://h.example/o/r/_graftyard/sessions/{ID}")), "{msg}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// AM3-WP4: a reported session log holds the final `PATCH` until the host's push of it is answered, since `decide`
/// takes the session ref only while the base reads the task live. A push with no answer is tried again, and after
/// `LOG_TRIES` with none the task is let go; a refusal lets it go at once; a second report is refused. A state that is
/// not final is never held, and a box with no log owes its final state at once, as before. The log's `pushes` are the
/// heads the host saw acked, in order.
#[test]
fn a_reported_session_log_holds_the_final_state_until_its_push_is_answered() {
    use graftyard_git::session_log::{LOG_TRIES, Pushed};
    use graftyard_git::task::TaskApiState::{Completed, InProgress};
    use graftyard_git::taskbox::LogState;
    let (h1, h2) = (ObjectId([1; 20]), ObjectId([2; 20]));
    let mut b = started();
    assert!(b.log_reported(), "the first report");
    assert_eq!(b.unreported(), Some(InProgress), "a state that is not final is not held");
    b.answered(InProgress, 200);
    b.on(pushed(sb(1), h1), 1).unwrap();
    b.on(pushed(sb(1), h2), 2).unwrap();
    assert_eq!(b.pushes, [h1, h2]);
    assert_eq!(b.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 3), Ok(Act::Stop));
    assert_eq!(b.unreported(), None, "held while the log's push is owed");
    assert!(!b.log_reported(), "a second report is refused");
    for i in 1..LOG_TRIES {
        b.log_answered(Pushed::Retry);
        assert_eq!(b.log, LogState::Pending { tries: i });
        assert_eq!(b.unreported(), None, "try {i}: still held");
    }
    b.log_answered(Pushed::Retry);
    assert_eq!(b.log, LogState::Done(Pushed::Retry));
    assert_eq!(b.unreported(), Some(Completed), "let go after LOG_TRIES tries with no answer");
    b.log_answered(Pushed::Ok);
    assert_eq!(b.log, LogState::Done(Pushed::Retry), "an answer after the box gave up changes nothing");

    for answer in [Pushed::Ok, Pushed::Refused] {
        let mut b = started();
        b.answered(InProgress, 200);
        b.log_reported();
        b.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 3).unwrap();
        assert_eq!(b.unreported(), None);
        b.log_answered(Pushed::Retry);
        b.log_answered(answer);
        assert_eq!(b.log, LogState::Done(answer));
        assert_eq!(b.unreported(), Some(Completed), "{answer:?} lets the final state go");
    }
    let mut b = started();
    b.answered(InProgress, 200);
    b.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 3).unwrap();
    assert_eq!(b.unreported(), Some(Completed), "no log reported: nothing held");
    // A box stored before AM3-WP4 has no `pushes` or `log`, and reads as one with neither.
    let mut v = serde_json::to_value(started()).unwrap();
    let o = v.as_object_mut().unwrap();
    o.remove("pushes");
    o.remove("log");
    let old: TaskBox = serde_json::from_value(v).unwrap();
    assert_eq!((old.pushes.len(), old.log), (0, LogState::Unreported));
}

/// F146 (A3 step 8): a `graftyard-insights` check run on a task's ref reaches its box, which keeps each check on each
/// head once for the harness; the harness takes every waiting verdict in one read, and each one read becomes a
/// `graftyard/verdict` step of the session log. Other check runs, other refs, and a final task keep nothing.
#[test]
fn insights_verdicts_reach_the_running_harness_once_and_land_in_its_session_log() {
    use graftyard_git::taskbox::{VERDICT_TOOL, verdict_of};
    // As `check_run_json` renders it: `pull_requests` is `[]` and `head_branch` null, so only `external_id` names the ref.
    let payload = |name: &str, ext: &str, sha: &str| {
        serde_json::json!({ "action": "created", "check_run": {
            "name": name, "head_sha": sha, "external_id": ext, "pull_requests": [],
            "check_suite": { "head_branch": null, "pull_requests": [] },
            "output": { "title": "1 overlapping ref(s), worst conflict", "summary": "- refs/heads/claude/y: conflict" },
        }})
    };
    let work = format!("refs/heads/graftyard/{ID}/work");
    let (id, v) = verdict_of(&payload("graftyard/overlap", &work, "aa")).expect("the task's verdict");
    assert_eq!(id, SessionId::Run(RUN));
    assert_eq!((v.refname.as_str(), v.head_sha.as_str()), (work.as_str(), "aa"));
    for other in [
        payload("ci/build", &work, "aa"),
        payload("graftyard/overlap", "refs/heads/claude/y", "aa"),
        payload("graftyard/overlap", "", "aa"),
        serde_json::json!({ "action": "created", "check_run": { "name": "graftyard/overlap", "head_sha": "aa" } }),
    ] {
        assert_eq!(verdict_of(&other), None, "{other}");
    }
    let mut b = started();
    assert!(b.verdict(v.clone()));
    assert!(!b.verdict(v.clone()), "a redelivery of the same check on the same head is kept once");
    let (_, prov) = verdict_of(&payload("graftyard/provenance", &work, "aa")).unwrap();
    let (_, next) = verdict_of(&payload("graftyard/overlap", &work, "bb")).unwrap();
    assert!(b.verdict(prov.clone()) && b.verdict(next.clone()));
    assert_eq!(b.take_verdicts(7), [v.clone(), prov, next]);
    assert_eq!(b.take_verdicts(8), [], "read once");
    let steps = b.verdict_steps();
    assert_eq!(steps.len(), 3);
    assert_eq!((steps[0].at, steps[0].tool.as_deref()), (7, Some(VERDICT_TOOL)));
    assert!(steps[0].input.contains("graftyard/overlap") && steps[0].output.contains("conflict"));
    // A final task keeps nothing more.
    b.on(Input::Report { from: sb(1), event: TaskEvent::Finished }, 9).unwrap();
    assert!(!b.verdict(v));
    // A box stored before F146 reads as one with no verdicts.
    let mut old = serde_json::to_value(started()).unwrap();
    let o = old.as_object_mut().unwrap();
    o.remove("verdicts");
    o.remove("delivered");
    let old: TaskBox = serde_json::from_value(old).unwrap();
    assert!(old.verdicts.is_empty() && old.delivered.is_empty());
}

/// The host pause: the box follows the base's task after an issue delivery. A paused base stops the Sandbox, whose
/// later reports are late; a resumed base starts a new Sandbox from the base and owes the base `in_progress`; any other
/// base state, or a final box, moves nothing.
#[test]
fn the_box_follows_the_base_s_pause_and_resume() {
    use graftyard_git::task::TaskApiState::{InProgress, Queued, WaitingForUser};
    let base = |state| Input::Base { state };
    let mut b = started();
    b.on(pushed(sb(1), ObjectId([1; 20])), 10).unwrap();
    b.answered(InProgress, 200);
    assert_eq!(b.on(base(InProgress), 20), Ok(Act::Keep), "a writer's edit or reassignment moves nothing");
    assert_eq!(b.on(base(Queued), 20), Ok(Act::Keep), "only a paused box resumes");
    assert_eq!(b.on(base(WaitingForUser), 30), Ok(Act::Stop));
    assert!(matches!(b.task.state, TaskState::Paused { .. }));
    assert_eq!(b.unreported(), None, "the base set the pause itself");
    assert_eq!(b.on(pushed(sb(1), ObjectId([2; 20])), 40), Err(Report::Late { from: sb(1) }));
    assert_eq!(b.on(alarm(false, "v1"), HEARTBEAT.as_millis() as u64), Ok(Act::Keep), "a paused box starts nothing");
    assert_eq!(b.on(base(WaitingForUser), 50), Ok(Act::Keep), "a second edit changes nothing");
    // A resume waits queued for its alarm, which starts it once the org grants a slot.
    assert_eq!(b.on(base(Queued), 60), Ok(Act::Keep));
    assert!(b.start_due());
    assert_eq!(b.start("v2", 60), Ok(Act::Start { sandbox: sb(2), from: Resume::Base }));
    assert_eq!(b.task.state, TaskState::Running { sandbox: sb(2), last_push: None });
    assert_eq!(b.version.as_deref(), Some("v2"));
    assert_eq!(b.unreported(), Some(InProgress));
    // A final box follows nothing.
    let mut c = started();
    c.cancel();
    assert_eq!(c.on(base(WaitingForUser), 1), Ok(Act::Keep));
    assert_eq!(c.task.state, TaskState::Cancelled);
}

/// AM3-WP4 with the host pause: a paused and resumed task still gets exactly one log, pushed before its final PATCH.
/// A log the old Sandbox reported but the host had not pushed is dropped at the pause, since `decide` refuses the
/// session ref while the task is paused, and the resumed Sandbox's report is the one log; a log pushed before the
/// pause stays the one log, and the resumed Sandbox's report is refused.
#[test]
fn a_paused_and_resumed_task_gets_one_log_before_its_final_state() {
    use graftyard_git::session_log::Pushed;
    use graftyard_git::task::TaskApiState::{Completed, InProgress, Queued, WaitingForUser};
    use graftyard_git::taskbox::LogState;
    let base = |state| Input::Base { state };
    let finish = |b: &mut TaskBox, n| b.on(Input::Report { from: sb(n), event: TaskEvent::Finished }, 9);

    // Reported, its push unanswered, then paused: dropped; the resumed Sandbox's log is the one pushed.
    let mut b = started();
    b.answered(InProgress, 200);
    assert!(b.log_reported());
    b.log_answered(Pushed::Retry);
    assert_eq!(b.on(base(WaitingForUser), 10), Ok(Act::Stop));
    assert_eq!(b.log, LogState::Unreported, "nothing is pushed while paused");
    assert!(!b.log_due());
    assert_eq!(b.on(base(Queued), 20), Ok(Act::Keep));
    assert!(matches!(b.start("v1", 20), Ok(Act::Start { .. })));
    b.answered(InProgress, 200);
    assert!(b.log_reported(), "the resumed Sandbox's log is taken");
    assert_eq!(finish(&mut b, 2), Ok(Act::Stop));
    assert_eq!(b.unreported(), None, "the final state waits for the one log");
    b.log_answered(Pushed::Ok);
    assert_eq!(b.unreported(), Some(Completed));

    // Pushed before the pause: it stays the one log, and the resumed Sandbox cannot add another.
    let mut b = started();
    b.answered(InProgress, 200);
    b.log_reported();
    b.log_answered(Pushed::Ok);
    b.on(base(WaitingForUser), 10).unwrap();
    b.on(base(Queued), 20).unwrap();
    b.start("v1", 20).unwrap();
    b.answered(InProgress, 200);
    assert!(!b.log_reported(), "a second log is refused");
    finish(&mut b, 2).unwrap();
    assert_eq!(b.unreported(), Some(Completed));

    // No log before the pause: the resumed Sandbox's report holds the final state as for any task.
    let mut b = started();
    b.on(base(WaitingForUser), 10).unwrap();
    b.on(base(Queued), 20).unwrap();
    b.start("v1", 20).unwrap();
    b.answered(InProgress, 200);
    b.log_reported();
    finish(&mut b, 2).unwrap();
    assert_eq!(b.unreported(), None);
}

/// F156: a delivery is answered once its box is stored, and the start runs after. A `cancelled` delivery that reached
/// the object before its `created` one is final: the box is stored `Cancelled`, owes the base nothing, and no start or
/// alarm starts a Sandbox. A cancel that lands while a start launches leaves the box final, and the container that
/// start began stops.
#[test]
fn a_cancel_before_or_during_the_first_start_is_final() {
    // Before: the cancel came first.
    let mut b = TaskBox::queued(task(), true, 0);
    assert_eq!(b.task.state, TaskState::Cancelled);
    assert!(!b.start_due(), "a cancelled box owes no start");
    assert_eq!(b.start("v1", 0), Err(StepErr::Final));
    assert_eq!(b.generation, 0, "no Sandbox was ever named");
    assert_eq!(b.on(alarm(false, "v1"), HEARTBEAT.as_millis() as u64), Ok(Act::Keep));
    assert_eq!(b.after_start(false), Act::Keep);
    assert_eq!(b.unreported(), None, "the cancel endpoint set the state");
    // A created delivery with no cancel before it: queued until its alarm's start.
    let mut q = TaskBox::queued(task(), false, 0);
    assert!(q.start_due());
    assert_eq!(q.on(alarm(false, "v1"), 0), Ok(Act::Keep), "the heartbeat itself starts nothing");
    // During: the start named its Sandbox, and the cancel landed across the launch's awaits.
    assert_eq!(q.start("v1", 0), Ok(Act::Start { sandbox: sb(1), from: Resume::Base }));
    assert!(!q.start_due());
    assert_eq!(q.cancel(), Act::Stop);
    assert_eq!(q.after_start(true), Act::Stop, "the container that start began stops");
    assert_eq!(q.after_start(false), Act::Keep);
    assert_eq!(q.on(alarm(true, "v1"), 10), Ok(Act::Stop), "a later alarm stops one still running");
    assert_eq!(q.on(alarm(false, "v1"), 20), Ok(Act::Keep), "and starts none");
    assert_eq!(q.on(pushed(sb(1), ObjectId([3; 20])), 30), Err(Report::Refused(StepErr::Final)));
    // A start not cancelled keeps its container.
    let mut r = TaskBox::queued(task(), false, 0);
    r.start("v1", 0).unwrap();
    assert_eq!(r.after_start(true), Act::Keep);
}

/// F156: a start that cannot gather its inputs does not leave a delivery answered 202 queued forever: after
/// `START_TRIES` failed tries the task fails, and the base is owed `failed`. One that started counts no more.
#[test]
fn a_first_start_that_keeps_failing_fails_the_task_and_tells_the_base() {
    use graftyard_git::task::TaskApiState::Failed;
    use graftyard_git::taskbox::START_TRIES;
    let mut b = TaskBox::queued(task(), false, 0);
    for _ in 1..START_TRIES {
        b.unstarted("graftyard-workspace installation: 503");
        assert!(b.start_due(), "still queued before the last try");
    }
    b.unstarted("graftyard-workspace installation: 503");
    assert!(matches!(b.task.state, TaskState::Failed { .. }), "{:?}", b.task.state);
    assert!(!b.start_due());
    assert_eq!(b.unreported(), Some(Failed));
    let mut s = TaskBox::queued(task(), false, 0);
    s.start("v1", 0).unwrap();
    s.unstarted("late");
    assert_eq!(s.start_tries, 0);
    // A box paused before its first start waits for it again on resume, rather than starting without its inputs.
    use graftyard_git::task::TaskApiState::{Queued, WaitingForUser};
    let base = |state| Input::Base { state };
    let mut p = TaskBox::queued(task(), false, 0);
    assert_eq!(p.on(base(WaitingForUser), 0), Ok(Act::Stop));
    assert_eq!(p.on(base(Queued), 10), Ok(Act::Keep));
    assert!(p.start_due());
}

/// F164: a cancel that lands while the alarm runs a first start arms the object's alarm for now, and the running
/// alarm's own re-arm at its end must not move that alarm to `HEARTBEAT`. The object's one alarm is modelled as the
/// host keeps it: inside the handler the runtime reads none armed until one is set since the handler began.
#[test]
fn a_cancel_inside_the_heartbeat_stops_the_box_at_the_cancels_alarm_not_a_heartbeat_later() {
    let beat = HEARTBEAT.as_millis() as u64;
    let set = |armed: &mut Option<u64>, now: u64, after: std::time::Duration| {
        if arms(*armed, now, after) {
            *armed = Some(now + after.as_millis() as u64);
        }
    };
    // The alarm at t = 1,000 starts the first Sandbox; the handler reads no alarm armed.
    let mut b = TaskBox::queued(task(), false, 0);
    let mut armed: Option<u64> = None;
    assert_eq!(b.start("v1", 1_000), Ok(Act::Start { sandbox: sb(1), from: Resume::Base }));
    let stale = b.clone();
    // The cancel lands at 1,300, across the launch's awaits, and arms the alarm for now.
    assert_eq!(b.cancel(), Act::Stop);
    set(&mut armed, 1_300, std::time::Duration::ZERO);
    // The handler ends at 3,000 on the box it loaded before the cancel, still running, and re-arms its heartbeat.
    assert!(!stale.task.state.is_final());
    set(&mut armed, 3_000, HEARTBEAT);
    assert_eq!(armed, Some(1_300), "the heartbeat moved the cancel's alarm later");
    // That alarm runs as soon as the handler ends and stops the Sandbox.
    assert_eq!(b.on(alarm(true, "v1"), 3_001), Ok(Act::Stop));
    // An alarm armed later than the one asked for moves earlier: a cancel in a fetch while a heartbeat is armed.
    assert!(arms(Some(10_000 + beat), 10_000 + 5_000, std::time::Duration::ZERO));
    // With none armed, or a later one, the heartbeat arms itself; an earlier or equal one stays.
    assert!(arms(None, 3_000, HEARTBEAT));
    assert!(arms(Some(3_000 + beat + 1), 3_000, HEARTBEAT));
    assert!(!arms(Some(3_000 + beat), 3_000, HEARTBEAT));
    assert!(!arms(Some(2_999), 3_000, HEARTBEAT));
}

/// F299: an alarm whose pointer read timed out (`Pointer::Unread`) holds nothing, so its next alarm comes within
/// `POINTER_TTL`, not a `HEARTBEAT` later, and a pin it missed still holds the box within one `HEARTBEAT` plus
/// `POINTER_TTL` of reaching the front (F191). LF-19 r2's second box: its alarm 11 s after the pin read a front that
/// answered past the read deadline, and the next one ran a full `HEARTBEAT` later, so it held at 42.2 s.
#[test]
fn a_timed_out_pointer_read_re_arms_within_pointer_ttl_and_the_missed_pin_holds_inside_f191s_bound() {
    use graftyard_git::taskbox::next_alarm;
    use graftyard_release::view::POINTER_TTL_MS;
    let (beat, ttl) = (HEARTBEAT.as_millis() as u64, POINTER_TTL_MS);
    let unread = Input::Alarm { running: true, version: "n1".into(), pointer: Pointer::Unread, slot: true };
    let mut b = TaskBox::new(task());
    b.start("n1", 0).unwrap();
    // The pin to N reaches the front at 1,000. The alarm at 12,000 reads nothing in time: no hold, the Sandbox runs.
    let pin_at = 1_000;
    assert_eq!(b.on(unread.clone(), 12_000), Ok(Act::Renew));
    assert_eq!(b.hold, None, "a timed-out read holds nothing");
    // The handler re-arms the object's one alarm; inside it the runtime reads none armed.
    let after = next_alarm(&Pointer::Unread, 12_000, 12_000);
    assert!(arms(None, 12_000, after));
    let next = 12_000 + after.as_millis() as u64;
    assert!(next <= 12_000 + ttl, "the next alarm lands within POINTER_TTL of the timed-out read, at {next}");
    // That alarm reads the pin and holds the box, inside one HEARTBEAT plus POINTER_TTL of the pin.
    assert_eq!(b.on(pinned(true, "n1", "n"), next), Ok(Act::Stop));
    assert_eq!(b.hold, Some(("n".into(), next)));
    assert!(next - pin_at <= beat + ttl, "held {} ms after the pin", next - pin_at);
    // A read that answered, with a pin or without one, keeps the HEARTBEAT.
    assert_eq!(next_alarm(&Pointer::To("n".into()), 12_000, 12_000), HEARTBEAT);
    assert_eq!(next_alarm(&Pointer::Clear, 12_000, 13_000), HEARTBEAT);
}

/// F299's stretch, found hosted in fh5 (`tests/am3/results/fork-hosted-plan.md`, "Results, row `fh5`"): the box read a
/// 2,840 ms pointer inside a 27,955 ms alarm (the Sandbox start, then `open_task`'s token mints), and a `POINTER_TTL`
/// counted from the alarm's end came 10.6 s after the read. The re-arm counts from the read: an alarm from 0 to 25 s
/// whose read timed out at 2 s arms its next alarm due by 7 s, which has passed, so at once; one that ends 1 s after
/// its read still waits the rest of `POINTER_TTL`. A pin the slow alarm missed then holds the box within F191's bound.
#[test]
fn a_long_alarm_re_arms_within_pointer_ttl_of_its_timed_out_read_not_of_its_end() {
    use graftyard_git::taskbox::next_alarm;
    use graftyard_release::view::POINTER_TTL_MS;
    let (beat, ttl) = (HEARTBEAT.as_millis() as u64, POINTER_TTL_MS);
    let (read_at, end) = (2_000, 25_000);
    let after = next_alarm(&Pointer::Unread, read_at, end);
    assert!(arms(None, end, after));
    // Due by read time + POINTER_TTL: that time passed while the alarm ran, so the next one is due as the handler
    // returns. One alarm runs at a time per object [doc, Durable Objects Alarms, `alarm`], so none can run earlier.
    assert_eq!(after.as_millis(), 0, "read time + POINTER_TTL is already past at the alarm's end");
    let due = end;
    // A short alarm: the read at 2,000 and the end at 3,000 leave POINTER_TTL less the 1,000 ms since the read.
    let short = next_alarm(&Pointer::Unread, 2_000, 3_000);
    assert_eq!(3_000 + short.as_millis() as u64, 2_000 + ttl);
    // fh5's numbers: the alarm from 0 ran 27,955 ms and its read ended at 2,840 ms.
    assert_eq!(next_alarm(&Pointer::Unread, 2_840, 27_955).as_millis(), 0);
    // An answered read keeps the HEARTBEAT from the alarm's end, however long the alarm ran.
    assert_eq!(next_alarm(&Pointer::Clear, read_at, end), HEARTBEAT);
    // The pin reached the front at 1,000, before the slow read; the next alarm reads it and holds the box.
    let pin_at = 1_000;
    let mut b = TaskBox::new(task());
    b.start("n1", 0).unwrap();
    let unread = Input::Alarm { running: true, version: "n1".into(), pointer: Pointer::Unread, slot: true };
    assert_eq!(b.on(unread, read_at), Ok(Act::Renew));
    assert_eq!(b.on(pinned(true, "n1", "n"), due), Ok(Act::Stop));
    assert!(due - pin_at <= beat + ttl, "held {} ms after the pin", due - pin_at);
}

// ---- AM3-WP6: the test gate and the org's slots

/// A receive-pack request whose first command asks for `caps`.
fn push_request(cmds: &[(&str, ObjectId)], caps: &str) -> Vec<u8> {
    let mut b = Vec::new();
    for (i, (r, id)) in cmds.iter().enumerate() {
        let caps = if i == 0 { format!("\0{caps}") } else { String::new() };
        pkt::line(&mut b, &format!("{} {} {r}{caps}", "1".repeat(40), id.hex()));
    }
    pkt::flush(&mut b);
    b.extend_from_slice(b"PACK....");
    b
}

fn tested(from: SandboxId, commit: ObjectId, ok: bool) -> Input {
    let t = graftyard_git::testgate::Tested { commit, ok, exit: if ok { 0 } else { 1 } };
    Input::Report { from, event: TaskEvent::Tested(t) }
}

/// A started box whose base names a test command.
fn gated() -> TaskBox {
    let mut b = TaskBox::new(task());
    b.test_read(Some("test: cargo test -q\n"));
    assert_eq!(b.test.as_deref(), Some("cargo test -q"));
    b.start("v1", 0).unwrap();
    b
}

/// The test file's parse: one command on the `test:` line, plain or quoted; no file or no key is no gate; anything
/// else is refused with a reason naming the file.
#[test]
fn the_test_file_names_one_command_on_one_line() {
    use graftyard_git::testgate::{TEST_FILE, raw_url, test_command};
    // Read through `raw-content` at the base's default branch.
    assert_eq!(
        raw_url("ghes.example.com", &task().base),
        "https://ghes.example.com/acme/app/raw/HEAD/.github/agents/graftyard.yml"
    );
    let ok = |t: &str| test_command(t).unwrap().map(String::from);
    assert_eq!(ok("test: cargo test -q\n"), Some("cargo test -q".into()));
    assert_eq!(ok("# agents\nmodel: x\n\ntest:   make check   # the suite\nother: 1\n"), Some("make check".into()));
    assert_eq!(ok("---\ntest: 'npm test -- --grep \"a: b\"'\n"), Some("npm test -- --grep \"a: b\"".into()));
    assert_eq!(ok("test: 'it''s'\n"), Some("it's".into()));
    assert_eq!(ok("test: 'make check' # the suite\n"), Some("make check".into()));
    assert_eq!(ok("test: \"go test ./... # all\" # comment\n"), Some("go test ./... # all".into()));
    assert_eq!(ok("test: \"say \\\"hi\\\" \\\\ bye\"\n"), Some("say \"hi\" \\ bye".into()));
    assert_eq!(ok("\u{feff}test: x\r\n"), Some("x".into()));
    assert_eq!(ok("model: x\n  test: indented is not top level\n"), None, "no top-level test: key is no gate");
    assert_eq!(ok(""), None);
    for bad in [
        "test:\n",
        "test: ''\n",
        "test: |\n  cargo test\n",
        "test: >\n  cargo test\n",
        "test:\n  - cargo test\n",
        "test: [cargo, test]\n",
        "test: {run: x}\n",
        "test: cargo\n  test\n",
        "test: a\ntest: b\n",
        "test: 'open\n",
        "test: \"open\n",
        "test: \"a\" b\n",
        "test: \"a\"#b\n",
        "test: 'a' 'b'\n",
        "test: \"\\n\"\n",
        "test: a: b\n",
        "test: ~\n",
        "test: null\n",
        "test: &anchor x\n",
        "test: *alias\n",
        "test: !!str x\n",
        "test:x\n",
    ] {
        let why = test_command(bad).expect_err(bad);
        assert!(why.starts_with(&format!("{TEST_FILE}: ")), "{bad:?}: {why}");
    }
    // The box: a command is kept, no file or no key is no gate, a bad file fails the task with the reason.
    let mut b = TaskBox::new(task());
    b.test_read(None);
    assert_eq!(b.test, None);
    b.test_read(Some("lint: x\n"));
    assert_eq!(b.test, None);
    b.test_read(Some("test: |\n  x\n"));
    match &b.task.state {
        TaskState::Failed { reason } => assert!(reason.starts_with(TEST_FILE), "{reason}"),
        s => panic!("{s:?}"),
    }
}

/// The new report kind `{"tested": {...}}` decodes as `TaskEvent::Tested`, last in the enum, so earlier reports and a
/// box stored before AM3-WP6 decode as they did.
#[test]
fn a_tested_report_decodes_and_an_old_box_still_does() {
    let h = ObjectId([0xab; 20]);
    let v = serde_json::json!({ "tested": { "commit": h.hex(), "ok": true, "exit": 0 } });
    let ev: TaskEvent = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(ev, TaskEvent::Tested(graftyard_git::testgate::Tested { commit: h, ok: true, exit: 0 }));
    assert_eq!(serde_json::to_value(&ev).unwrap(), v);
    let bad = serde_json::json!({ "tested": { "commit": "zz", "ok": true, "exit": 0 } });
    assert!(serde_json::from_value::<TaskEvent>(bad).is_err());
    assert_eq!(serde_json::from_value::<TaskEvent>(serde_json::json!("Finished")).unwrap(), TaskEvent::Finished);
    let mut v = serde_json::to_value(gated()).unwrap();
    let o = v.as_object_mut().unwrap();
    for k in ["test", "passed", "slot"] {
        assert!(o.remove(k).is_some(), "{k}");
    }
    let old: TaskBox = serde_json::from_value(v).unwrap();
    assert_eq!((old.test, old.passed.len(), old.slot), (None, 0, false));
}

/// The push gate: with a test command, a push of a commit the current Sandbox has not reported passing is refused
/// with a report-status git prints, one passing commit is let through, a failing report then a fixed commit goes
/// through on the fix, a deletion needs no test, every ref of a push is checked, and a report from an old Sandbox
/// counts for nothing. With no test command nothing is gated.
#[test]
fn a_push_goes_through_only_with_a_passing_report_from_the_current_sandbox() {
    let (h1, h2, h3) = (ObjectId([1; 20]), ObjectId([2; 20]), ObjectId([3; 20]));
    let work = format!("refs/heads/graftyard/{ID}/work");
    let other = format!("refs/heads/graftyard/{ID}/other");
    let caps = "report-status side-band-64k agent=git/2.56.0";
    let mut b = gated();

    // Untested: refused, every ref `ng`, the reason naming the commit; nothing acked.
    let req = push_request(&[(&work, h1)], caps);
    let u = b.test_gate(&req, false).unwrap_err();
    assert_eq!((u.status, u.untested.clone()), (200, vec![(work.clone(), h1)]));
    assert!(u.text.contains(&h1.hex()) && u.text.contains("tests have not passed"), "{}", u.text);
    let body = String::from_utf8_lossy(&u.body);
    assert!(body.contains(&format!("ng {work} graft-controller: tests have not passed on {}", h1.hex())), "{body}");
    assert!(body.contains("unpack ok"), "{body}");
    assert!(acked_pushes(&req, &u.body, &run_refs(&SessionId::Run(RUN)).unwrap()).is_empty());

    // A failing report does not open it; a passing one on the fixed commit opens that commit only.
    b.on(tested(sb(1), h1, false), 10).unwrap();
    assert!(b.test_gate(&req, false).is_err(), "a failed run is no pass");
    b.on(tested(sb(1), h2, true), 20).unwrap();
    assert!(b.test_gate(&req, false).is_err(), "h1 still failed");
    assert_eq!(b.test_gate(&push_request(&[(&work, h2)], caps), false), Ok(()));
    // A later failing report on a passed commit takes the pass back.
    b.on(tested(sb(1), h2, false), 21).unwrap();
    assert!(b.test_gate(&push_request(&[(&work, h2)], caps), false).is_err());
    b.on(tested(sb(1), h2, true), 22).unwrap();

    // Every ref of a push is checked: one untested ref refuses the whole push, and the passing ref's line says why.
    let two = push_request(&[(&work, h2), (&other, h3)], caps);
    let u = b.test_gate(&two, false).unwrap_err();
    assert_eq!(u.untested, vec![(other.clone(), h3)]);
    let body = String::from_utf8_lossy(&u.body);
    assert!(body.contains(&format!("ng {work} graft-controller: another ref's commit")), "{body}");
    // A deletion needs no test, alone or beside a passing ref.
    assert_eq!(b.test_gate(&push_request(&[(&other, ObjectId::ZERO)], caps), false), Ok(()));
    assert_eq!(b.test_gate(&push_request(&[(&work, h2), (&other, ObjectId::ZERO)], caps), false), Ok(()));
    // Without report-status, or unparsed: 403 with the reason as text.
    let u = b.test_gate(&push_request(&[(&work, h3)], "agent=x"), false).unwrap_err();
    assert_eq!(u.status, 403);
    assert!(String::from_utf8_lossy(&u.body).contains("tests have not passed on"));
    assert_eq!(b.test_gate(b"zz", false).unwrap_err().status, 403);
    // A gzip-encoded request is read through its encoding.
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut gz, &push_request(&[(&work, h2)], caps)).unwrap();
    assert_eq!(b.test_gate(&gz.finish().unwrap(), true), Ok(()));

    // An old Sandbox's report is late and counts for nothing; a new Sandbox starts with no passes.
    b.on(alarm(false, "v1"), 30).unwrap();
    assert!(b.passed.is_empty(), "the new Sandbox has passed nothing");
    assert_eq!(b.on(tested(sb(1), h3, true), 40), Err(Report::Late { from: sb(1) }));
    assert!(b.test_gate(&push_request(&[(&work, h3)], caps), false).is_err());
    assert!(b.test_gate(&push_request(&[(&work, h2)], caps), false).is_err(), "sb1's pass does not carry over");
    b.on(tested(sb(2), h3, true), 50).unwrap();
    assert_eq!(b.test_gate(&push_request(&[(&work, h3)], caps), false), Ok(()));

    // At most PASSED_MAX passes are kept, the oldest dropped first.
    use graftyard_git::taskbox::PASSED_MAX;
    for i in 0..PASSED_MAX as u8 {
        b.on(tested(sb(2), ObjectId([100 + i; 20]), true), 60).unwrap();
    }
    assert_eq!(b.passed.len(), PASSED_MAX);
    assert!(!b.passed.contains(&h3));

    // No test command: no gate, whatever was reported.
    let plain = started();
    assert_eq!(plain.test_gate(&push_request(&[(&work, h1)], caps), false), Ok(()));
    assert_eq!(plain.test_gate(b"zz", false), Ok(()), "no gate reads nothing");
}

/// The org's slots: the box asks while queued, renews while it runs, and releases once final, paused, or held; a held
/// box's release waits for a granted slot.
#[test]
fn the_box_asks_renews_and_releases_its_org_slot() {
    use graftyard_git::task::TaskApiState::{Queued, WaitingForUser};
    use graftyard_git::taskbox::SlotOp;
    let mut b = TaskBox::queued(task(), false, 0);
    assert_eq!(b.slot_op(), Some(SlotOp::Ask));
    b.start("v1", 0).unwrap();
    b.slot = true;
    assert_eq!(b.slot_op(), Some(SlotOp::Renew));
    assert_eq!(b.on(Input::Base { state: WaitingForUser }, 5), Ok(Act::Stop));
    assert_eq!(b.slot_op(), Some(SlotOp::Release), "a paused box gives its slot up");
    b.slot = false;
    assert_eq!(b.slot_op(), None, "and owes nothing once released");
    b.on(Input::Base { state: Queued }, 6).unwrap();
    assert_eq!(b.slot_op(), Some(SlotOp::Ask), "a resumed box asks again");
    // Held: released; the alarm that would release the hold asks first, and stays held without a slot.
    b.start("n1", 10).unwrap();
    b.slot = true;
    let held = |slot| Input::Alarm { running: false, version: "n1".into(), pointer: Pointer::Clear, slot };
    assert_eq!(b.on(pinned(true, "n1", "n"), 20), Ok(Act::Stop));
    assert_eq!(b.slot_op(), Some(SlotOp::Release));
    assert!(!b.releases_hold("n1", &Pointer::To("n".into())), "still held: no ask");
    assert!(!b.releases_hold("n1", &Pointer::Unread), "a failed read releases nothing");
    assert!(b.releases_hold("n1", &Pointer::Clear));
    assert_eq!(b.on(held(false), 30), Ok(Act::Keep), "no slot: still held");
    assert!(b.hold.is_some());
    assert_eq!(b.on(held(true), 40), Ok(Act::Start { sandbox: sb(3), from: Resume::Base }));
    assert_eq!(b.hold, None);
    // Final: released.
    b.cancel();
    assert_eq!(b.slot_op(), Some(SlotOp::Release));
    assert!(!b.releases_hold("n1", &Pointer::Clear));
}

/// LF-19's "3 tasks for an org capped at 2": the third waits, a release lets it in, an expired lease frees its slot,
/// a renewal keeps one, orgs do not share slots, no cap is no limit, and the line is first come, first served.
#[test]
fn an_org_capped_at_two_runs_two_tasks_and_the_third_waits() {
    use graftyard_git::orgslots::{LEASE_TTL, OrgSlots, Slot, org_cap};
    let ttl = LEASE_TTL.as_millis() as u64;
    let hb = HEARTBEAT.as_millis() as u64;
    let mut acme = OrgSlots::default();
    assert_eq!(acme.ask("t1", Some(2), 0), Slot::Granted);
    assert_eq!(acme.ask("t2", Some(2), 1), Slot::Granted);
    assert_eq!(acme.ask("t3", Some(2), 2), Slot::Wait { ahead: 0 });
    assert_eq!(acme.ask("t4", Some(2), 3), Slot::Wait { ahead: 1 });
    assert_eq!(acme.ask("t3", Some(2), hb), Slot::Wait { ahead: 0 }, "asking again changes nothing");
    assert_eq!(acme.ask("t1", Some(2), hb), Slot::Granted, "a holder keeps its slot on a renewing ask");
    assert_eq!(acme.held.len(), 2);
    // A later ask never overtakes an earlier one: t4 asks first after t2's release, and still waits for t3.
    acme.release("t2");
    assert_eq!(acme.ask("t4", Some(2), hb + 1), Slot::Wait { ahead: 1 });
    assert_eq!(acme.ask("t3", Some(2), hb + 2), Slot::Granted);
    assert_eq!(acme.ask("t4", Some(2), hb + 3), Slot::Wait { ahead: 0 });
    // A renewal keeps a lease past LEASE_TTL; a lease not renewed expires and frees its slot.
    for k in 1..=4 {
        acme.renew("t3", hb + 2 + k * hb);
    }
    assert_eq!(acme.ask("t4", Some(2), hb + 2 + 4 * hb), Slot::Granted, "t1 stopped renewing and expired");
    assert!(acme.held.iter().any(|(t, _)| &**t == "t3"), "t3 renewed and kept its lease");
    assert!(!acme.held.iter().any(|(t, _)| &**t == "t1"));
    // A lease just inside LEASE_TTL is kept; one at LEASE_TTL is gone.
    let mut l = OrgSlots::default();
    l.ask("a", Some(1), 0);
    assert_eq!(l.ask("b", Some(1), ttl - 1), Slot::Wait { ahead: 0 });
    assert_eq!(l.ask("b", Some(1), ttl), Slot::Granted);
    // A waiter that stops asking loses its place.
    let mut w = OrgSlots::default();
    w.ask("a", Some(1), 0);
    w.ask("b", Some(1), 1);
    w.ask("c", Some(1), 2);
    w.renew("a", ttl);
    assert_eq!(w.ask("c", Some(1), ttl + 1), Slot::Wait { ahead: 0 }, "b never asked again");
    // A renewal takes a lost lease back even over the cap, so the next ask sees it counted.
    let mut r = OrgSlots::default();
    r.ask("x", Some(1), 0);
    r.renew("y", 1);
    assert_eq!(r.held.len(), 2);
    assert_eq!(r.ask("z", Some(1), 2), Slot::Wait { ahead: 0 });
    // Releasing a waiter drops its place.
    r.release("z");
    assert!(r.waiting.is_empty());
    // Orgs are separate ledgers, and no cap is no limit.
    let mut other = OrgSlots::default();
    assert_eq!(other.ask("t9", Some(2), 0), Slot::Granted);
    let mut free = OrgSlots::default();
    for i in 0..50 {
        assert_eq!(free.ask(&format!("u{i}"), None, i), Slot::Granted);
    }
    // ORG_CONCURRENCY: the org's own entry, without case, else default, else none.
    let cfg = r#"{"default": 4, "Acme": 2}"#;
    assert_eq!(org_cap(Some(cfg), "acme"), Ok(Some(2)));
    assert_eq!(org_cap(Some(cfg), "globex"), Ok(Some(4)));
    assert_eq!(org_cap(Some(r#"{"acme": 2}"#), "globex"), Ok(None));
    assert_eq!(org_cap(None, "acme"), Ok(None));
    for bad in [r#"{"acme": 0}"#, r#"{"acme": "2"}"#, "[2]", "x"] {
        assert!(org_cap(Some(bad), "acme").is_err(), "{bad}");
    }
}

/// F319, the lead's ruling (b): a fork-mode box starts no Sandbox until its workspace token is minted. A 503 with
/// `retry-after` waits that long and counts no try, so a fork still forming (F305, fh7) never gets a Sandbox that
/// pushes to the base; two 503s then a 201 start exactly one Sandbox, after the 201. Still 503 at `TOKEN_WAIT` from the
/// store, the task fails with the base's reason; any other answer is a failed try as before (F156).
#[test]
fn a_fork_mode_box_starts_its_first_sandbox_only_after_its_workspace_token_is_minted() {
    use graftyard_git::taskbox::{FirstStart, START_TRIES, TOKEN_WAIT, TokenAnswer};
    use std::time::Duration;
    let forming = "the workspace fork is still forming (…); retry";
    let unready = || TokenAnswer::of(503, Some("5"), forming);
    assert_eq!(unready(), TokenAnswer::Unready { retry_after: Duration::from_secs(5), why: forming.into() });
    // The two 503s, then the 201, as the box's alarms would meet them: stored at t = 1,000.
    let mut b = TaskBox::queued(task(), false, 1_000);
    let mut started = Vec::new();
    for (now, answer) in [(1_200, unready()), (6_300, unready()), (11_400, TokenAnswer::of(201, None, ""))] {
        match b.first_start("v1", answer, now).unwrap() {
            FirstStart::Started(act) => started.push((now, act)),
            FirstStart::Wait(after) => {
                assert_eq!(after, Duration::from_secs(5), "the next alarm comes at retry-after, not a HEARTBEAT");
                assert!(b.start_due(), "still queued");
                assert_eq!(b.generation, 0, "no Sandbox named before the 201");
                assert_eq!(b.start_tries, 0, "a forming fork's 503 is no failed try");
            }
            FirstStart::NotStarted => panic!("{now}: {:?}", b.task.state),
        }
    }
    assert_eq!(
        started,
        vec![(11_400, Act::Start { sandbox: sb(1), from: Resume::Base })],
        "one Sandbox, after the 201"
    );
    assert_eq!(b.generation, 1);
    assert_eq!(b.first_start("v1", unready(), 12_000), Err(StepErr::NotNow), "a started box owes no first start");
    // Still 503 past TOKEN_WAIT from the store: the task fails with the base's reason, and no Sandbox ever started.
    let wait = TOKEN_WAIT.as_millis() as u64;
    let mut late = TaskBox::queued(task(), false, 1_000);
    assert_eq!(late.first_start("v1", unready(), 1_000 + wait - 1), Ok(FirstStart::Wait(Duration::from_secs(5))));
    assert_eq!(late.first_start("v1", unready(), 1_000 + wait), Ok(FirstStart::NotStarted));
    match &late.task.state {
        TaskState::Failed { reason } => assert!(reason.contains(forming) && reason.contains("120 s"), "{reason}"),
        s => panic!("{s:?}"),
    }
    assert_eq!(late.generation, 0);
    assert_eq!(late.unreported(), Some(graftyard_git::task::TaskApiState::Failed));
    assert_eq!(late.first_start("v1", TokenAnswer::Granted, 1_000 + wait + 1), Err(StepErr::Final));
    // A 503 with no retry-after, or any other refusal, is one failed try of the start (F156), not a wait.
    assert!(matches!(TokenAnswer::of(503, None, "x"), TokenAnswer::Failed(_)));
    assert!(matches!(TokenAnswer::of(503, Some("soon"), "x"), TokenAnswer::Failed(_)));
    let mut refused = TaskBox::queued(task(), false, 0);
    for i in 1..=START_TRIES {
        assert_eq!(
            refused.first_start("v1", TokenAnswer::of(422, None, "no task"), i as u64),
            Ok(FirstStart::NotStarted)
        );
    }
    assert!(matches!(refused.task.state, TaskState::Failed { .. }), "{:?}", refused.task.state);
    assert_eq!(refused.generation, 0);
    // A box stored before F319 has no store time: it counts TOKEN_WAIT from its first unready answer.
    let mut old = TaskBox::new(task());
    assert_eq!(old.first_start("v1", unready(), 50_000), Ok(FirstStart::Wait(Duration::from_secs(5))));
    assert_eq!(old.first_start("v1", unready(), 50_000 + wait - 1), Ok(FirstStart::Wait(Duration::from_secs(5))));
    assert_eq!(old.first_start("v1", unready(), 50_000 + wait), Ok(FirstStart::NotStarted));
}
