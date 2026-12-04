//! The Workers host of the controller's `TaskBox` (`graftyard_git::taskbox`; `design/AGENT-LAYER.md`, Shape,
//! "Controller"; DECISIONS "`controller-taskbox`"): one Durable Object per Graftyard-run task, named by the task's id,
//! on this script's one `durable_object`-policy container application. It keeps the box in storage under `box`, runs
//! the task's one Sandbox in `ctx.container`, and keeps one alarm every `HEARTBEAT`. Bindings beyond `worker.rs`'s:
//!
//! - `TASKBOX`, this class; `ctx.exports.Outbound`, the Sandbox's outbound router (`entry.mjs`).
//! - `AGENT_APP_ID` and `WORKSPACE_APP_ID`, variables, and `AGENT_APP_KEY` and `WORKSPACE_APP_KEY`, the Secrets Store
//!   bindings of the two Apps' PEM keys; `MODEL_KEY`, the Secrets Store binding of the model key.
//! - `AGENTS_FRONT`, the `fetch()` service binding to `graft-agents-front` with `props` `{"pointer": true}`, which only
//!   this binding can set: the alarm reads the `ControllerPointer` of its view there (`GET /_agents_front/pointer`).
//! - `ORGSLOTS`, the `OrgSlots` class (`orgslots.rs`), one object per org; `ORG_CONCURRENCY`, an optional variable,
//!   `{"default": n, "<org login>": n}`, the most tasks of one org whose Sandboxes run at once (none without it).
//!
//! What the object does:
//!
//! - **Start.** `POST /start` (from this script's own code, never the Internet) with the task, its outbound route,
//!   the harness's command, and `graftyard-agent`'s installation stores the box queued and answers 202 at once; the
//!   alarm it sets reads `graftyard-workspace`'s installation and starts the first Sandbox (`queued_start`, F156). The
//!   container starts with no Internet, this version's `sandbox` image, and the harness as its entrypoint, with
//!   `GRAFTYARD_SANDBOX`, `GRAFTYARD_START` (the commit to start from, empty for the base), and `GRAFTYARD_TEST` when
//!   the base names a test command; its HTTP and HTTPS go to `Outbound` with `{ task, sandbox }` as props.
//! - **The org's slots.** Each start that follows no running Sandbox (the first, and a resume after a pause or a hold)
//!   asks the org's `OrgSlots` first, and waits queued, retrying at each alarm, until it is granted; a running box
//!   renews its lease at each alarm and a final, paused, or held one releases it (`org_slot`).
//! - **The test gate.** The first start reads `.github/agents/graftyard.yml` from the base's default branch through
//!   the host's `raw-content` route under `graftyard-agent`'s token (`test_file`) and keeps its `test:` command. A
//!   receive-pack whose commits the current Sandbox has not reported passing (`{"tested": ...}` to `REPORT_HOST`) is
//!   refused here (`tb::TaskBox::test_gate`) and never forwarded.
//! - **Outbound.** `TaskBox::admit` refuses a Sandbox the task no longer holds (counted in `late`, logged).
//!   `graftyard_git::outbound` refuses or rewrites the request; the host attaches the credential, sends it with
//!   `redirect: "manual"`, and for a receive-pack reads the host's report (`acked_pushes`), so `last_push` moves only
//!   on the host's `ok`. The Sandbox's own reports (usage, finished, failed, tested) go to `REPORT_HOST`, which the
//!   router answers here and never forwards.
//! - **Verdicts (F146).** `POST /verdict` (from `worker.rs`'s `check_run` intake) keeps a `graftyard-insights` check
//!   run on the task's ref for the harness, which takes every one waiting with `GET
//!   https://controller.graftyard.internal/verdicts`, admitted like any report from the current Sandbox. Each one read
//!   is a `graftyard/verdict` step of the session log, so the log records what reached the harness.
//! - **Session log.** `POST https://controller.graftyard.internal/log` from the current Sandbox, once, before its last
//!   report: the host builds the `SessionLog` (`graftyard_git::session_log::build`, redacting the tokens this object
//!   minted and the model key), stores the receive-pack request under `log`, and pushes it to the push target's
//!   `refs/graftyard/sessions/<id>` under the `graftyard-workspace` token, never through the router, which refuses
//!   receive-pack outside the task's branches. A push with no answer is sent again before each `report_base`, and the
//!   box holds the final `PATCH` until it is answered (`tb::TaskBox::log_answered`).
//! - **Tokens.** A `graftyard-agent` token for the base and a `graftyard-workspace` token for the push target, each
//!   from `POST /api/v3/app/installations/{id}/access_tokens` on the install with `repositories` and `graftyard_task`
//!   naming the task, under an App JWT (`graftyard_identity::appauth`), cached in the object until
//!   `TOKEN_SLACK_MS` before it expires.
//! - **Alarm.** The container's state, this object's version (`VERSION`), and the pointer go to `TaskBox::on`, and the
//!   host does what it answers.
//! - **The host pause.** `POST /base` (from `follow`, never the Internet) with the base's task state goes to
//!   `TaskBox::on` as `Input::Base`: a pause stops the Sandbox, and a resume queues the task for the next alarm to
//!   start.
//!
//! No request path calls the Cloudflare API, and nothing logs a token, a key, or a body.

use std::cell::RefCell;
use std::time::Duration;

