//! The controller's per-task Durable Object, `TaskBox`, as pure rules (`design/AGENT-LAYER.md`, Shape, "Controller";
//! `build/BUILD-PLAN.md`, AM3-WP1, LM-3's "a Sandbox killed mid-task resumes"; DECISIONS "`controller-taskbox`"). A
//! `TaskBox` holds one `Task`, its one container (the Sandbox), and one alarm. `graft-controller`'s Workers host keeps
//! the box in the object's storage and runs `TaskBox::on` for every report and alarm, so these rules are the whole of what
//! the object decides.
//!
//! - **One Sandbox.** A Durable Object has one container, so a task never holds two Sandboxes. A restart destroys the
//!   container before it starts the next under a new `SandboxId`, `<task>-<generation>` (`TaskBox::restart`).
//! - **Late reports.** Every report from the Sandbox (a push the router saw acked, an exit, a model response's usage)
//!   names the `SandboxId` the router's props carry. While the task is not final, one that names any other is refused,
//!   counted in `late`, and logged by the host (`Report::Late`), and moves nothing. A final task refuses every report
//!   as `Final`, uncounted.
//! - **Acked pushes.** `last_push` moves only on the host's `ok` for a ref in the task's refs, read from the
//!   receive-pack response the router forwards back (`acked_pushes`), never from the Sandbox's word.
//! - **The alarm.** Every `HEARTBEAT` the alarm checks the container: running, it renews the inactivity timeout, so
//!   the 6-hour stop never comes from the platform's own idle rule (OPEN-QUESTIONS A10); stopped, it restarts the task
//!   from its last acked push (`TaskEvent::Lost`). A box that has heard nothing from its Sandbox for `SILENT_MAX` also
//!   restarts it.
//! - **The version.** Which version an object runs is Cloudflare's assignment for the deployment, fixed until the
//!   next deployment, and no caller's override changes it [doc, https://developers.cloudflare.com/workers/
//!   versions-and-deployments/gradual-deployments/with-durable-objects/]. So a `ControllerPointer`, which deploys
//!   nothing, leaves a box on N+1. A box remembers the version that started its Sandbox, and an alarm on another
//!   version restarts it there, so a deployment moves a running task's code at its next alarm.
//! - **The hold.** Each alarm also carries the `ControllerPointer` a caught-up `graft-agents-front` view holds, never
//!   its `CONTROLLER_DEFAULT`, so a roll's ordinary split holds nothing. A pointer to another version than the box
//!   runs holds the box: its Sandbox is destroyed and every report and outbound request is late. The first alarm with
//!   no such pointer (the object now runs the pointer's version, after the agents `graft-ops` deploys it, or the
//!   pointer is gone) releases it and starts the next Sandbox from the last acked push. An alarm that could not read a
//!   caught-up view (`Pointer::Unread`) changes no hold, so a failed read neither holds a box nor releases one; its
//!   next alarm comes within `POINTER_TTL` of that read rather than a `HEARTBEAT` later (`next_alarm`, F299). A box
//!   held for `HOLD_MAX` fails its task (DECISIONS "`controller-taskbox`", Versions).
//! - **The base's task.** The base's `AgentTask` follows the box: after each change the host sends `PATCH
//!   .../tasks/{id}` with the state `TaskState::api` gives, under `graftyard-agent`'s token, until the base answered it
//!   (`TaskBox::unreported`, `TaskBox::answered`; OPEN-QUESTIONS A59). `Cancelled` is never sent: only the cancel
//!   endpoint sets it, and it is what started the box's own cancel.
//! - **The host pause.** The base pauses and resumes a task itself (`decisions/DECISIONS.md`, "`host-pause`"): a
//!   non-writer's title or body edit sets it `waiting_for_user`, and a writer's reassignment to the controller's bot
//!   queues it again. On `issues.edited` and `issues.assigned` for the task's issue the host reads the base's task and
//!   hands its state to the box (`Input::Base`), which follows it with no permission check of its own: a pause stops
//!   the Sandbox, and a resume queues the task, whose next alarm starts a new Sandbox from the base, on the snapshot
//!   the base moved, once its org grants a slot.
//! - **The session log.** The harness reports its log once, before its last report (`crate::session_log`). From then
//!   until the host's push of it is answered (`TaskBox::log_answered`), `unreported` withholds a final state, because
//!   `decide` takes the session ref only while the base reads the task live; a push with no answer is tried again at
//!   each alarm, at most `LOG_TRIES` times in all (AM3-WP4). A host pause drops a log not yet pushed, so a paused and
//!   resumed task gets its one log from the resumed Sandbox; a log pushed before the pause stays the task's one log.
//! - **The test gate.** A task whose base names a test command (`crate::testgate`, read once at the first start into
//!   `test`) pushes only commits its current Sandbox reported passing (`TaskEvent::Tested`, kept in `passed`, at most
//!   `PASSED_MAX`, cleared for each new Sandbox): `test_gate` refuses any other receive-pack before it is forwarded.
//!   This is a gate against broken output, not a security boundary: the Sandbox reports its own test runs and can lie
//!   about them, and CI with `AgentGate` on the pushed head stays the boundary.
//! - **The org's slots.** Every Sandbox start that follows no running one waits for a slot of its org
//!   (`crate::orgslots`): a queued box, first started or resumed after a pause, starts at an alarm only once the
//!   host's ask was granted, and a held box's release (`releases_hold`) only then too; a refused ask leaves it as it
//!   was until the next alarm. `slot_op` says what the box owes its org's ledger at each alarm: a renewal while it
//!   runs, a release once it is final, paused, or held.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::agent::RefPattern;
use crate::controller::{Resume, SandboxId, StepErr, Task, TaskEvent, TaskState};
use crate::issues::IssueNumber;
use crate::pkt::{Pkt, Reader};
use crate::refs::ObjectId;
use crate::session_log::{LOG_TRIES, Pushed};
use crate::task::TaskApiState;