use base64::Engine as _;
use futures_util::StreamExt as _;
use futures_util::future::{Either, select};
use graftyard_git::controller::{
    Delivery, RepoRef, Resume, SandboxId, TASK_WALL, Task, TaskBudget, TaskEvent, TaskState, Workspace,
};
use graftyard_git::issues::IssueNumber;
use graftyard_git::outbound::{ANSWER_WHOLE, Allowed, Answer, Arm, Cred, OutReq, Route, Scheme, outbound, read_answer};
use graftyard_git::refs::ObjectId;
use graftyard_git::session_log::{self as sl, LogReport, Pushed};
use graftyard_git::task::TaskApiState;
use graftyard_git::taskbox::{self as tb, Act, HEARTBEAT, Input, Pointer, Report, SlotOp, acked_pushes};
use graftyard_git::testgate::TEST_FILE;
use graftyard_identity::appauth::{app_key, sign_app_jwt};
use graftyard_identity::{AppId, SessionId, WorkspaceMode};
use graftyard_release::agents::KEY_SLOTS_HEADER;
use graftyard_types::{DbId, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use worker::js_sys::{self, Array, Function, Object, Promise, Reflect};
use worker::wasm_bindgen::JsValue;
use worker::wasm_bindgen_futures::JsFuture;
use worker::*;

use crate::KeySlots;

/// The header `Outbound` sets from its props: `{ task, sandbox }`.
const PROPS_HEADER: &str = "x-graftyard-outbound";
/// The host the Sandbox reports its own events to; the router answers it and never forwards it.
const REPORT_HOST: &str = "controller.graftyard.internal";
/// The container's inactivity timeout, renewed every alarm: the platform's maximum, 6 h.
const INACTIVITY_MS: f64 = 6.0 * 3_600_000.0;
/// How long the alarm waits for `graft-agents-front`'s pointer [guess]; past it the pointer is `Unread`.
const POINTER_READ_MS: u64 = 2_000;
/// The storage key a `cancelled` delivery that reached the object before its `created` one leaves (F156).
const CANCELLED_FIRST: &str = "cancelled_first";
/// A cached token is reminted this long before it expires.
const TOKEN_SLACK_MS: u64 = 300_000;
/// The largest `TEST_FILE` the first start reads [guess]: the file holds one line that matters.
const TEST_FILE_MAX: usize = 64 * 1024;
/// A task's model budget until the controller's settings hold the org's [guess]; the wall is the design's 60 minutes.
const BUDGET: TaskBudget = TaskBudget { task_tokens: 2_000_000, org_month_tokens: 200_000_000, wall: TASK_WALL };

/// A signed `graftyard_task` delivery (`worker.rs`, after `intake` accepted it): `created` stores the task's box, and
/// `cancelled` cancels it. The box is the object named by the task's id, so a repeated `created` finds its box and
/// changes nothing (409), and two deliveries never start two Sandboxes. Each answers once the box has stored the
/// delivery (202), before any Sandbox starts or stops: the delivery queue is one at a time per hook, so a delivery held
/// for the start held every later one (F156). The start, with `graftyard-workspace`'s installation, runs in the box's
/// alarm (`queued_start`), which Cloudflare retries, and the stop in its next alarm. Bindings: `GRAFTYARD_HOST`, the
/// install's host; `HARNESS`, the harness's command as a JSON array; `ROUTE_OTHERS`, the route's model and registry
/// arms as JSON (`graftyard_git::outbound::Allowed`), `[]` for a harness that calls no model. The box is stored
/// in-repo with the org's mode the delivery names (`workspace`); its first start asks no fork in-repo, and in fork
/// mode, or for a delivery that names no mode, asks the workspace endpoint and moves the task to its fork
/// (`workspace_target`, `decisions/DECISIONS.md`, "`fork-mode`").
pub async fn deliver(env: &Env, payload: &Value, slots: KeySlots) -> Result<Response> {
    let Some((action, task)) = Task::of_delivery(payload, WorkspaceMode::InRepo, BUDGET) else {
        return reply(422, json!({ "message": "not a Graftyard-run task delivery" }));
    };
    let stub = env.durable_object("TASKBOX")?.get_by_name(&task.id.text())?;
    if action == Delivery::Cancelled {
        return stub.fetch_with_str("https://taskbox/cancel").await;
    }
    let host = env.var("GRAFTYARD_HOST")?.to_string();
    let command: Vec<String> = serde_json::from_str(&env.var("HARNESS")?.to_string()).map_err(err)?;
    let others: Vec<Allowed> = match env.var("ROUTE_OTHERS") {
        Ok(v) => serde_json::from_str(&v.to_string()).map_err(err)?,
        Err(_) => Vec::new(),
    };
    let route = Route::of(&task, &host, others).ok_or_else(|| err("no route for the task"))?;
    let repo = task.base.name.as_str().to_owned();
    let agent = payload["installation"]["id"].as_i64().ok_or_else(|| err("the delivery names no installation"))?;
    let mode = graftyard_git::controller::delivery_mode(payload);
    let start = Start { task, route, command, agent: Inst { installation: agent, repo }, workspace: None, mode };
    let mut init = RequestInit::new();
    let h = Headers::new();
    h.set(KEY_SLOTS_HEADER, &slots_value(slots).to_string())?;
    init.with_method(Method::Post).with_headers(h).with_body(Some(serde_json::to_string(&start)?.into()));
    stub.fetch_with_request(Request::new_with_init("https://taskbox/start", &init)?).await
}

/// A signed `issues.assigned` delivery naming `graftyard-agent`'s bot (`worker.rs`): the controller's one create,
/// `POST /api/graftyard/v1/repos/{o}/{r}/tasks` with the issue's number under a `graftyard-agent` installation token
/// minted without `graftyard_task` (AGENT-LAYER, "Tasks and the activity feed"). The payload is a trigger only: the
/// host's `decide` reads the issue's latest `Assigned` entry and takes its actor as the requester, or refuses. The
/// answer is the create's.
pub async fn assigned(env: &Env, payload: &Value, slots: KeySlots) -> Result<Response> {
    let Some((host, full, n, h)) = issue_call(env, payload, slots).await? else {
        return reply(422, json!({ "message": "not an issue assignment delivery" }));
    };
    let mut init = RequestInit::new();
    let body = json!({ "issue_number": n });
    init.with_method(Method::Post).with_headers(h).with_body(Some(body.to_string().into()));
    let url = format!("https://{host}/api/graftyard/v1/repos/{full}/tasks");
    let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
    let code = r.status_code();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    console_log!("graft-controller: create from {full}#{n}: {code}");
    reply(code, v)
}

/// The host, the repository's `owner/name`, the issue's number, and headers carrying a `graftyard-agent` installation
/// token for the repository minted without `graftyard_task`, for an `issues` delivery; `None` when the payload names no
/// installation, repository, or issue.
async fn issue_call(env: &Env, payload: &Value, slots: KeySlots) -> Result<Option<(String, String, u64, Headers)>> {
    let (Some(installation), Some(full), Some(n)) = (
        payload["installation"]["id"].as_i64(),
        payload["repository"]["full_name"].as_str(),
        payload["issue"]["number"].as_u64(),
    ) else {
        return Ok(None);
    };
    let Some((_, repo)) = full.split_once('/') else { return Ok(None) };
    let host = env.var("GRAFTYARD_HOST")?.to_string();
    let jwt = app_jwt(env, "AGENT", slots, full.split('/').next().unwrap_or_default()).await?;
    let h = Headers::new();
    h.set("authorization", &format!("Bearer {jwt}"))?;
    h.set("accept", "application/vnd.github+json")?;
    h.set("content-type", "application/json")?;
    h.set("user-agent", "graft-controller")?;
    let mut init = RequestInit::new();
    let body = json!({ "repositories": [repo] });
    init.with_method(Method::Post).with_headers(h.clone()).with_body(Some(body.to_string().into()));
    let url = format!("https://{host}/api/v3/app/installations/{installation}/access_tokens");
    let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
    let v: Value = r.json().await.unwrap_or(Value::Null);
    let Some(token) = v["token"].as_str().filter(|_| r.status_code() == 201) else {
        return Err(err(format!("AGENT access_tokens: {} {}", r.status_code(), v["message"])));
    };
    h.set("authorization", &format!("token {token}"))?;
    Ok(Some((host, full.to_owned(), n, h)))
}

/// The host pause (`decisions/DECISIONS.md`, "`host-pause`"): a signed `issues.edited` or `issues.assigned` delivery
/// is a trigger to read the base. The issue's Graftyard-run tasks that are not final, from `GET
/// /api/graftyard/v1/repos/{o}/{r}/tasks?issue_number=n` under `graftyard-agent`'s token, each go to their box as `POST
/// /base` with the state the base gives, and the box follows it (`Input::Base`). The controller checks no permission
/// itself: only the base decides whether an edit paused a task or a reassignment resumed it. Returns how many open
/// tasks the issue has, so an assignment of the bot to an issue with one creates no second task.
pub async fn follow(env: &Env, payload: &Value, slots: KeySlots) -> Result<usize> {
    let Some((host, full, n, h)) = issue_call(env, payload, slots).await? else { return Ok(0) };
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(h);
    let url = format!("https://{host}/api/graftyard/v1/repos/{full}/tasks?issue_number={n}&per_page=100");
    let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
    if r.status_code() != 200 {
        return Err(err(format!("tasks of {full}#{n}: {}", r.status_code())));
    }
    let tasks: Vec<Value> = r.json().await?;
    let mut open = 0;
    for t in tasks.iter().filter(|t| t["kind"] == "graftyard_run") {
        let (Some(id), Some(state)) = (t["id"].as_str(), t["state"].as_str().and_then(TaskApiState::parse)) else {
            continue;
        };
        if state.is_final() {
            continue;
        }
        open += 1;
        let stub = env.durable_object("TASKBOX")?.get_by_name(id)?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post).with_body(Some(json!({ "state": state.as_str() }).to_string().into()));
        let code = stub.fetch_with_request(Request::new_with_init("https://taskbox/base", &init)?).await?.status_code();
        console_log!("graft-controller: task {id} follows the base's {} from {full}#{n}: {code}", state.as_str());
    }
    Ok(open)
}

/// The workspace endpoint's 422 for an org in in-repo mode (`workers/edge/src/forks.rs`, `IN_REPO`).
const IN_REPO: &str = "agents_workspace is in_repo";

/// `graftyard-workspace`'s installation and, in fork mode, the workspace fork the task pushes to
/// (`decisions/DECISIONS.md`, "`fork-mode`"): its installation on `<owner>-agents` (`GET /orgs/{org}/installation`),
/// then `POST /api/graftyard/v1/repos/{owner}/{repo}/workspace` under a token of it, which creates the fork once and
/// answers 200 after. No installation there, or the endpoint's in-repo 422, is in-repo mode: the installation on the
/// base, and no fork.
async fn workspace_target(env: &Env, host: &str, task: &Task, slots: KeySlots) -> Result<(i64, Option<RepoRef>)> {
    let ws = match graftyard_git::controller::workspace(WorkspaceMode::Fork, &task.base) {
        Ok(Workspace::Fork(ws)) => ws,
        _ => return Ok((workspace_installation(env, host, task, slots).await?, None)),
    };
    let jwt = app_jwt(env, "WORKSPACE", slots, task.base.owner.as_str()).await?;
    let h = Headers::new();
    h.set("authorization", &format!("Bearer {jwt}"))?;
    h.set("accept", "application/vnd.github+json")?;
    h.set("content-type", "application/json")?;
    h.set("user-agent", "graft-controller")?;
    let get = |url: String, h: Headers| async move {
        let mut init = RequestInit::new();
        init.with_method(Method::Get).with_headers(h);
        let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
        Ok::<_, Error>((r.status_code(), r.json::<Value>().await.unwrap_or(Value::Null)))
    };
    let org = ws.owner.as_str();
    let installation = match get(format!("https://{host}/api/v3/orgs/{org}/installation"), h.clone()).await? {
        (200, v) => v["id"].as_i64().ok_or_else(|| err("the workspace org's installation has no id"))?,
        (404, _) => return Ok((workspace_installation(env, host, task, slots).await?, None)),
        (code, v) => return Err(err(format!("graftyard-workspace installation on {org}: {code} {}", v["message"]))),
    };
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_headers(h.clone()).with_body(Some("{}".into()));
    let url = format!("https://{host}/api/v3/app/installations/{installation}/access_tokens");
    let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
    let v: Value = r.json().await.unwrap_or(Value::Null);
    let Some(token) = v["token"].as_str().filter(|_| r.status_code() == 201) else {
        return Err(err(format!("WORKSPACE access_tokens: {} {}", r.status_code(), v["message"])));
    };
    h.set("authorization", &format!("token {token}"))?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_headers(h);
    let (o, n) = (task.base.owner.as_str(), task.base.name.as_str());
    let url = format!("https://{host}/api/graftyard/v1/repos/{o}/{n}/workspace");
    let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
    let code = r.status_code();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    console_log!("graft-controller: task {} workspace of {o}/{n}: {code} {}", task.id.text(), v["full_name"]);
    match code {
        200 | 201 => Ok((installation, Some(ws))),
        422 if v["message"].as_str().is_some_and(|m| m.contains(IN_REPO)) => {
            Ok((workspace_installation(env, host, task, slots).await?, None))
        }
        _ => Err(err(format!("workspace of {o}/{n}: {code} {}", v["message"]))),
    }
}

/// `graftyard-workspace`'s installation on the task's push target, the base in-repo: `GET
/// /repos/{owner}/{repo}/installation` under its App JWT.
async fn workspace_installation(env: &Env, host: &str, task: &Task, slots: KeySlots) -> Result<i64> {
    let jwt = app_jwt(env, "WORKSPACE", slots, task.base.owner.as_str()).await?;
    let h = Headers::new();
    h.set("authorization", &format!("Bearer {jwt}"))?;
    h.set("accept", "application/vnd.github+json")?;
    h.set("user-agent", "graft-controller")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(h);
    let (o, n) = (task.base.owner.as_str(), task.base.name.as_str());
    let url = format!("https://{host}/api/v3/repos/{o}/{n}/installation");
    let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
    let v: Value = r.json().await.unwrap_or(Value::Null);
    match (r.status_code(), v["id"].as_i64()) {
        (200, Some(id)) => Ok(id),
        (code, _) => Err(err(format!("graftyard-workspace installation on {o}/{n}: {code} {}", v["message"]))),
    }
}