/// How often the alarm checks the container [guess]. Well inside a Sandbox's 6-hour inactivity stop, and short enough
/// that a lost Sandbox restarts within the 2-minute loss bound plus one push interval.
pub const HEARTBEAT: Duration = Duration::from_secs(30);
/// How long a running Sandbox may send nothing before the box restarts it as lost [guess]: the controller's own
/// scripted pushes and every model response report, so silence this long is a hung harness.
pub const SILENT_MAX: Duration = Duration::from_secs(10 * 60);
/// How long a box waits on a held version before it fails its task [guess]: an hour is past a `ControllerRoll`'s
/// abort on a healthy deploy API, and a task that waits longer has outlived `TASK_WALL` anyway.
pub const HOLD_MAX: Duration = Duration::from_secs(60 * 60);
/// How many tries the host makes at a task's lease and draft before the task goes on without them [guess]: the start
/// and two alarms.
pub const OPEN_TRIES: u8 = 3;
/// How many tries the host makes at what a new box's first start needs before the task fails [guess]: the intake's
/// alarm and two heartbeats, about a minute.
pub const START_TRIES: u8 = 3;
/// How long after the task's store a fork-mode box's first start keeps waiting on a workspace token the base answers
/// 503 with `retry-after` (F319, the lead's ruling): a workspace fork still forming answers so (F305), for 16.7 s in
/// fh6 and 16.3 s in fh7.
pub const TOKEN_WAIT: Duration = Duration::from_secs(120);
/// The branch the task's draft pull request opens from, under the task's prefix; the harness pushes its work there.
pub fn work_branch(id: &graftyard_identity::SessionId) -> String {
    format!("{}{}/work", crate::task::RUN_PREFIX, id.text())
}
/// The most acked heads a box keeps for its session log's `pushes` [guess]: a 60-minute task pushing every 15 s
/// makes 240.
pub const PUSHES_MAX: usize = 1_024;
/// How many passing commits a box keeps for its current Sandbox [guess]: a harness reports each commit just before it
/// pushes it, so only the last few matter.
pub const PASSED_MAX: usize = 16;

/// Whether the host sets the object's one alarm to `after` from `now` (ms), given the alarm already armed (ms), if
/// any. An alarm is never moved later (F164): a `cancelled` delivery that lands while the alarm runs arms one for now,
/// and the running alarm's own `HEARTBEAT` must not push that stop back 30 s. Inside the alarm handler the runtime
/// reads no alarm armed unless one was set since the handler started [doc, Durable Objects Storage API, `getAlarm`],
/// so the heartbeat's own re-arm still happens.
pub fn arms(armed: Option<u64>, now: u64, after: Duration) -> bool {
    armed.is_none_or(|a| a > now + after.as_millis() as u64)
}

/// How long from `now` (ms), when the alarm arms, a live box's next alarm runs after one that read `pointer` at
/// `read_at` (ms) (F299). A read that answered waits one `HEARTBEAT`. A read that did not (`Pointer::Unread`: the front
/// past the box's read deadline, or a view not caught up) tries again `POINTER_TTL` after the read itself, at once if
/// the rest of the alarm already took that long, so a pin the box missed holds it within one `HEARTBEAT` plus
/// `POINTER_TTL` of reaching the front (F191's bound), however long the alarm ran. LF-19 r2's second box missed a pin by
/// a 2.8 s front answer and held 42.2 s after it committed; fh5's box read 2,840 ms inside a 27,955 ms alarm, and a
/// `POINTER_TTL` counted from the alarm's end came 10.6 s after the read.
pub fn next_alarm(pointer: &Pointer, read_at: u64, now: u64) -> Duration {
    match pointer {
        Pointer::Unread => {
            Duration::from_millis((read_at + graftyard_release::view::POINTER_TTL_MS).saturating_sub(now))
        }
        Pointer::Clear | Pointer::To(_) => HEARTBEAT,
    }
}

/// The task's durable state in its object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskBox {
    pub task: Task,
    /// How many Sandboxes the task has started; the current one is `<task>-<generation>`.
    pub generation: u32,
    /// The `graft-controller` version that started the current Sandbox.
    pub version: Option<String>,
    /// When the current Sandbox last reported, in ms.
    pub heard: u64,
    /// Reports refused because they named a Sandbox the task no longer holds, or came while it was held.
    pub late: u64,
    /// The pointer's version this box is held for, and since when (ms).
    pub hold: Option<(String, u64)>,
    /// The state the base last answered for the task: `Queued` as created, then each `PATCH` it answered. A box stored
    /// before A59 reads `None` and sends its state once.
    #[serde(default)]
    pub base: Option<TaskApiState>,
    /// The heads the host saw acked, in order, at most `PUSHES_MAX`: the session log's `pushes`.
    #[serde(default)]
    pub pushes: Vec<ObjectId>,
    /// The session log's push.
    #[serde(default)]
    pub log: LogState,
    /// The model tokens of every inference response the router forwarded for this task.
    #[serde(default)]
    pub model: crate::outbound::ModelUsage,
    /// Whether the host holds the task's Shared lease (A3 step 6).
    #[serde(default)]
    pub leased: bool,
    /// The task's draft pull request (A3 step 6), once the host opened it.
    #[serde(default)]
    pub draft: Option<IssueNumber>,
    /// How many tries at the lease and the draft failed, at most `OPEN_TRIES`.
    #[serde(default)]
    pub open_tries: u8,
    /// How many tries at the first start's inputs failed, at most `START_TRIES` (F156).
    #[serde(default)]
    pub start_tries: u8,
    /// The base's test command, read at the first start (`crate::testgate`); `None` is no test gate. Every Sandbox of
    /// the task gets this one as `GRAFTYARD_TEST`.
    #[serde(default)]
    pub test: Option<Box<str>>,
    /// The commits the current Sandbox reported passing the test command, oldest first, at most `PASSED_MAX`.
    #[serde(default)]
    pub passed: Vec<ObjectId>,
    /// Whether its org's ledger may hold an entry for the box (`crate::orgslots`), a lease or a place in line: set by
    /// an ask or a renewal, cleared by a release.
    #[serde(default)]
    pub slot: bool,
    /// `graftyard-insights` verdicts on the task's heads the harness has not read yet, oldest first, at most
    /// `VERDICTS_MAX` (F146): `GET https://controller.graftyard.internal/verdicts` takes them.
    #[serde(default)]
    pub verdicts: Vec<Verdict>,
    /// The verdicts the harness read, with when (ms), at most `DELIVERED_MAX`: the host adds each to the session log
    /// as a step, so the log records what reached the harness whatever the harness reports.
    #[serde(default)]
    pub delivered: Vec<(u64, Verdict)>,
    /// When the host stored the box (ms), from which `TOKEN_WAIT` counts (F319). A box stored before F319 reads `None`
    /// and counts from its first unready token.
    #[serde(default)]
    pub stored: Option<u64>,
}