/// An App JWT of `app` (`AGENT` or `WORKSPACE`) for the tenant `org` (the base's owner) from its id variable and the
/// key of its active slot (`KeySlots`): `<app>_APP_KEY_<slot>`, or the unslotted `<app>_APP_KEY` for slot 0, read from
/// Secrets Store on every JWT, so a switch reaches the next one with no new version. Under `TENANT_KEYS=on` (managed,
/// M7-WP3) it is the tenant's own key instead, which only the org's `OrgSlots` holds and signs with (`tenant_jwt`), so
/// the box holds no key that mints for another tenant. Never logs the key.
async fn app_jwt(env: &Env, app: &str, slots: KeySlots, org: &str) -> Result<String> {
    let id: i64 = env.var(&format!("{app}_APP_ID"))?.to_string().parse().map_err(err)?;
    if tenant_keys(env) {
        return tenant_jwt(env, app, id, org).await;
    }
    let mut pem = None;
    for b in slots.bindings(app) {
        if let Ok(s) = env.secret_store(&b)
            && let Some(v) = s.get().await?.filter(|v| !v.is_empty())
        {
            pem = Some(v);
            break;
        }
    }
    let pem = pem.ok_or_else(|| err(format!("no {app} App key bound for slot {}", slots.bindings(app)[0])))?;
    Ok(sign_app_jwt(&app_key(&pem).map_err(err)?, AppId(DbId(id)), Timestamp(now_ms())))
}

/// Whether the controller signs with tenants' keys (`TENANT_KEYS=on`, managed only; off by default).
fn tenant_keys(env: &Env) -> bool {
    env.var("TENANT_KEYS").is_ok_and(|v| v.to_string() == "on")
}

/// The tenant whose `OrgSlots` holds the keys for a task of the base owner `org`: the org itself, in lower case, as
/// `org_slot` names it.
fn tenant_of(org: &str) -> String {
    org.to_ascii_lowercase()
}

/// `OrgSlots`' `POST /tenant/jwt` for the tenant `org`: the JWT, or the error that says why there is none.
async fn tenant_jwt(env: &Env, app: &str, id: i64, org: &str) -> Result<String> {
    let stub = env.durable_object("ORGSLOTS")?.get_by_name(&tenant_of(org))?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some(json!({ "app": app, "id": id }).to_string().into()));
    let mut r = stub.fetch_with_request(Request::new_with_init("https://orgslots/tenant/jwt", &init)?).await?;
    let v: Value = r.json().await.unwrap_or(Value::Null);
    match (r.status_code(), v["jwt"].as_str()) {
        (200, Some(j)) => Ok(j.to_owned()),
        (code, _) => Err(err(format!("{app} tenant key of {org}: {code} {}", v["message"]))),
    }
}

/// The storage key of a box's `KeySlots`.
const KEY_SLOTS: &str = "key_slots";

fn slots_value(s: KeySlots) -> Value {
    json!({ "agent": s.agent, "workspace": s.workspace })
}

/// The slots `graft-agents-front` put on a forwarded request (`KEY_SLOTS_HEADER`), or slot 0 of each.
pub fn request_slots(req: &Request) -> KeySlots {
    req.headers()
        .get(KEY_SLOTS_HEADER)
        .ok()
        .flatten()
        .and_then(|h| serde_json::from_str::<Value>(&h).ok())
        .and_then(|v| KeySlots::parse(&v))
        .unwrap_or_default()
}

/// One App's installation for the task, and the repository its tokens name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Inst {
    pub installation: i64,
    pub repo: String,
}

/// What `POST /start` takes and the object stores beside the box.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Start {
    pub task: Task,
    pub route: Route,
    pub command: Vec<String>,
    pub agent: Inst,
    /// `graftyard-workspace`'s installation, read by the box's first start; `None` until then (F156).
    #[serde(default)]
    pub workspace: Option<Inst>,
    /// The org's `agents_workspace` the delivery named; `None` from a site that names none, whose first start then
    /// learns it from the workspace endpoint.
    #[serde(default)]
    pub mode: Option<WorkspaceMode>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    b: tb::TaskBox,
    start: Start,
}

#[derive(Deserialize)]
struct Props {
    sandbox: SandboxId,
}

#[durable_object]
pub struct TaskBox {
    state: State,
    env: Env,
    /// (credential, token, expires ms): the installation tokens this object minted.
    tokens: RefCell<Vec<(Cred, String, u64)>>,
    /// Receive-packs forwarded and not yet answered, which `/status` reports: LM-3's kill row records from it whether a
    /// kill landed during a push.
    pushing: std::cell::Cell<u32>,
}

fn now_ms() -> u64 {
    Date::now().as_millis()
}

fn version(env: &Env) -> String {
    env.get_binding::<WorkerVersionMetadata>("VERSION").map(|v| v.id()).unwrap_or_default()
}

fn reply(status: u16, body: Value) -> Result<Response> {
    Ok(Response::from_json(&body)?.with_status(status))
}

fn err(e: impl std::fmt::Debug) -> Error {
    Error::RustError(format!("{e:?}"))
}