/// The base's answer to the workspace token a fork-mode box asks before its first Sandbox (F319).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TokenAnswer {
    /// 201: the token was minted.
    Granted,
    /// 503 with `retry-after`: the workspace fork is still forming (F305). `why` is the base's message.
    Unready { retry_after: Duration, why: String },
    /// Any other answer, with why: a failed try of the first start, as a failed read of its other inputs is.
    Failed(String),
}

impl TokenAnswer {
    /// The base's answer to `POST .../access_tokens`: its status, its `retry-after` header, and its `message`. Only a
    /// 503 that names a whole number of seconds to wait is `Unready`; a 503 with none is a failed try like any other.
    pub fn of(status: u16, retry_after: Option<&str>, message: &str) -> TokenAnswer {
        match (status, retry_after.and_then(|s| s.trim().parse::<u64>().ok())) {
            (201, _) => TokenAnswer::Granted,
            (503, Some(s)) => TokenAnswer::Unready { retry_after: Duration::from_secs(s), why: message.into() },
            (code, _) => TokenAnswer::Failed(format!("graftyard-workspace token: {code} {message}")),
        }
    }
}

/// What a fork-mode box's first start did with its workspace token's answer (`TaskBox::first_start`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstStart {
    /// The token was minted, and the first Sandbox starts.
    Started(Act),
    /// No Sandbox: the host arms the next alarm this long from now, and no try is counted.
    Wait(Duration),
    /// No Sandbox: one failed try was counted (`unstarted`), or the task failed.
    NotStarted,
}

/// The most read verdicts a box keeps for the session log [guess: two checks for each of 128 pushes].
pub const DELIVERED_MAX: usize = 256;

/// The most unread verdicts a box keeps [guess]: one per check per push, and a harness that reads them between steps
/// never comes near it. Past it the oldest is dropped.
pub const VERDICTS_MAX: usize = 32;

/// The session log step's `tool` for a verdict the harness read.
pub const VERDICT_TOOL: &str = "graftyard/verdict";

/// One `graftyard/overlap` or `graftyard/provenance` check run on a task's head (F146; `design/AGENT-LAYER.md`, A3 step
/// 8), as a `check_run` delivery to `graftyard-agent` carries it. Its title and summary are the check run's output,
/// which `crate::insights::output` already escaped and labeled untrusted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub name: String,
    pub head_sha: String,
    pub refname: String,
    pub title: String,
    pub summary: String,
}

/// The task a `check_run` delivery is about and its verdict: only `graftyard-insights`' two checks, on a ref under
/// `RUN_PREFIX`, which `external_id` names because the payload's `pull_requests` is `[]` and `check_suite.head_branch`
/// is null. `None` for any other delivery.
pub fn verdict_of(payload: &serde_json::Value) -> Option<(graftyard_identity::SessionId, Verdict)> {
    let c = &payload["check_run"];
    let name = c["name"].as_str()?;
    if ![crate::insights::CHECK_OVERLAP, crate::insights::CHECK_PROVENANCE].contains(&name) {
        return None;
    }
    let refname = c["external_id"].as_str()?;
    let session = refname.strip_prefix(crate::task::RUN_PREFIX)?.split('/').next()?;
    let id = graftyard_identity::SessionId::parse(session, None)?;
    if !matches!(id, graftyard_identity::SessionId::Run(_)) {
        return None;
    }
    let text = |k: &str| c["output"][k].as_str().unwrap_or("").to_owned();
    let v = Verdict {
        name: name.to_owned(),
        head_sha: c["head_sha"].as_str()?.to_owned(),
        refname: refname.to_owned(),
        title: text("title"),
        summary: text("summary"),
    };
    Some((id, v))
}

/// What a box owes its org's slot ledger (`crate::orgslots`) at an alarm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotOp {
    /// Queued: ask before the next start.
    Ask,
    /// A Sandbox runs: renew the lease.
    Renew,
    /// Final, paused, or held: give the slot up.
    Release,
}