/// Calls `obj[method](...args)` and awaits its result, a promise or not.
async fn call(obj: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue> {
    let f: Function = Reflect::get(obj, &method.into())?.into();
    let out = Reflect::apply(&f, obj, &args.iter().collect::<Array>())?;
    Ok(JsFuture::from(Promise::resolve(&out)).await?)
}

fn obj(pairs: &[(&str, JsValue)]) -> Result<JsValue> {
    let o = Object::new();
    for (k, v) in pairs {
        Reflect::set(&o, &(*k).into(), v)?;
    }
    Ok(o.into())
}

/// The install's host: the route's `GraftyardHost` arm.
fn host(route: &Route) -> Option<&str> {
    route.arms.iter().find_map(|a| match a {
        Allowed::GraftyardHost { host, .. } => Some(&**host),
        _ => None,
    })
}

/// The repository the task pushes to, `owner/name`: the workspace fork in fork mode, the base in-repo.
fn push_target(route: &Route) -> Option<String> {
    route.arms.iter().find_map(|a| match a {
        Allowed::GraftyardHost { base, fork, .. } => {
            let r = fork.as_ref().unwrap_or(base);
            Some(format!("{}/{}", r.owner.as_str(), r.name.as_str()))
        }
        _ => None,
    })
}

/// Logs a refusal's line (`tb::refused`) and answers its status.
fn refuse(b: &tb::TaskBox, r: &Report, message: &str) -> Result<Response> {
    let (status, line) = tb::refused(b, r);
    if let Some(l) = line {
        console_log!("{l}");
    }
    reply(status, json!({ "message": message }))
}

impl TaskBox {
    async fn load(&self) -> Result<Option<Stored>> {
        self.state.storage().get("box").await
    }

    async fn save(&self, s: &Stored) -> Result<()> {
        self.state.storage().put("box", s).await
    }

    /// Sets the alarm to `after` from now unless one is already armed no later (`tb::arms`, F164). Every alarm this
    /// object sets goes through here, so a stop a `cancelled` delivery armed for now is never pushed back to a
    /// `HEARTBEAT` by an alarm, a `/base` start, or an alarm's error path that ran across the cancel.
    async fn arm(&self, after: Duration) -> Result<()> {
        let storage = self.state.storage();
        let armed = storage.get_alarm().await?.map(|a| a.max(0) as u64);
        if tb::arms(armed, now_ms(), after) {
            storage.set_alarm(after).await?;
        }
        Ok(())
    }

    fn container(&self) -> Result<Container> {
        self.state.container().ok_or_else(|| err("this object has no container"))
    }

    /// Does what the box answered.
    async fn act(&self, act: &Act, s: &Stored) -> Result<()> {
        let c = self.container()?;
        match act {
            Act::Keep => {}
            Act::Renew => {
                call(c.as_ref(), "setInactivityTimeout", &[INACTIVITY_MS.into()]).await?;
            }
            Act::Stop => {
                if c.running() {
                    c.destroy(None).await?;
                }
            }
            Act::Start { sandbox, from } => {
                if c.running() {
                    c.destroy(None).await?;
                }
                self.launch(&c, s, sandbox, *from).await?;
            }
        }
        Ok(())
    }

    /// Starts the Sandbox: no Internet, this version's `sandbox` image, the harness with where to start from, and every
    /// HTTP and HTTPS request to `Outbound` under this Sandbox's props.
    async fn launch(&self, c: &Container, s: &Stored, sandbox: &SandboxId, from: Resume) -> Result<()> {
        let image = Reflect::get(&Reflect::get(c.as_ref(), &"images".into())?, &"sandbox".into())?;
        if image.is_undefined() {
            return Err(err("no \"sandbox\" image in this version's container"));
        }
        let start = match from {
            Resume::Base => String::new(),
            Resume::Push(h) => h.hex(),
        };
        let mut vars = vec![("GRAFTYARD_SANDBOX", JsValue::from(&*sandbox.0)), ("GRAFTYARD_START", start.into())];
        if let Some(t) = &s.b.test {
            vars.push(("GRAFTYARD_TEST", JsValue::from(&**t)));
        }
        let env = obj(&vars)?;
        let entrypoint: Array = s.start.command.iter().map(|a| JsValue::from_str(a)).collect();
        let opts = obj(&[
            ("image", image),
            ("instance", "standard-2".into()),
            ("enableInternet", false.into()),
            ("env", env),
            ("entrypoint", entrypoint.into()),
        ])?;
        call(c.as_ref(), "start", &[opts]).await?;
        let exports = Reflect::get(self.state.as_raw(), &"exports".into())?;
        let props = obj(&[("task", s.b.task.id.text().into()), ("sandbox", (*sandbox.0).into())])?;
        let router = call(&exports, "Outbound", &[obj(&[("props", props)])?]).await?;
        call(c.as_ref(), "interceptOutboundHttps", &["*".into(), router.clone()]).await?;
        call(c.as_ref(), "interceptAllOutboundHttp", &[router]).await?;
        call(c.as_ref(), "setInactivityTimeout", &[INACTIVITY_MS.into()]).await?;
        console_log!("graft-controller: task {} started {} from {:?}", s.b.task.id.text(), sandbox.0, from);
        Ok(())
    }

    /// The App keys' active slots this box signs its App JWTs with (`KeySlots`, AM3-WP6): the delivery's at `/start`,
    /// then each caught-up pointer answer's; slot 0 of each before either.
    async fn slots(&self) -> Result<KeySlots> {
        let v: Option<Value> = self.state.storage().get(KEY_SLOTS).await?;
        Ok(v.as_ref().and_then(KeySlots::parse).unwrap_or_default())
    }

    async fn save_slots(&self, slots: KeySlots) -> Result<()> {
        self.state.storage().put(KEY_SLOTS, slots_value(slots)).await
    }

    /// `graft-agents-front`'s `ControllerPointer`, `Unread` unless a caught-up view answered in time, and the App keys'
    /// active slots it named, kept in storage: an unread pointer, or a front that names none, keeps the last slots
    /// (`KeySlots::read`). The installation tokens this box already minted stay valid across a switch: the install's
    /// `graft-ops` signs them with `MintWrapKey`, not the App key, so only the next mint's JWT reads the new slot.
    async fn pointer(&self) -> Result<Pointer> {
        let read = async {
            let mut r =
                self.env.service("AGENTS_FRONT")?.fetch("https://agents-front/_agents_front/pointer", None).await?;
            if r.status_code() != 200 {
                return Err(err(r.status_code()));
            }
            r.json::<Value>().await
        };
        let v = match select(Box::pin(read), Box::pin(Delay::from(Duration::from_millis(POINTER_READ_MS)))).await {
            Either::Left((Ok(v), _)) => Some(v),
            _ => None,
        };
        let held = self.slots().await?;
        let slots = KeySlots::read(v.as_ref(), held);
        if slots != held {
            console_log!("graft-controller: App key slots {held:?} -> {slots:?}");
            self.save_slots(slots).await?;
        }
        let Some(v) = v else { return Ok(Pointer::Unread) };
        Ok(match (v["caughtUp"].as_bool(), v["controller"].as_str()) {
            (Some(true), Some(p)) => Pointer::To(p.into()),
            (Some(true), None) => Pointer::Clear,
            _ => Pointer::Unread,
        })
    }

    async fn heartbeat(&self) -> Result<()> {
        let started = self.queued_start().await?;
        // The pointer read awaits a fetch, which lets other events into the object, so the box is loaded after it:
        // loaded first, a push acked during the read would be lost when the alarm saved.
        let pointer = self.pointer().await?;
        let read_at = now_ms();
        let version = version(&self.env);
        // A held box this alarm would release asks its org for a slot first, and stays held, in line, without one.
        let asked = self.load().await?.is_some_and(|s| s.b.releases_hold(&version, &pointer));
        let slot = asked && self.org_slot(SlotOp::Ask).await?;
        let Some(mut s) = self.load().await? else { return Ok(()) };
        let running = self.container()?.running();
        let input = Input::Alarm { running, version, pointer: pointer.clone(), slot };
        // The alarm that just started a Sandbox does not judge it: a container still coming up is no loss.
        let act =
            if started && !s.b.task.state.is_final() { Act::Keep } else { s.b.on(input, now_ms()).map_err(err)? };
        if !matches!(act, Act::Keep | Act::Renew) {
            console_log!("graft-controller: task {} alarm: {:?}, hold {:?}", s.b.task.id.text(), act, s.b.hold);
        }
        self.save(&s).await?;
        self.act(&act, &s).await?;
        // A running box renews its org's lease; a final, paused, or held one gives it up. A queued box asked above.
        if !started
            && !asked
            && let Some(op @ (SlotOp::Renew | SlotOp::Release)) = s.b.slot_op()
        {
            self.org_slot(op).await?;
        }
        self.push_log().await?;
        self.open_task().await?;
        self.report_base().await?;
        // A final box keeps its alarm until the base answered its last state and its session log's push, and while a
        // container still runs, so a Sandbox a start began as a cancel landed is stopped at the next alarm (F156).
        let unreported = self.load().await?.is_some_and(|s| s.b.unreported().is_some() || s.b.log_due());
        if !s.b.task.state.is_final() || unreported || self.container()?.running() {
            // Counted from the read, not from here: `push_log`, `open_task` and `report_base` may have run for
            // seconds since (fh5: a 2,840 ms read inside a 27,955 ms alarm).
            self.arm(tb::next_alarm(&pointer, read_at, now_ms())).await?;
        }
        Ok(())
    }

    /// A queued box's start, in the alarm, off the delivery's path: its first (F156), or a resume after a host pause.
    /// It first asks its org for a slot (`org_slot`); without one the task stays queued, in line, until the next alarm.
    /// The first start then reads `graftyard-workspace`'s installation on the push target, and in fork mode the
    /// workspace fork, which becomes the task's workspace and its route's push target (`workspace_target`), and the
    /// base's test command (`test_file`); then the Sandbox starts from the base. The box is loaded again after each
    /// await, since a `cancelled` delivery may have landed meanwhile: a final box starts nothing, and a container a
    /// start began before the cancel stops (`after_start`). A failed read counts toward `START_TRIES`, after which the
    /// task fails and the base is told, so no delivery answered 202 leaves its task queued.
    async fn queued_start(&self) -> Result<bool> {
        let Some(s) = self.load().await? else { return Ok(false) };
        if !s.b.start_due() || !self.org_slot(SlotOp::Ask).await? {
            return Ok(false);
        }
        let Some(s) = self.load().await? else { return Ok(false) };
        if !s.b.start_due() {
            return Ok(false);
        }
        let host = host(&s.start.route).ok_or_else(|| err("the route names no host"))?.to_owned();
        let read = match &s.start.workspace {
            Some(w) => Ok((w.installation, None)),
            // In-repo by the delivery: `graftyard-workspace` is installed on the base, and no fork is asked for.
            None if s.start.mode == Some(WorkspaceMode::InRepo) => {
                workspace_installation(&self.env, &host, &s.b.task, self.slots().await?).await.map(|i| (i, None))
            }
            None => workspace_target(&self.env, &host, &s.b.task, self.slots().await?).await,
        };
        // The test command is read once, at the first start, and kept for every later Sandbox of the task.
        let test = if read.is_ok() && s.b.generation == 0 { Some(self.test_file(&s, &host).await) } else { None };
        // F319: a fork-mode task's first Sandbox starts only once its workspace token is minted (`first_start`). A
        // fork still forming answers 503 with `retry-after` (F305), and a Sandbox started then cannot reach the fork
        // and pushes to the base (fh7). The fork is the one `read` just named, or the one an earlier try stored.
        let fork = match &read {
            Ok((_, Some(_))) => true,
            Ok((_, None)) => matches!(s.b.task.workspace, Workspace::Fork(_)),
            Err(_) => false,
        };
        let token = match &read {
            Ok((i, _)) if fork && s.b.generation == 0 && !matches!(test, Some(Err(_))) => {
                Some(self.workspace_token(&s, *i).await)
            }
            _ => None,
        };
        let Some(mut s) = self.load().await? else { return Ok(false) };
        if !s.b.start_due() {
            return Ok(false);
        }
        let read = match &test {
            Some(Err(e)) => Err(err(format!("{TEST_FILE}: {e}"))),
            _ => read,
        };
        let installation = match read {
            Ok((i, None)) => i,
            Ok((i, Some(ws))) => {
                s.b.task.workspace = Workspace::Fork(ws.clone());
                for a in &mut s.start.route.arms {
                    if let Allowed::GraftyardHost { fork, .. } = a {
                        *fork = Some(ws.clone());
                    }
                }
                i
            }
            Err(e) => {
                console_log!("graft-controller: task {} first start: {e}", s.b.task.id.text());
                s.b.unstarted(&e.to_string());
                self.save(&s).await?;
                return Ok(false);
            }
        };
        if let Some(Ok(text)) = &test {
            s.b.test_read(text.as_deref());
            console_log!("graft-controller: task {} test command: {:?}", s.b.task.id.text(), s.b.test);
            if let TaskState::Failed { reason } = &s.b.task.state {
                console_log!("graft-controller: task {} failed: {reason}", s.b.task.id.text());
                self.save(&s).await?;
                return Ok(false);
            }
        }
        s.start.workspace = Some(Inst { installation, repo: s.start.agent.repo.clone() });
        let id = s.b.task.id.text();
        let act = match token {
            None => s.b.start(&version(&self.env), now_ms()).map_err(err)?,
            Some(answer) => match s.b.first_start(&version(&self.env), answer, now_ms()).map_err(err)? {
                tb::FirstStart::Started(act) => act,
                // No Sandbox and no try counted: the next alarm comes at the base's `retry-after`, not a `HEARTBEAT`.
                tb::FirstStart::Wait(after) => {
                    console_log!("graft-controller: task {id} workspace token unready: retry in {} s", after.as_secs());
                    self.save(&s).await?;
                    self.arm(after).await?;
                    return Ok(false);
                }
                tb::FirstStart::NotStarted => {
                    console_log!("graft-controller: task {id} first start: no workspace token: {:?}", s.b.task.state);
                    self.save(&s).await?;
                    return Ok(false);
                }
            },
        };
        self.save(&s).await?;
        self.act(&act, &s).await?;
        let Some(s) = self.load().await? else { return Ok(true) };
        let c = self.container()?;
        if s.b.after_start(c.running()) == Act::Stop {
            c.destroy(None).await?;
            console_log!("graft-controller: task {} cancelled during its start", s.b.task.id.text());
        }
        Ok(true)
    }

    /// `TEST_FILE` on the base's default branch, read through the host's `raw-content` route
    /// (`graftyard_git::testgate::raw_url`, `HOST/{owner}/{repo}/raw/HEAD/{TEST_FILE}`) under `graftyard-agent`'s
    /// installation token as `Authorization: Bearer`, which the route's read gate takes as the App's installation:
    /// `contents: read` on the base reads it. Its text, `None` for a 404 (no file; the route answers the same 404 for a
    /// repository the token cannot read), or why the read failed, which counts toward `START_TRIES`.
    async fn test_file(&self, s: &Stored, host: &str) -> std::result::Result<Option<String>, String> {
        let auth = match self.credential(Cred::Agent(Scheme::Bearer), s).await {
            Ok(Ok(Some(a))) => a,
            Ok(Err(code)) => return Err(format!("graftyard-agent token: {code}")),
            Ok(Ok(None)) => return Err("no graftyard-agent token".into()),
            Err(e) => return Err(e.to_string()),
        };
        let url = graftyard_git::testgate::raw_url(host, &s.b.task.base);
        let read = async {
            let h = Headers::new();
            h.set("authorization", &auth)?;
            h.set("user-agent", "graft-controller")?;
            let mut init = RequestInit::new();
            init.with_method(Method::Get).with_headers(h);
            let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
            Ok::<_, Error>((r.status_code(), r.bytes().await.unwrap_or_default()))
        };
        match read.await {
            Ok((200, b)) if b.len() <= TEST_FILE_MAX => String::from_utf8(b).map(Some).map_err(|_| "not UTF-8".into()),
            Ok((200, b)) => Err(format!("{} bytes, over {TEST_FILE_MAX}", b.len())),
            Ok((404, _)) => Ok(None),
            Ok((code, _)) => Err(format!("GET raw: {code}")),
            Err(e) => Err(format!("GET raw: {e}")),
        }
    }

    /// Asks, renews, or releases the task's slot in its org's `OrgSlots` object (`crate::orgslots::OrgSlots`, named by
    /// the base owner's login in lower case), and records on the box whether the ledger may hold it. With no cap for
    /// the org (`ORG_CONCURRENCY`) every ask is granted and nothing is sent. Never an error: an ask that fails is not
    /// granted, so the task stays queued for the next alarm, and a renewal or release that fails is logged and tried
    /// at the next alarm, the lease expiring meanwhile if the object stays out of reach.
    async fn org_slot(&self, op: SlotOp) -> Result<bool> {
        let Some(s) = self.load().await? else { return Ok(false) };
        let org = s.b.task.base.owner.as_str().to_ascii_lowercase();
        let id = s.b.task.id.text();
        let config = self.env.var("ORG_CONCURRENCY").ok().map(|v| v.to_string());
        let cap = match graftyard_git::orgslots::org_cap(config.as_deref(), &org) {
            Ok(c) => c,
            Err(e) => {
                console_log!("graft-controller: task {id} org slot: {e}");
                return Ok(false);
            }
        };
        if cap.is_none() {
            return Ok(true);
        }
        let path = match op {
            SlotOp::Ask => "ask",
            SlotOp::Renew => "renew",
            SlotOp::Release => "release",
        };
        let call = async {
            let stub = self.env.durable_object("ORGSLOTS")?.get_by_name(&org)?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post).with_body(Some(json!({ "task": id, "cap": cap }).to_string().into()));
            let mut r =
                stub.fetch_with_request(Request::new_with_init(&format!("https://orgslots/{path}"), &init)?).await?;
            if r.status_code() != 200 {
                return Err(err(format!("{path}: {}", r.status_code())));
            }
            r.json::<Value>().await
        };
        let answer = match call.await {
            Ok(v) => v,
            Err(e) => {
                console_log!("graft-controller: task {id} org slot of {org}: {e}");
                return Ok(false);
            }
        };
        let granted = answer["slot"] == "Granted";
        if op == SlotOp::Ask && !granted {
            console_log!("graft-controller: task {id} waits for a slot of {org} (cap {cap:?}): {}", answer["slot"]);
        }
        let Some(mut s) = self.load().await? else { return Ok(granted) };
        s.b.slot = op != SlotOp::Release;
        self.save(&s).await?;
        Ok(granted)
    }

    /// A request the Sandbox made, from `Outbound`.
    async fn outbound(&self, mut req: Request, props: Props) -> Result<Response> {
        let Some(mut s) = self.load().await? else { return reply(403, json!({ "message": "no task" })) };
        let admitted = s.b.admit(&props.sandbox, now_ms());
        self.save(&s).await?;
        if let Err(r) = admitted {
            return refuse(&s.b, &r, "refused: this Sandbox is not the task's");
        }
        if req.url()?.host_str() == Some(REPORT_HOST) {
            if req.path() == "/log" {
                return self.log_report(req).await;
            }
            // F146: the harness's inbound route. The verdicts `graftyard-insights` wrote on the task's heads since the
            // last read, as messages, which the box keeps for the session log.
            if req.path() == "/verdicts" && req.method() == Method::Get {
                let mut s = self.load().await?.ok_or_else(|| err("the box went away"))?;
                let verdicts = s.b.take_verdicts(now_ms());
                self.save(&s).await?;
                return reply(200, json!({ "verdicts": verdicts }));
            }
            return self.report(req, props.sandbox).await;
        }
        let headers: Vec<(String, String)> =
            req.headers().entries().filter(|(k, _)| k != PROPS_HEADER).map(|(k, v)| (k.to_lowercase(), v)).collect();
        let method = req.method().to_string();
        let url = req.url()?.to_string();
        let body = req.bytes().await.unwrap_or_default();
        let fwd = match outbound(OutReq { method: &method, url: &url, headers: &headers, body: &body }, &s.start.route)
        {
            Ok(f) => f,
            Err(r) => {
                console_log!("graft-controller: task {} refused {}: {}", s.b.task.id.text(), r.rule, r.text);
                let mut resp = Response::ok(format!("refused: {}\n", r.text))?.with_status(r.status);
                resp.headers_mut().set("x-graftyard-refused", r.rule)?;
                return Ok(resp);
            }
        };
        let h = Headers::new();
        for (k, v) in &fwd.headers {
            h.set(k, v)?;
        }
        if fwd.cred == Cred::ModelKey {
            let key = self.env.secret_store("MODEL_KEY")?.get().await?.ok_or_else(|| err("MODEL_KEY is empty"))?;
            for (k, v) in Cred::model_headers(&key) {
                h.set(k, &v)?;
            }
        } else if let Some(auth) =
            self.credential(fwd.cred, &s).await?.map_err(|c| err(format!("access_tokens: {c}")))?
        {
            h.set("authorization", &auth)?;
        }
        let sent = fwd.body.unwrap_or(body);
        let mut init = RequestInit::new();
        init.with_method(Method::from(method.clone())).with_headers(h).with_redirect(RequestRedirect::Manual);
        if !matches!(method.as_str(), "GET" | "HEAD") {
            init.with_body(Some(js_sys::Uint8Array::from(sent.as_slice()).into()));
        }
        let push = method == "POST" && fwd.url.ends_with("/git-receive-pack");
        // The test gate (`tb::TaskBox::test_gate`): a push whose commits the current Sandbox has not reported passing
        // is answered here, never forwarded. Against broken output, not a security boundary: the Sandbox can lie
        // about its own test runs, and CI with `AgentGate` stays the boundary.
        if push {
            let gz = headers.iter().any(|(k, v)| k == "content-encoding" && v.to_ascii_lowercase().contains("gzip"));
            if let Err(u) = s.b.test_gate(&sent, gz) {
                console_log!("graft-controller: task {} refused a push: {}", s.b.task.id.text(), u.text);
                let ct = if u.status == 200 { "application/x-git-receive-pack-result" } else { "text/plain" };
                let mut resp = Response::from_bytes(u.body)?.with_status(u.status);
                resp.headers_mut().set("content-type", ct)?;
                resp.headers_mut().set("x-graftyard-refused", "Untested")?;
                return Ok(resp);
            }
        }
        self.pushing.set(self.pushing.get() + u32::from(push));
        let answered = Fetch::Request(Request::new_with_init(&fwd.url, &init)?).send().await;
        self.pushing.set(self.pushing.get() - u32::from(push));
        let mut resp = answered?;
        if fwd.arm == Arm::ModelInference {
            // The model's reply passes to the Sandbox as it came; its usage is counted on the box, so a row's model
            // spend is read from what the router forwarded (`/status`, `model`).
            let (status, out_headers) = (resp.status_code(), resp.headers().clone());
            let bytes = resp.bytes().await?;
            let used = graftyard_git::outbound::ModelUsage::of(&bytes);
            let mut s = self.load().await?.ok_or_else(|| err("the box went away"))?;
            s.b.model.add(used);
            self.save(&s).await?;
            return Ok(Response::from_bytes(bytes)?.with_status(status).with_headers(out_headers));
        }
        if !push {
            // F182: a Graftyard-host answer (smart HTTP or REST) crosses the intercept into the Sandbox as one body
            // when it is at most `ANSWER_WHOLE`, so no chunk of it can arrive out of order; a longer one sends that
            // head as one piece and streams the rest (`graftyard_git::outbound::read_answer`).
            let (status, out_headers) = (resp.status_code(), resp.headers().clone());
            let Ok(body) = resp.stream() else { return Ok(resp) };
            return match read_answer(body, ANSWER_WHOLE).await? {
                Answer::Whole(b) => Ok(Response::from_bytes(b)?.with_status(status).with_headers(out_headers)),
                Answer::Head(head, rest) => {
                    let all = futures_util::stream::once(async move { Ok::<_, Error>(head) }).chain(rest);
                    Ok(Response::from_stream(all)?.with_status(status).with_headers(out_headers))
                }
            };
        }
        // A push: the host's report moves `last_push` on its `ok`, and the Sandbox gets the same bytes.
        let (status, out_headers) = (resp.status_code(), resp.headers().clone());
        let bytes = resp.bytes().await?;
        if let Some((_, head)) = acked_pushes(&sent, &bytes, &s.start.route.refs).pop() {
            let mut s = self.load().await?.ok_or_else(|| err("the box went away"))?;
            let pushed = Input::Report { from: props.sandbox, event: TaskEvent::Pushed { head } };
            if let Err(r) = s.b.on(pushed, now_ms()) {
                tb::refused(&s.b, &r).1.into_iter().for_each(|l| console_log!("{l}"));
            }
            self.save(&s).await?;
        }
        Ok(Response::from_bytes(bytes)?.with_status(status).with_headers(out_headers))
    }

    /// `POST https://controller.graftyard.internal/report` from the Sandbox: a JSON `TaskEvent` of its own, only
    /// `Used`, `Finished`, `Failed`, or `{"tested": {...}}`, a run of the test command. A push is never reported this
    /// way: it counts only on the host's `ok`.
    async fn report(&self, mut req: Request, from: SandboxId) -> Result<Response> {
        let event: TaskEvent = match req.json().await {
            Ok(e @ (TaskEvent::Used(_) | TaskEvent::Finished | TaskEvent::Failed { .. } | TaskEvent::Tested(_))) => e,
            _ => return reply(422, json!({ "message": "a report is Used, Finished, Failed, or tested" })),
        };
        if let TaskEvent::Tested(t) = &event {
            console_log!("graft-controller: {} tested {}: ok {}, exit {}", from.0, t.commit.hex(), t.ok, t.exit);
        }
        let mut s = self.load().await?.ok_or_else(|| err("the box went away"))?;
        let out = s.b.on(Input::Report { from, event }, now_ms());
        self.save(&s).await?;
        match out {
            Ok(act) => {
                self.act(&act, &s).await?;
                self.push_log().await?;
                self.report_base().await?;
                reply(200, json!({ "state": s.b.task.state }))
            }
            Err(r) => refuse(&s.b, &r, &format!("{r:?}")),
        }
    }

    /// `POST https://controller.graftyard.internal/log` from the Sandbox `outbound` admitted: its `LogReport`, once.
    /// The host builds the log with the heads it saw acked and every secret it knows redacted, stores the push, and
    /// sends it. 409 for a second report, 422 for one that does not parse.
    async fn log_report(&self, mut req: Request) -> Result<Response> {
        let report: LogReport = match req.json().await {
            Ok(r) => r,
            Err(e) => return reply(422, json!({ "message": format!("a log report is a LogReport: {e}") })),
        };
        let mut s = self.load().await?.ok_or_else(|| err("the box went away"))?;
        if !s.b.log_reported() {
            return reply(409, json!({ "message": "this task's session log was already reported" }));
        }
        let mut known: Vec<String> = self.tokens.borrow().iter().map(|t| t.1.clone()).collect();
        if let Ok(Some(k)) = async { self.env.secret_store("MODEL_KEY")?.get().await }.await {
            known.push(k);
        }
        let known: Vec<&str> = known.iter().map(String::as_str).collect();
        let id = s.b.task.id.clone();
        // F146: every verdict the harness read is a step of the log, in time order with the harness's own.
        let mut report = report;
        report.steps.extend(s.b.verdict_steps());
        report.steps.sort_by_key(|st| st.at);
        let log = sl::build(id.clone(), &s.b.pushes, report, &known);
        let host = host(&s.start.route).ok_or_else(|| err("the route names no host"))?.to_owned();
        let email = format!("graftyard-workspace[bot]@users.noreply.{host}");
        let who =
            graftyard_git::init::Signature { name: "graftyard-workspace[bot]", email: &email, at: Timestamp(now_ms()) };
        let (commit, pack) = sl::commit(&sl::encode(&log), &id, &who);
        let body = sl::push_request(&id, commit, &pack);
        self.state.storage().put("log", graftyard_git::pack::b64::encode(&body)).await?;
        self.save(&s).await?;
        self.push_log().await?;
        let s = self.load().await?.ok_or_else(|| err("the box went away"))?;
        reply(200, json!({ "commit": commit.hex(), "log": s.b.log }))
    }

    /// Sends the stored session log's push to the push target if the box still owes it, under `graftyard-workspace`'s
    /// token, and records the answer (`tb::TaskBox::log_answered`). The box is loaded again after the request, as
    /// `report_base` does.
    async fn push_log(&self) -> Result<()> {
        let Some(s) = self.load().await? else { return Ok(()) };
        if !s.b.log_due() {
            return Ok(());
        }
        let id = s.b.task.id.clone();
        let stored: Option<String> = self.state.storage().get("log").await?;
        let Some(body) = stored.as_deref().and_then(graftyard_git::pack::b64::decode) else {
            // Reported but nothing stored: give it up rather than hold the task.
            let mut s = s;
            s.b.log_answered(Pushed::Refused);
            return self.save(&s).await;
        };
        let host = host(&s.start.route).ok_or_else(|| err("the route names no host"))?.to_owned();
        let target = push_target(&s.start.route).ok_or_else(|| err("the route names no push target"))?;
        let url = format!("https://{host}/{target}.git/git-receive-pack");
        let auth = match self.credential(Cred::Workspace(Scheme::Basic), &s).await? {
            Ok(a) => a.ok_or_else(|| err("no workspace token"))?,
            Err(code) => {
                let Some(mut s) = self.load().await? else { return Ok(()) };
                s.b.unminted(None, code);
                if !s.b.log_due() {
                    self.state.storage().delete("log").await?;
                }
                return self.save(&s).await;
            }
        };
        let h = Headers::new();
        h.set("authorization", &auth)?;
        h.set("content-type", "application/x-git-receive-pack-request")?;
        h.set("accept", "application/x-git-receive-pack-result")?;
        h.set("user-agent", "git/2.56.0 graft-controller")?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(h)
            .with_body(Some(js_sys::Uint8Array::from(body.as_slice()).into()));
        let (status, answer) = match Fetch::Request(Request::new_with_init(&url, &init)?).send().await {
            Ok(mut r) => (Some(r.status_code()), r.bytes().await.unwrap_or_default()),
            Err(_) => (None, Vec::new()),
        };
        let pushed = sl::outcome(&id, &body, status, &answer);
        let Some(mut s) = self.load().await? else { return Ok(()) };
        s.b.log_answered(pushed);
        console_log!(
            "graft-controller: task {} log push to {target}: {status:?} {pushed:?}, now {:?}",
            id.text(),
            s.b.log
        );
        if !s.b.log_due() {
            self.state.storage().delete("log").await?;
        }
        self.save(&s).await
    }

    /// The `Authorization` value for an installation token's `cred`, minting the task's token when none is cached. The
    /// model key is no `Authorization` value (`Cred::model_headers`), and neither it nor `None` gets one. `Err(status)`
    /// is the base's answer to a mint it refused, as for a task it no longer reads live (F145).
    async fn credential(&self, cred: Cred, s: &Stored) -> Result<std::result::Result<Option<String>, u16>> {
        let (scheme, app, inst) = match cred {
            Cred::None | Cred::ModelKey => return Ok(Ok(None)),
            Cred::Agent(sc) => (sc, "AGENT", &s.start.agent),
            Cred::Workspace(sc) => match &s.start.workspace {
                Some(w) => (sc, "WORKSPACE", w),
                None => return Ok(Ok(None)),
            },
        };
        let now = now_ms();
        let cached =
            self.tokens.borrow().iter().find(|t| t.0 == cred && t.2 > now + TOKEN_SLACK_MS).map(|t| t.1.clone());
        let token = match cached {
            Some(t) => t,
            None => {
                let org = s.b.task.base.owner.as_str();
                let (t, exp) = match self.mint(app, inst, &s.b.task.id, &s.start.route, org).await? {
                    Ok(t) => t,
                    Err(code) => return Ok(Err(code)),
                };
                let mut tokens = self.tokens.borrow_mut();
                tokens.retain(|t| t.0 != cred);
                tokens.push((cred, t.clone(), exp));
                t
            }
        };
        Ok(Ok(Some(match scheme {
            Scheme::Bearer => format!("Bearer {token}"),
            Scheme::Basic => {
                format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{token}")))
            }
        })))
    }

    /// A JSON request to the install under `auth`, with `extra` headers: its status and body (`Null` when not JSON).
    async fn call(
        &self,
        method: Method,
        url: &str,
        auth: &str,
        body: Option<&Value>,
        extra: &[(&str, &str)],
    ) -> Result<(u16, Value)> {
        let h = Headers::new();
        h.set("authorization", auth)?;
        h.set("accept", "application/vnd.github+json")?;
        h.set("user-agent", "graft-controller")?;
        for (k, v) in extra {
            h.set(k, v)?;
        }
        if body.is_some() {
            h.set("content-type", "application/json")?;
        }
        let mut init = RequestInit::new();
        init.with_method(method).with_headers(h);
        if let Some(b) = body {
            init.with_body(Some(b.to_string().into()));
        }
        let mut r = Fetch::Request(Request::new_with_init(url, &init)?).send().await?;
        Ok((r.status_code(), r.json().await.unwrap_or(Value::Null)))
    }

    /// A3 step 6, at task start and at each alarm until done (`tb::TaskBox::open_due`): the task's Shared lease on
    /// `**` for an hour, the task's 60-minute cap, since no planner names its paths yet (DECISIONS \"`a3-open`\"), and
    /// its draft pull request, opened at once from an empty commit on the base's default branch. The lease goes under
    /// `graftyard-workspace`'s token in-repo and `graftyard-agent`'s in fork mode, and the push under
    /// `graftyard-workspace`'s, which can push; the draft goes over GraphQL `createPullRequest`
    /// under `graftyard-agent`'s token, the task's App, with the `graftyard_task` claim and `X-Graftyard-Agent-Session`,
    /// so `PrOpened` records `AgentMeta` naming the task. The task's final state releases the lease. A failed step is
    /// logged and tried at the next alarm, up to `OPEN_TRIES`; it never fails the task.
    async fn open_task(&self) -> Result<()> {
        let Some(s) = self.load().await? else { return Ok(()) };
        if !s.b.open_due() {
            return Ok(());
        }
        let id = s.b.task.id.clone();
        let host = host(&s.start.route).ok_or_else(|| err("the route names no host"))?.to_owned();
        let (o, n) = (s.b.task.base.owner.as_str().to_owned(), s.b.task.base.name.as_str().to_owned());
        let api = format!("https://{host}/api/v3/repos/{o}/{n}");
        let session = id.text();
        let ws = match self.credential(Cred::Workspace(Scheme::Bearer), &s).await? {
            Ok(Some(a)) => a,
            _ => return self.opened_fail(&id, "no workspace token").await,
        };
        // The task's Shared lease on the base: under `graftyard-workspace`'s token in-repo, and in fork mode under
        // `graftyard-agent`'s, the task's own App, which may hold it without push (`LeaseView::task_app`), since
        // `graftyard-workspace` is installed on the workspace org and reaches only the fork.
        let mut leased = s.b.leased;
        if !leased {
            let holder = match s.b.task.workspace {
                Workspace::Fork(_) => match self.credential(Cred::Agent(Scheme::Bearer), &s).await? {
                    Ok(Some(a)) => a,
                    _ => return self.opened_fail(&id, "no agent token for the lease").await,
                },
                Workspace::InRepo => ws.clone(),
            };
            let url = format!("https://{host}/api/graftyard/v1/repos/{o}/{n}/leases");
            let body = json!({ "paths": ["**"], "mode": "shared", "ttl_seconds": TASK_WALL.as_secs(),
                               "intent": format!("graftyard task {session}") });
            let (code, v) =
                self.call(Method::Post, &url, &holder, Some(&body), &[("x-graftyard-agent-session", &session)]).await?;
            console_log!("graft-controller: task {session} lease: {code} {}", v["id"]);
            leased = (200..300).contains(&code);
        }
        let draft = if s.b.draft.is_some() { None } else { self.draft(&s, &host, &api, &ws).await? };
        let Some(mut s) = self.load().await? else { return Ok(()) };
        s.b.opened(leased, draft);
        self.save(&s).await
    }

    async fn opened_fail(&self, id: &SessionId, why: &str) -> Result<()> {
        console_log!("graft-controller: task {} open: {why}", id.text());
        let Some(mut s) = self.load().await? else { return Ok(()) };
        s.b.opened(false, None);
        self.save(&s).await
    }

    /// The draft: the base's default branch and its tree over REST, the empty commit pushed as the task's work branch
    /// (`tb::draft_push`), then `createPullRequest`. `None` when a step failed, logged.
    async fn draft(&self, s: &Stored, host: &str, api: &str, ws: &str) -> Result<Option<IssueNumber>> {
        let session = s.b.task.id.text();
        // The base is read under `graftyard-agent`'s token in fork mode, where the workspace token reaches the fork
        // alone, and the fork's node id names the pull request's head repository (`fork-mode`).
        let fork = match &s.b.task.workspace {
            Workspace::Fork(f) => Some(f.clone()),
            Workspace::InRepo => None,
        };
        let read = match fork {
            Some(_) => match self.credential(Cred::Agent(Scheme::Bearer), s).await? {
                Ok(Some(a)) => a,
                _ => return Ok(None),
            },
            None => ws.to_owned(),
        };
        let ws_read = ws;
        let ws = read.as_str();
        let (code, repo) = self.call(Method::Get, api, ws, None, &[]).await?;
        let (Some(branch), Some(node)) = (repo["default_branch"].as_str(), repo["node_id"].as_str()) else {
            console_log!("graft-controller: task {session} draft: repository {code}");
            return Ok(None);
        };
        let (code, c) = self.call(Method::Get, &format!("{api}/commits/{branch}"), ws, None, &[]).await?;
        let parent = c["sha"].as_str().and_then(|x| ObjectId::parse_hex(x.as_bytes()));
        let tree = c["commit"]["tree"]["sha"].as_str().and_then(|x| ObjectId::parse_hex(x.as_bytes()));
        let (Some(parent), Some(tree)) = (parent, tree) else {
            console_log!("graft-controller: task {session} draft: base commit {code}");
            return Ok(None);
        };
        // The push creates the work branch; a retry after an earlier try's push landed is refused as existing, and the
        // pull request then opens from the branch as it stands, so a refused push still goes on to `createPullRequest`,
        // which fails on its own if the branch is missing.
        let work = tb::work_branch(&s.b.task.id);
        let short = work.trim_start_matches("refs/heads/").to_owned();
        let target = push_target(&s.start.route).ok_or_else(|| err("the route names no push target"))?;
        let email = format!("graftyard-workspace[bot]@users.noreply.{host}");
        let who =
            graftyard_git::init::Signature { name: "graftyard-workspace[bot]", email: &email, at: Timestamp(now_ms()) };
        let base = format!("https://{host}/{}/{}", s.b.task.base.owner.as_str(), s.b.task.base.name.as_str());
        let (commit, body) = tb::draft_push(&s.b.task.id, parent, tree, &base, &who);
        let basic = match self.credential(Cred::Workspace(Scheme::Basic), s).await? {
            Ok(Some(a)) => a,
            _ => return Ok(None),
        };
        let h = Headers::new();
        h.set("authorization", &basic)?;
        h.set("content-type", "application/x-git-receive-pack-request")?;
        h.set("accept", "application/x-git-receive-pack-result")?;
        h.set("user-agent", "git/2.56.0 graft-controller")?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(h)
            .with_body(Some(js_sys::Uint8Array::from(body.as_slice()).into()));
        let url = format!("https://{host}/{target}.git/git-receive-pack");
        let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
        let answer = r.bytes().await.unwrap_or_default();
        let refs = graftyard_git::agent::RefPattern::parse(&work).map_err(err)?;
        let ok = acked_pushes(&body, &answer, &refs).iter().any(|(_, h)| *h == commit);
        console_log!("graft-controller: task {session} draft push {}: {} ok {ok}", commit.hex(), r.status_code());
        let agent = match self.credential(Cred::Agent(Scheme::Bearer), s).await? {
            Ok(Some(a)) => a,
            _ => return Ok(None),
        };
        let title = match s.b.task.issue.as_ref() {
            Some(i) => format!("Graftyard task for #{}", i.number.0),
            None => format!("Graftyard task {session}"),
        };
        let origin = format!("https://{host}/{}/{}", s.b.task.base.owner.as_str(), s.b.task.base.name.as_str());
        let body = format!(
            "Draft opened by graftyard-agent for task {session}. Session: {origin}/_graftyard/sessions/{session}"
        );
        let mut input = json!({ "repositoryId": node, "baseRefName": branch, "headRefName": short,
                                "title": title, "body": body, "draft": true });
        if let Some(f) = &fork {
            let url = format!("https://{host}/api/v3/repos/{}/{}", f.owner.as_str(), f.name.as_str());
            let (code, v) = self.call(Method::Get, &url, ws_read, None, &[]).await?;
            let Some(head) = v["node_id"].as_str() else {
                console_log!("graft-controller: task {session} draft: workspace fork {code}");
                return Ok(None);
            };
            input["headRepositoryId"] = json!(head);
        }
        let q = json!({
            "query": "mutation($input: CreatePullRequestInput!) { createPullRequest(input: $input) { pullRequest { number } } }",
            "variables": { "input": input },
        });
        let url = format!("https://{host}/api/graphql");
        let (code, v) =
            self.call(Method::Post, &url, &agent, Some(&q), &[("x-graftyard-agent-session", &session)]).await?;
        let n = v["data"]["createPullRequest"]["pullRequest"]["number"].as_u64().and_then(|n| u32::try_from(n).ok());
        console_log!("graft-controller: task {session} draft: {code} {n:?} {}", v["errors"][0]["message"]);
        Ok(n.map(IssueNumber))
    }

    /// Sends the base's task the state the box reached, if the base has not answered it (`tb::TaskBox::unreported`,
    /// OPEN-QUESTIONS A59): `PATCH /api/graftyard/v1/repos/{owner}/{repo}/tasks/{id}` under `graftyard-agent`'s token,
    /// the task's App. The box is loaded again after the request, as `heartbeat` does, so a report that came in while
    /// it waited is kept; a failed request is left for the next alarm.
    async fn report_base(&self) -> Result<()> {
        let Some(s) = self.load().await? else { return Ok(()) };
        let Some(state) = s.b.unreported() else { return Ok(()) };
        let host = host(&s.start.route).ok_or_else(|| err("the route names no host"))?.to_owned();
        let (o, n) = (s.b.task.base.owner.as_str(), s.b.task.base.name.as_str());
        let url = format!("https://{host}/api/graftyard/v1/repos/{o}/{n}/tasks/{}", s.b.task.id.text());
        let auth = match self.credential(Cred::Agent(Scheme::Bearer), &s).await? {
            Ok(a) => a.ok_or_else(|| err("no agent token"))?,
            Err(code) => {
                let Some(mut s) = self.load().await? else { return Ok(()) };
                s.b.unminted(Some(state), code);
                return self.save(&s).await;
            }
        };
        let h = Headers::new();
        h.set("authorization", &auth)?;
        h.set("accept", "application/vnd.github+json")?;
        h.set("content-type", "application/json")?;
        h.set("user-agent", "graft-controller")?;
        let mut init = RequestInit::new();
        init.with_method(Method::Patch).with_headers(h).with_body(Some(
            json!({ "state": state.as_str(), "pr_number": s.b.draft.map(|n| n.0) }).to_string().into(),
        ));
        let status = match Fetch::Request(Request::new_with_init(&url, &init)?).send().await {
            Ok(r) => r.status_code(),
            Err(e) => {
                console_log!("graft-controller: task {} PATCH {}: {e}", s.b.task.id.text(), state.as_str());
                return Ok(());
            }
        };
        console_log!("graft-controller: task {} PATCH {}: {status}", s.b.task.id.text(), state.as_str());
        let Some(mut s) = self.load().await? else { return Ok(()) };
        s.b.answered(state, status);
        self.save(&s).await
    }

    /// One installation token of `app` (`AGENT` or `WORKSPACE`) for `inst.repo`, claimed for the task, or the base's
    /// 4xx refusing it.
    async fn mint(
        &self,
        app: &str,
        inst: &Inst,
        task: &SessionId,
        route: &Route,
        org: &str,
    ) -> Result<std::result::Result<(String, u64), u16>> {
        let (status, _, v) = self.mint_answer(app, inst, task, route, org).await?;
        match (status, v["token"].as_str()) {
            (201, Some(t)) => Ok(Ok((t.to_string(), now_ms() + 3_600_000))),
            (code @ 400..500, _) => {
                console_log!("graft-controller: task {} {app} access_tokens: {code} {}", task.text(), v["message"]);
                Ok(Err(code))
            }
            (code, _) => Err(err(format!("{app} access_tokens: {code} {}", v["message"]))),
        }
    }

    /// The workspace token a fork-mode box's first start waits for (F319), as `TokenAnswer` reads the base's answer;
    /// a minted one is cached for the credentials the Sandbox and the host use next. A request that did not reach the
    /// base is a failed try.
    async fn workspace_token(&self, s: &Stored, installation: i64) -> tb::TokenAnswer {
        let inst = Inst { installation, repo: s.start.agent.repo.clone() };
        let org = s.b.task.base.owner.as_str();
        let (status, retry, v) = match self.mint_answer("WORKSPACE", &inst, &s.b.task.id, &s.start.route, org).await {
            Ok(a) => a,
            Err(e) => return tb::TokenAnswer::Failed(format!("graftyard-workspace token: {e}")),
        };
        let message = v["message"].as_str().unwrap_or("");
        console_log!("graft-controller: task {} WORKSPACE access_tokens: {status} {message:?}", s.b.task.id.text());
        let answer = tb::TokenAnswer::of(status, retry.as_deref(), message);
        if let (tb::TokenAnswer::Granted, Some(t)) = (&answer, v["token"].as_str()) {
            let exp = now_ms() + 3_600_000;
            let mut tokens = self.tokens.borrow_mut();
            tokens.retain(|c| !matches!(c.0, Cred::Workspace(_)));
            for sc in [Scheme::Bearer, Scheme::Basic] {
                tokens.push((Cred::Workspace(sc), t.to_string(), exp));
            }
        }
        answer
    }

    /// The base's answer to one installation token of `app` for `inst.repo`, claimed for the task: its status, its
    /// `retry-after` header, and its body (`Null` when not JSON).
    async fn mint_answer(
        &self,
        app: &str,
        inst: &Inst,
        task: &SessionId,
        route: &Route,
        org: &str,
    ) -> Result<(u16, Option<String>, Value)> {
        let jwt = app_jwt(&self.env, app, self.slots().await?, org).await?;
        let host = host(route).ok_or_else(|| err("the route names no host"))?;
        let h = Headers::new();
        h.set("authorization", &format!("Bearer {jwt}"))?;
        h.set("accept", "application/vnd.github+json")?;
        h.set("content-type", "application/json")?;
        h.set("user-agent", "graft-controller")?;
        let body = json!({ "repositories": [inst.repo], "graftyard_task": task.text() });
        let mut init = RequestInit::new();
        init.with_method(Method::Post).with_headers(h).with_body(Some(body.to_string().into()));
        let url = format!("https://{host}/api/v3/app/installations/{}/access_tokens", inst.installation);
        let mut r = Fetch::Request(Request::new_with_init(&url, &init)?).send().await?;
        let retry = r.headers().get("retry-after")?;
        let v: Value = r.json().await.unwrap_or(Value::Null);
        Ok((r.status_code(), retry, v))
    }
}

impl DurableObject for TaskBox {
    fn new(state: State, env: Env) -> Self {
        TaskBox { state, env, tokens: RefCell::default(), pushing: Default::default() }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        if let Some(p) = req.headers().get(PROPS_HEADER)? {
            let props: Props = serde_json::from_str(&p).map_err(err)?;
            return self.outbound(req, props).await;
        }
        match (req.method(), req.path().as_str()) {
            // Storage only, no other I/O, so no other request runs in between: a `cancelled` delivery that came first
            // (its `CANCELLED_FIRST` mark) is final, and the box is stored `Cancelled` and never starts.
            (Method::Post, "/start") => {
                let slots = request_slots(&req);
                let start: Start = req.json().await?;
                if self.load().await?.is_some() {
                    return reply(409, json!({ "message": "this task has a box" }));
                }
                self.save_slots(slots).await?;
                let first = self.state.storage().get::<bool>(CANCELLED_FIRST).await?.unwrap_or(false);
                let b = tb::TaskBox::queued(start.task.clone(), first, now_ms());
                let s = Stored { b, start };
                self.save(&s).await?;
                if s.b.start_due() {
                    self.arm(Duration::ZERO).await?;
                }
                console_log!("graft-controller: task {} stored {:?}", s.b.task.id.text(), s.b.task.state);
                reply(202, json!({ "state": s.b.task.state }))
            }
            (Method::Post, "/base") => {
                let Some(mut s) = self.load().await? else { return reply(404, json!({ "message": "no box" })) };
                let body: Value = req.json().await?;
                let Some(state) = body["state"].as_str().and_then(TaskApiState::parse) else {
                    return reply(422, json!({ "message": "no task state" }));
                };
                let act = s.b.on(Input::Base { state }, now_ms()).map_err(err)?;
                self.save(&s).await?;
                self.act(&act, &s).await?;
                // A resume is started by the alarm, once the org grants a slot (`queued_start`).
                if s.b.start_due() {
                    self.arm(Duration::ZERO).await?;
                }
                console_log!("graft-controller: task {} base {}: {:?}", s.b.task.id.text(), state.as_str(), act);
                reply(200, json!({ "state": s.b.task.state }))
            }
            // Storage only, as `/start`. The next alarm stops a running container; a start running in the alarm finds
            // the box final after its launch and stops the container it began (`after_start`).
            (Method::Get, "/cancel") => {
                let Some(mut s) = self.load().await? else {
                    self.state.storage().put(CANCELLED_FIRST, true).await?;
                    let id = self.state.id().name().unwrap_or_default();
                    console_log!("graft-controller: task {id} cancelled before its box");
                    return reply(202, json!({ "state": "Cancelled", "box": false }));
                };
                s.b.cancel();
                self.save(&s).await?;
                self.arm(Duration::ZERO).await?;
                console_log!("graft-controller: task {} cancelled", s.b.task.id.text());
                reply(202, json!({ "state": s.b.task.state }))
            }
            // F146: a `graftyard-insights` check run on this task's head, from `worker.rs`'s `check_run` intake.
            (Method::Post, "/verdict") => {
                let Some(mut s) = self.load().await? else { return reply(404, json!({ "message": "no box" })) };
                let v: tb::Verdict = req.json().await?;
                let kept = s.b.verdict(v);
                self.save(&s).await?;
                reply(202, json!({ "kept": kept }))
            }
            (Method::Get, "/status") => {
                let running = self.container().map(|c| c.running()).unwrap_or(false);
                let b = self.load().await?.map(|s| s.b);
                let pushing = self.pushing.get();
                reply(200, json!({ "box": b, "running": running, "version": version(&self.env), "pushing": pushing }))
            }
            // LM-3's kill row, test installs only: destroy the Sandbox as a crash would, leaving the box to find it
            // stopped at its next alarm.
            #[cfg(feature = "test-faults")]
            (Method::Post, "/_kill") => {
                let c = self.container()?;
                let was = c.running();
                if was {
                    c.destroy(None).await?;
                }
                let b = self.load().await?.map(|s| s.b);
                reply(200, json!({ "killed": was, "pushing": self.pushing.get(), "at": now_ms(), "box": b }))
            }
            // LM-3's kill row, test installs only: replay a report and an outbound request as the Sandbox `sandbox`
            // would send them, through the same `outbound` path `Outbound` hands the box, so a killed Sandbox's late
            // traffic is refused, counted, and logged by the product code.
            #[cfg(feature = "test-faults")]
            (Method::Post, "/_late") => {
                let body: Value = req.json().await?;
                let sandbox = SandboxId(body["sandbox"].as_str().ok_or_else(|| err("no sandbox"))?.into());
                let mut out = Vec::new();
                for (method, url, payload) in [
                    ("POST", format!("https://{REPORT_HOST}/report"), Some(json!("Finished").to_string())),
                    ("GET", body["url"].as_str().unwrap_or("https://example.invalid/").to_string(), None),
                ] {
                    let mut init = RequestInit::new();
                    init.with_method(Method::from(method.to_string()));
                    if let Some(p) = payload {
                        init.with_body(Some(p.into()));
                    }
                    let r =
                        self.outbound(Request::new_with_init(&url, &init)?, Props { sandbox: sandbox.clone() }).await?;
                    out.push(json!({ "url": url, "status": r.status_code() }));
                }
                let b = self.load().await?.map(|s| s.b);
                reply(200, json!({ "replayed": out, "box": b }))
            }
            _ => reply(404, json!({ "message": "Not Found" })),
        }
    }

    async fn alarm(&self) -> Result<Response> {
        if let Err(e) = self.heartbeat().await {
            console_error!("graft-controller: alarm: {e}");
            self.arm(HEARTBEAT).await?;
        }
        Response::ok("ok")
    }
}