/// The test gate's refusal of a receive-pack (`TaskBox::test_gate`), as the host answers it instead of forwarding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Untested {
    /// The `(ref, new id)` commands whose commit the current Sandbox has not reported passing; empty when the command
    /// list did not parse.
    pub untested: Vec<(String, ObjectId)>,
    /// The reason, which the host logs and git prints.
    pub text: String,
    /// 200 with `body` a receive-pack result whose every ref is `ng` with the reason, or 403 with `body` the text for
    /// a request that asked for no report-status or did not parse.
    pub status: u16,
    pub body: Vec<u8>,
}

/// Where a task's session log is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogState {
    /// The harness has not reported one.
    #[default]
    Unreported,
    /// Reported and stored; `tries` pushes so far got no answer.
    Pending { tries: u8 },
    /// Answered: pushed, refused, or `Retry` when `LOG_TRIES` pushes got no answer.
    Done(Pushed),
}

/// One input to the box.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Input {
    /// A report from a Sandbox, by the `SandboxId` the router's props carried.
    Report { from: SandboxId, event: TaskEvent },
    /// The alarm: whether the container runs, the version this object runs now, `graft-agents-front`'s
    /// `ControllerPointer`, and whether the org granted the box a slot at this alarm (`alarm_slot`), which only a held
    /// box's release reads.
    Alarm { running: bool, version: String, pointer: Pointer, slot: bool },
    /// The base's task, read after an `issues.edited` or `issues.assigned` delivery for its issue: its `state`.
    Base { state: TaskApiState },
}

/// The `ControllerPointer` as the alarm read it from `graft-agents-front`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pointer {
    /// No caught-up view answered (a failed read, or a view that is a prefix of the history): a held box stays held, so
    /// one failed read never restarts a box on the version a swap-back left; any other box goes on as with `Clear`.
    Unread,
    /// A caught-up view holds no `ControllerPointer`.
    Clear,
    /// A caught-up view's `Pointers.controller`.
    To(String),
}

/// What the host does after an input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Act {
    /// Nothing but store the box.
    Keep,
    /// Renew the container's inactivity timeout.
    Renew,
    /// Destroy the container if it runs, then start a new one under `sandbox`, from `from`.
    Start { sandbox: SandboxId, from: Resume },
    /// Destroy the container: the task is final, or held for another version.
    Stop,
}

/// Why a report moved nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Report {
    /// It named `from`, which is not the task's Sandbox: the host logs it and `late` counts it.
    Late { from: SandboxId },
    /// The task refused the event (`Task::step`).
    Refused(StepErr),
}

impl TaskBox {
    pub fn new(task: Task) -> TaskBox {
        TaskBox {
            task,
            generation: 0,
            version: None,
            heard: 0,
            late: 0,
            hold: None,
            base: Some(TaskApiState::Queued),
            pushes: Vec::new(),
            log: LogState::Unreported,
            model: Default::default(),
            leased: false,
            draft: None,
            open_tries: 0,
            start_tries: 0,
            test: None,
            passed: Vec::new(),
            slot: false,
            verdicts: Vec::new(),
            delivered: Vec::new(),
            stored: None,
        }
    }

    /// A `created` delivery's box as the host first stores it at `now` (ms), before any Sandbox (F156). A `cancelled`
    /// delivery that reached the object first left `cancelled_first`, and that cancel is final: the box is stored
    /// `Cancelled` and never starts. Otherwise it is queued until its alarm's first start (`start_due`).
    pub fn queued(task: Task, cancelled_first: bool, now: u64) -> TaskBox {
        let mut b = TaskBox::new(task);
        b.stored = Some(now);
        if cancelled_first {
            b.cancel();
        }
        b
    }

    /// Whether the box owes a start: queued, before its first Sandbox or after a pause. The host starts it at an alarm
    /// once its org granted a slot; the first start also reads what the task needs (F156).
    pub fn start_due(&self) -> bool {
        self.task.state == TaskState::Queued
    }

    /// What the box owes its org's slot ledger now (`SlotOp`), or `None`: a queued box asks before its start, a
    /// running one renews, and a final, paused, or held one releases the slot it holds.
    pub fn slot_op(&self) -> Option<SlotOp> {
        match self.task.state {
            TaskState::Queued => Some(SlotOp::Ask),
            TaskState::Running { .. } if self.hold.is_none() => Some(SlotOp::Renew),
            _ => self.slot.then_some(SlotOp::Release),
        }
    }

    /// Whether an alarm on `version` that read `pointer` would release the box's hold, so the host asks its org for a
    /// slot first and hands the answer to `on` as `Input::Alarm`'s `slot`.
    pub fn releases_hold(&self, version: &str, pointer: &Pointer) -> bool {
        self.hold.is_some() && !self.task.state.is_final() && self.held_for(version, pointer).is_none()
    }

    /// The version an alarm on `version` that read `pointer` holds the box for, if any.
    fn held_for(&self, version: &str, pointer: &Pointer) -> Option<String> {
        match pointer {
            Pointer::To(p) => (p != version).then(|| p.clone()),
            Pointer::Unread => self.hold.as_ref().map(|h| h.0.clone()).filter(|p| p != version),
            Pointer::Clear => None,
        }
    }

    /// A new Sandbox's id. Its test reports start from none: an earlier Sandbox's passing commits do not count.
    fn next_id(&mut self) -> SandboxId {
        self.generation += 1;
        self.passed.clear();
        SandboxId(format!("{}-{}", self.task.id.text(), self.generation).into())
    }

    /// The host read `crate::testgate::TEST_FILE` from the base's default branch before the first start: its text, or
    /// `None` with no such file. The command it names is the task's for good; no command is no gate; a file that names
    /// none the parse takes fails the task with the reason, which names the file.
    pub fn test_read(&mut self, text: Option<&str>) {
        match text.map(crate::testgate::test_command).transpose() {
            Ok(cmd) => self.test = cmd.flatten(),
            Err(reason) => {
                let _ = self.task.step(TaskEvent::Failed { reason: reason.into() });
            }
        }
    }

    /// The current Sandbox ran the test command: a pass adds the commit to `passed` (dropping the oldest past
    /// `PASSED_MAX`), and a failure removes it, so the latest report on a commit is the one that counts.
    fn tested(&mut self, t: crate::testgate::Tested) {
        self.passed.retain(|c| *c != t.commit);
        if t.ok {
            if self.passed.len() >= PASSED_MAX {
                self.passed.remove(0);
            }
            self.passed.push(t.commit);
        }
    }

    /// The test gate on a receive-pack `request` (gzip-encoded when `gzip`) from the current Sandbox, which the host
    /// admitted and the router allowed: with no test command every push passes; otherwise every command's new id must
    /// be a commit the current Sandbox reported passing, and a ref deletion needs no test. One untested commit refuses
    /// the whole push, which is not forwarded.
    ///
    /// This gate is against broken output, not a security boundary: the Sandbox reports its own test runs and can lie
    /// about them. CI with `AgentGate` on the pushed head stays the boundary.
    pub fn test_gate(&self, request: &[u8], gzip: bool) -> Result<(), Untested> {
        if self.test.is_none() {
            return Ok(());
        }
        let plain = unzipped(request, gzip);
        let Some(commands) = plain.as_deref().and_then(commands) else {
            let text = "the receive-pack request could not be parsed for the test gate".to_owned();
            let body = format!("refused: {text}\n").into_bytes();
            return Err(Untested { untested: vec![], body, text, status: 403 });
        };
        let untested: Vec<(String, ObjectId)> =
            commands.iter().filter(|(_, new)| *new != ObjectId::ZERO && !self.passed.contains(new)).cloned().collect();
        if untested.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = untested.iter().map(|(r, id)| format!("{} ({r})", id.hex())).collect();
        let text = format!(
            "tests have not passed on {} in this Sandbox: run the repository's test command and report it before \
             pushing",
            list.join(", ")
        );
        let caps = plain.as_deref().and_then(first_caps).unwrap_or_default();
        let has = |c: &str| caps.split(' ').any(|x| x == c);
        if !has("report-status") && !has("report-status-v2") {
            return Err(Untested { untested, body: format!("refused: {text}\n").into_bytes(), text, status: 403 });
        }
        let mut status = Vec::new();
        crate::pkt::line(&mut status, "unpack ok");
        for (name, new) in &commands {
            let why = match untested.iter().find(|(r, _)| r == name) {
                Some(_) => format!("tests have not passed on {}", new.hex()),
                None => "another ref's commit has not passed its tests".to_owned(),
            };
            crate::pkt::line(&mut status, &format!("ng {name} graft-controller: {why}"));
        }
        crate::pkt::flush(&mut status);
        let band = if has("side-band-64k") {
            Some(crate::pkt::Band::Large)
        } else {
            has("side-band").then_some(crate::pkt::Band::Small)
        };
        let body = match band {
            Some(b) => {
                let mut out = Vec::new();
                crate::pkt::sideband(&mut out, b, 2, format!("graft-controller: {text}\n").as_bytes());
                crate::pkt::sideband(&mut out, b, 1, &status);
                crate::pkt::flush(&mut out);
                out
            }
            None => status,
        };
        Err(Untested { untested, text, status: 200, body })
    }

    fn current(&self) -> Option<&SandboxId> {
        match &self.task.state {
            TaskState::Running { sandbox, .. } => Some(sandbox),
            _ => None,
        }
    }

    /// Starts a queued task's first Sandbox on `version`.
    pub fn start(&mut self, version: &str, now: u64) -> Result<Act, StepErr> {
        let mut next = self.clone();
        let sandbox = next.next_id();
        next.task.step(TaskEvent::Started { sandbox: sandbox.clone() })?;
        next.version = Some(version.into());
        next.heard = now;
        *self = next;
        Ok(Act::Start { sandbox, from: Resume::Base })
    }

    /// A fork-mode box's first start, given the base's answer to its workspace token (F319): the Sandbox starts only on
    /// a minted token, so no Sandbox runs while the workspace fork still forms and pushes to the base (fh7). An
    /// `Unready` answer within `TOKEN_WAIT` of the store waits its `retry_after` and counts no try; past it the task
    /// fails with the base's reason. Any other answer is one failed try (`unstarted`).
    pub fn first_start(&mut self, version: &str, token: TokenAnswer, now: u64) -> Result<FirstStart, StepErr> {
        if self.task.state.is_final() {
            return Err(StepErr::Final);
        }
        if !self.start_due() {
            return Err(StepErr::NotNow);
        }
        match token {
            TokenAnswer::Granted => self.start(version, now).map(FirstStart::Started),
            TokenAnswer::Unready { retry_after, why } => {
                let since = *self.stored.get_or_insert(now);
                if now.saturating_sub(since) < TOKEN_WAIT.as_millis() as u64 {
                    return Ok(FirstStart::Wait(retry_after));
                }
                let reason = format!(
                    "the controller could not start the task: the workspace token answered 503 for {} s: {why}",
                    TOKEN_WAIT.as_secs()
                );
                self.task.step(TaskEvent::Failed { reason: reason.into() })?;
                Ok(FirstStart::NotStarted)
            }
            TokenAnswer::Failed(why) => {
                self.unstarted(&why);
                Ok(FirstStart::NotStarted)
            }
        }
    }

    /// Restarts a running task's Sandbox on `version`, from its last acked push.
    fn restart(&mut self, version: &str, now: u64) -> Act {
        let Some(lost) = self.current().cloned() else { return Act::Keep };
        let sandbox = self.next_id();
        self.task.step(TaskEvent::Lost { lost, sandbox: sandbox.clone() }).expect("a running task takes its own loss");
        self.version = Some(version.into());
        self.heard = now;
        Act::Start { sandbox, from: self.task.resume().expect("running") }
    }

    /// Whether traffic from `from` at `now` is the current Sandbox's: its outbound requests and its reports alike. A
    /// final task refuses all of it as `Final`, uncounted; otherwise a Sandbox the task does not hold, or any while
    /// the box is held, is `Late` and counted. Admitted traffic counts as the Sandbox's activity.
    pub fn admit(&mut self, from: &SandboxId, now: u64) -> Result<(), Report> {
        if self.task.state.is_final() {
            return Err(Report::Refused(StepErr::Final));
        }
        if self.hold.is_some() || self.current() != Some(from) {
            self.late += 1;
            return Err(Report::Late { from: from.clone() });
        }
        self.heard = now;
        Ok(())
    }

    /// What the host does once a start's launch returned, with `running` the container's state (F156): the object takes
    /// other requests across the launch's awaits, so a cancel that landed meanwhile left the box final, and the
    /// container that start began stops.
    pub fn after_start(&self, running: bool) -> Act {
        if running && self.task.state.is_final() { Act::Stop } else { Act::Keep }
    }

    /// The host could not gather what a queued box's first start needs (`graftyard-workspace`'s installation): one
    /// more failed try. At `START_TRIES` the task ends `Failed { reason }`, which `unreported` then owes the base, so a
    /// delivery answered 202 never leaves its task queued (F156). A box that started, or is final, changes nothing.
    pub fn unstarted(&mut self, why: &str) {
        if !self.start_due() || self.generation > 0 {
            return;
        }
        self.start_tries = self.start_tries.saturating_add(1);
        if self.start_tries >= START_TRIES {
            let reason = format!("the controller could not start the task: {why}");
            self.task.step(TaskEvent::Failed { reason: reason.into() }).expect("a queued task fails");
        }
    }

    /// The first-party delivery's `cancelled`: the task ends `Cancelled` and its Sandbox stops. A final task changes
    /// nothing, and its container is stopped anyway.
    pub fn cancel(&mut self) -> Act {
        let _ = self.task.step(TaskEvent::Cancelled);
        self.hold = None;
        Act::Stop
    }

    /// The state the base's task should read and has not answered: `TaskState::api`'s, unless the base already
    /// answered it or the task is `Cancelled`. A final state waits while the session log's push is unanswered.
    pub fn unreported(&self) -> Option<TaskApiState> {
        let s = self.task.state.api().filter(|s| self.base != Some(*s))?;
        (!(s.is_final() && self.log_due())).then_some(s)
    }

    /// The harness reported its session log: `true` for the first report, which the host stores and pushes; `false`
    /// for any later one, which the host refuses, since the session ref is created once.
    pub fn log_reported(&mut self) -> bool {
        if self.log != LogState::Unreported {
            return false;
        }
        self.log = LogState::Pending { tries: 0 };
        true
    }

    /// Whether the host still owes the session log's push.
    pub fn log_due(&self) -> bool {
        matches!(self.log, LogState::Pending { .. })
    }

    /// The host's push of the session log was answered `p`: a push or a refusal ends it, and a push with no answer is
    /// tried again until `LOG_TRIES` have had none.
    pub fn log_answered(&mut self, p: Pushed) {
        let LogState::Pending { tries } = self.log else { return };
        self.log = match p {
            Pushed::Retry if tries + 1 < LOG_TRIES => LogState::Pending { tries: tries + 1 },
            p => LogState::Done(p),
        };
    }

    /// The base answered the `PATCH` for `state` with `status`. A 2xx took it. A 4xx refused it for good, as for a task
    /// the base already reads final, or a paused task its App may not resume (`crate::task::decide`, `UpdateTask`), so
    /// the box does not send it again. A 5xx, like no answer, leaves it for the next alarm.
    pub fn answered(&mut self, state: TaskApiState, status: u16) {
        if status < 500 {
            self.base = Some(state);
        }
    }

    /// The host could not mint the token for what the box owes the base: the state `Some(state)`'s `PATCH`, or the
    /// session log's push for `None`. The base answered the token request `status`. A 4xx is a refusal for good, as
    /// for a task the base no longer reads live (a cancelled one, F145), so it settles the debt as a 4xx from the base
    /// itself would. Anything else is no answer: the state stays owed, and the log's push counts one try with none.
    pub fn unminted(&mut self, owed: Option<TaskApiState>, status: u16) {
        let refused = (400..500).contains(&status);
        match owed {
            Some(state) => self.answered(state, if refused { status } else { 503 }),
            None => self.log_answered(if refused { Pushed::Refused } else { Pushed::Retry }),
        }
    }

    /// A verdict on one of the task's heads arrived: kept for the running harness, unless the task is final or the same
    /// check on the same head is already waiting. `false` when it was not kept.
    pub fn verdict(&mut self, v: Verdict) -> bool {
        if self.task.state.is_final() || self.verdicts.iter().any(|w| w.name == v.name && w.head_sha == v.head_sha) {
            return false;
        }
        if self.verdicts.len() == VERDICTS_MAX {
            self.verdicts.remove(0);
        }
        self.verdicts.push(v);
        true
    }

    /// The harness reads its verdicts at `now` (ms): every one waiting, and none after. Each is kept as delivered for
    /// the session log.
    pub fn take_verdicts(&mut self, now: u64) -> Vec<Verdict> {
        let out = std::mem::take(&mut self.verdicts);
        let room = DELIVERED_MAX.saturating_sub(self.delivered.len());
        self.delivered.extend(out.iter().take(room).map(|v| (now, v.clone())));
        out
    }

    /// The session log's steps for the verdicts the harness read: one `Tool` step each, `tool` `graftyard/verdict`,
    /// its input the check and head and its output the check run's title and summary.
    pub fn verdict_steps(&self) -> Vec<crate::session_log::Step> {
        self.delivered
            .iter()
            .map(|(at, v)| crate::session_log::Step {
                at: *at,
                kind: crate::session_log::StepKind::Tool,
                tool: Some(VERDICT_TOOL.into()),
                input: format!("{} on {} at {}", v.name, v.refname, v.head_sha),
                output: format!("{}\n{}", v.title, v.summary),
                truncated: false,
            })
            .collect()
    }

    /// Whether the host should take the task's Shared lease or open its draft now (A3 step 6): a running task that
    /// lacks either, under `OPEN_TRIES` failed tries.
    pub fn open_due(&self) -> bool {
        (!self.leased || self.draft.is_none())
            && self.open_tries < OPEN_TRIES
            && matches!(self.task.state, TaskState::Running { .. })
    }

    /// The host's try at A3 step 6: whether the lease is held now, and the draft it opened, if any. A new draft makes
    /// the base owe the task's state again, so the next `PATCH` carries `pr_number`. A try that leaves either missing
    /// counts toward `OPEN_TRIES`; a task goes on without them after that.
    pub fn opened(&mut self, leased: bool, draft: Option<IssueNumber>) {
        self.leased |= leased;
        if let Some(n) = draft.filter(|_| self.draft.is_none()) {
            self.draft = Some(n);
            self.base = None;
        }
        if !self.leased || self.draft.is_none() {
            self.open_tries = self.open_tries.saturating_add(1);
        }
    }

    /// Takes one input at `now` (ms).
    pub fn on(&mut self, input: Input, now: u64) -> Result<Act, Report> {
        match input {
            Input::Report { from, event } => {
                self.admit(&from, now)?;
                let (head, tested) = match &event {
                    TaskEvent::Pushed { head } => (Some(*head), None),
                    TaskEvent::Tested(t) => (None, Some(*t)),
                    _ => (None, None),
                };
                self.task.step(event).map_err(Report::Refused)?;
                if let Some(h) = head
                    && self.pushes.len() < PUSHES_MAX
                {
                    self.pushes.push(h);
                }
                if let Some(t) = tested {
                    self.tested(t);
                }
                self.heard = now;
                Ok(if self.task.state.is_final() { Act::Stop } else { Act::Keep })
            }
            Input::Base { state } => {
                if self.task.state.is_final() {
                    return Ok(Act::Keep);
                }
                let paused = matches!(self.task.state, TaskState::Paused { .. });
                match state {
                    // Paused on the base: the box pauses and its Sandbox stops. The base already reads the state.
                    TaskApiState::WaitingForUser if !paused => {
                        self.task.step(TaskEvent::IssueEdited { by_writer: false }).expect("a live task pauses");
                        self.base = Some(TaskApiState::WaitingForUser);
                        // A log not yet pushed is dropped: `decide` refuses the session ref while the task is paused,
                        // and the resumed Sandbox reports the task's one log. A pushed one stays the task's log.
                        if self.log != LogState::Done(Pushed::Ok) {
                            self.log = LogState::Unreported;
                        }
                        self.hold = None;
                        Ok(Act::Stop)
                    }
                    // Resumed on the base (`TaskResumed`): queued again, and started by the next alarm once its org
                    // grants a slot (`start_due`), on a new Sandbox from the base, since the issue it works from is
                    // the base's new snapshot. A box paused before its first start reads what that start needs
                    // then (F156).
                    TaskApiState::Queued if paused => {
                        self.task.state = TaskState::Queued;
                        self.base = Some(TaskApiState::Queued);
                        Ok(Act::Keep)
                    }
                    _ => Ok(Act::Keep),
                }
            }
            Input::Alarm { running, version, pointer, slot } => {
                if self.task.state.is_final() {
                    return Ok(if running { Act::Stop } else { Act::Keep });
                }
                if self.current().is_none() {
                    return Ok(Act::Keep);
                }
                if let Some(to) = self.held_for(&version, &pointer) {
                    let since = self.hold.get_or_insert((to.clone(), now)).1;
                    if now.saturating_sub(since) >= HOLD_MAX.as_millis() as u64 {
                        let reason = format!("held {} min for graft-controller {to}", HOLD_MAX.as_secs() / 60);
                        self.task.step(TaskEvent::Failed { reason: reason.into() }).expect("running");
                        self.hold = None;
                        return Ok(Act::Stop);
                    }
                    return Ok(if running { Act::Stop } else { Act::Keep });
                }
                // A held box's next Sandbox waits for a slot of its org, which it gave up at the hold.
                if self.hold.is_some() && !slot {
                    return Ok(if running { Act::Stop } else { Act::Keep });
                }
                let silent = now.saturating_sub(self.heard) >= SILENT_MAX.as_millis() as u64;
                if self.hold.take().is_some() || !running || silent || self.version.as_deref() != Some(&version) {
                    return Ok(self.restart(&version, now));
                }
                Ok(Act::Renew)
            }
        }
    }
}

/// What the host answers traffic `admit` refused, and the line it logs: 403 for a Sandbox's outbound request or report
/// that is late (counted in `late`), logged with the task, the Sandbox and the count so far; 409 unlogged for a final
/// task's. LM-3's kill row reads these lines and `late` to show every late report refused, counted, and logged.
pub fn refused(b: &TaskBox, r: &Report) -> (u16, Option<String>) {
    match r {
        Report::Late { from } => (
            403,
            Some(format!(
                "graft-controller: task {} refused late traffic from {} ({} late)",
                b.task.id.text(),
                from.0,
                b.late
            )),
        ),
        Report::Refused(_) => (409, None),
    }
}

/// The new tips the host acknowledged in a receive-pack response, for refs in `refs`: each `ok <ref>` line of the
/// report-status, in or out of side-band 1, paired with the new id the request's command list gave that ref. An
/// `unpack` other than `ok`, an `ng` line, a delete, or a ref outside `refs` yields nothing for that ref; a response
/// that does not parse yields none at all.
pub fn acked_pushes(request: &[u8], response: &[u8], refs: &RefPattern) -> Vec<(String, ObjectId)> {
    let Some(commands) = commands(request) else { return vec![] };
    let Some(lines) = report_lines(response) else { return vec![] };
    if lines.first().map(String::as_str) != Some("unpack ok") {
        return vec![];
    }
    lines
        .iter()
        .filter_map(|l| l.strip_prefix("ok "))
        .filter(|name| refs.matches(name.as_bytes()))
        .filter_map(|name| {
            commands.iter().find(|(n, _)| n == name).and_then(|(n, id)| Some((n.clone(), id.non_zero()?)))
        })
        .collect()
}

/// The request's bytes, gunzipped when `gzip`; `None` when they do not inflate.
fn unzipped(body: &[u8], gzip: bool) -> Option<Vec<u8>> {
    if !gzip {
        return Some(body.to_vec());
    }
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(body), &mut out).ok()?;
    Some(out)
}

/// The capabilities after the NUL of the request's first command, as one space-separated string.
fn first_caps(body: &[u8]) -> Option<String> {
    let mut r = Reader::new(body);
    loop {
        let line = r.next_pkt().ok()??.text()?;
        if line.starts_with(b"shallow ") {
            continue;
        }
        let caps = line.split(|&b| b == 0).nth(1)?;
        return Some(String::from_utf8_lossy(caps).into_owned());
    }
}

/// The request's `(ref, new id)` commands, up to the flush; `shallow` lines are skipped.
fn commands(body: &[u8]) -> Option<Vec<(String, ObjectId)>> {
    let mut r = Reader::new(body);
    let mut out = Vec::new();
    loop {
        let line = match r.next_pkt().ok()?? {
            Pkt::Flush => return Some(out),
            p @ Pkt::Data(_) => p.text()?,
            Pkt::Delim | Pkt::End => return None,
        };
        if line.starts_with(b"shallow ") {
            continue;
        }
        let cmd = line.split(|&b| b == 0).next()?;
        let mut parts = cmd.splitn(3, |&b| b == b' ');
        let (_old, new, name) = (parts.next()?, parts.next()?, parts.next()?);
        out.push((String::from_utf8(name.to_vec()).ok()?, ObjectId::parse_hex(new)?));
    }
}

/// The report-status lines of a response, from side-band 1 when the response is multiplexed.
fn report_lines(response: &[u8]) -> Option<Vec<String>> {
    let mut r = Reader::new(response);
    let mut inner = Vec::new();
    let mut plain = Vec::new();
    let mut banded = None;
    while let Some(p) = r.next_pkt().ok()? {
        let Pkt::Data(d) = p else { continue };
        let is_band = banded.unwrap_or_else(|| {
            let b = matches!(d.first(), Some(1..=3));
            banded = Some(b);
            b
        });
        if is_band {
            if d[0] == 1 {
                inner.extend_from_slice(&d[1..]);
            }
        } else {
            plain.push(String::from_utf8_lossy(p.text()?).into_owned());
        }
    }
    if banded != Some(true) {
        return Some(plain);
    }
    let mut r = Reader::new(&inner);
    let mut lines = Vec::new();
    while let Some(p) = r.next_pkt().ok()? {
        if let Some(t) = p.text() {
            lines.push(String::from_utf8_lossy(t).into_owned());
        }
    }
    Some(lines)
}

/// The draft's empty commit (A3 step 6): `parent`'s tree with `parent` as its one parent, by `who`, its message naming
/// the task's session page at `origin` (`https://<host>/<owner>/<repo>`), and the `git-receive-pack` request that
/// creates the task's work branch at it. The pack holds the commit alone; the tree and the parent are the base's.
pub fn draft_push(
    id: &graftyard_identity::SessionId,
    parent: ObjectId,
    tree: ObjectId,
    origin: &str,
    who: &crate::init::Signature<'_>,
) -> (ObjectId, Vec<u8>) {
    use sha1::{Digest, Sha1};
    let sig = format!("{} <{}> {} +0000", who.name, who.email, who.at.0 / 1000);
    let msg =
        format!("Graftyard task {}\n\nGraftyard-Session: {origin}/_graftyard/sessions/{}\n", id.text(), id.text());
    let commit = format!("tree {}\nparent {}\nauthor {sig}\ncommitter {sig}\n\n{msg}", tree.hex(), parent.hex());
    let commit_id = crate::init::object_id("commit", commit.as_bytes());
    let mut pack = b"PACK".to_vec();
    pack.extend_from_slice(&2u32.to_be_bytes());
    pack.extend_from_slice(&1u32.to_be_bytes());
    crate::init::entry(&mut pack, 1, commit.as_bytes());
    let trailer: [u8; 20] = Sha1::digest(&pack).into();
    pack.extend_from_slice(&trailer);
    let mut b = Vec::new();
    let cmd = format!(
        "{} {} {}\0report-status agent=graft-controller",
        ObjectId::ZERO.hex(),
        commit_id.hex(),
        work_branch(id)
    );
    crate::pkt::data(&mut b, cmd.as_bytes());
    crate::pkt::flush(&mut b);
    b.extend_from_slice(&pack);
    (commit_id, b)
}
