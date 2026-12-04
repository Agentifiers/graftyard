//! The Workers host for `intake` (`design/AGENT-LAYER.md`, Shape, "Controller"; journey A3 step 2). Bindings:
//!
//! - `WEBHOOK_SECRET`, the Secrets Store binding of the `graftyard-agent` webhook secret `graftyard agents init` stored
//!   in the agents account's store. Read once per isolate and kept there.
//! - `VERSION`, the version metadata binding: a request from `graft-agents-front` (`x-graftyard-agents-front`) gets the
//!   version that ran as `x-graftyard-controller-version` on every response, which `graft-agents-front` checks against
//!   its `ControllerPointer` pin.
//! - `STATUS_TOKEN`, a Worker secret: `GET /_controller/status` with it as `x-controller-token` answers this version,
//!   the isolate's counts, and its last `RECENT_MAX` accepted deliveries. Without it the route does not exist.
//!   Under `TENANT_KEYS=on` (M7-WP3), `POST /_controller/tenant/{org}` with it answers the org's tenant keys' public
//!   halves from its `OrgSlots` (`orgslots.rs`, `/tenant/keys`), drawing them the first time, for `graftyard agents
//!   tenant`; without `TENANT_KEYS` it does not exist either. A test-faults build also answers
//!   `POST /_controller/tenant-jwt/{org}` (a JWT the org's keys signed, as a `TaskBox` gets one) and
//!   `POST /_controller/tenant-wipe/{org}` (the org's `OrgSlots` storage deleted, F245), each with the token.
//!
//! Every `POST` is a webhook: 202 `{"accepted": event}`, 200 `{"duplicate": true}`, or the refusal's status. A
//! `graftyard_task` delivery answers as its task's `TaskBox` does (`taskbox::deliver`). An `issues.edited` or
//! `issues.assigned` delivery hands the base's state of the issue's open tasks to their boxes (`taskbox::follow`, the
//! host pause), and one naming `graftyard-agent[bot]` on an issue with no open task answers as the task create it sends
//! does (`taskbox::assigned`). A `check_run` delivery of `graftyard-insights`' overlap or provenance check on a
//! Graftyard-run task's ref goes to that task's box, which the harness reads (F146). No request path calls the
//! Cloudflare API, and nothing logs a body or a secret.

use std::cell::RefCell;
use std::collections::VecDeque;

use serde_json::json;
use worker::*;

use crate::{Intake, Seen, assigns_app_bot, intake};

/// The header `graft-agents-front` sends on each request it forwards, and the version report it reads back.
const FRONT_HEADER: &str = "x-graftyard-agents-front";
const VERSION_HEADER: &str = "x-graftyard-controller-version";
const STATUS_PATH: &str = "/_controller/status";
const TENANT_PATH: &str = "/_controller/tenant/";
/// How many accepted deliveries the status route lists.
const RECENT_MAX: usize = 20;

#[derive(Default)]
struct Counts {
    accepted: u64,
    duplicate: u64,
    refused: u64,
    /// (event, action, delivery), newest last.
    recent: VecDeque<(String, Option<String>, String)>,
}

thread_local! {
    static SECRET: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    static SEEN: RefCell<Seen> = RefCell::new(Seen::default());
    static COUNTS: RefCell<Counts> = RefCell::new(Counts::default());
}

/// The webhook secret, from the isolate's cache or the Secrets Store. `None` when the binding is missing or empty.
async fn secret(env: &Env) -> Option<Vec<u8>> {
    if let Some(s) = SECRET.with(|s| s.borrow().clone()) {
        return Some(s);
    }
    let s = env.secret_store("WEBHOOK_SECRET").ok()?.get().await.ok()??.into_bytes();
    if s.is_empty() {
        return None;
    }
    SECRET.with(|c| *c.borrow_mut() = Some(s.clone()));
    Some(s)
}

fn reply(status: u16, body: serde_json::Value) -> Result<Response> {
    Ok(Response::from_json(&body)?.with_status(status))
}

/// Whether the request carries `STATUS_TOKEN`; false while none is set.
fn operator(env: &Env, req: &Request) -> Result<bool> {
    let token = env.secret("STATUS_TOKEN").map(|s| s.to_string()).ok();
    Ok(token.is_some() && req.headers().get("x-controller-token")? == token)
}

/// `POST /_controller/tenant/{org}`: the org's `OrgSlots` keys' public halves (`orgslots.rs`, `/tenant/keys`).
async fn tenant(env: &Env, org: &str) -> Result<Response> {
    if org.is_empty() || !org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return reply(422, json!({ "message": "an org login" }));
    }
    let stub = env.durable_object("ORGSLOTS")?.get_by_name(&org.to_ascii_lowercase())?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post).with_body(Some("{}".into()));
    stub.fetch_with_request(Request::new_with_init("https://orgslots/tenant/keys", &init)?).await
}

fn status(env: &Env, req: &Request, version: Option<String>) -> Result<Response> {
    if !operator(env, req)? {
        return reply(404, json!({ "message": "Not Found" }));
    }
    let body = COUNTS.with(|c| {
        let c = c.borrow();
        let recent: Vec<_> = c
            .recent
            .iter()
            .map(|(event, action, delivery)| json!({ "event": event, "action": action, "delivery": delivery }))
            .collect();
        json!({ "version": version, "accepted": c.accepted, "duplicate": c.duplicate, "refused": c.refused,
                "recent": recent })
    });
    reply(200, body)
}

async fn webhook(mut req: Request, env: &Env) -> Result<Response> {
    let Some(secret) = secret(env).await else {
        // A missing secret refuses every delivery; GitHub's automatic retries bring them back once it is bound.
        return reply(503, json!({ "message": "graft-controller is not configured" }));
    };
    let slots = crate::taskbox::request_slots(&req);
    let body = req.bytes().await?;
    let h = req.headers();
    let headers = |name: &str| h.get(name).ok().flatten();
    if cfg!(feature = "test-bad") && crate::verify(&secret, &body, headers("x-hub-signature-256").as_deref()) {
        return reply(500, json!({ "message": "test-bad controller" }));
    }
    let out = SEEN.with(|s| intake(&secret, &headers, &body, &mut s.borrow_mut()));
    COUNTS.with(|c| {
        let mut c = c.borrow_mut();
        match out {
            Intake::Accepted { ref event, ref action, ref delivery } => {
                c.accepted += 1;
                if c.recent.len() == RECENT_MAX {
                    c.recent.pop_front();
                }
                c.recent.push_back((event.clone(), action.clone(), delivery.clone()));
            }
            Intake::Duplicate => c.duplicate += 1,
            Intake::Refused(..) => c.refused += 1,
        }
    });
    match out {
        // The first-party delivery starts or stops the task's `TaskBox`; it reaches no one else (`intake` checked it
        // was signed with `graftyard-agent`'s secret).
        Intake::Accepted { event, .. } if event == graftyard_git::hooks::TASK_EVENT => {
            let payload: serde_json::Value = serde_json::from_slice(&body)?;
            crate::taskbox::deliver(env, &payload, slots).await
        }
        // An issue edited or assigned: its open tasks' boxes follow the base, which may have paused or resumed them
        // (`taskbox::follow`). Assigned to `graftyard-agent`'s bot with no open task: the controller's one task
        // create (`taskbox::assigned`).
        Intake::Accepted { event, action: Some(a), .. } if event == "issues" && (a == "assigned" || a == "edited") => {
            let payload: serde_json::Value = serde_json::from_slice(&body)?;
            let open = crate::taskbox::follow(env, &payload, slots).await?;
            let agent = env.var("AGENT_APP_ID").ok().and_then(|v| v.to_string().parse().ok());
            if a == "assigned" && agent.is_some_and(|id| assigns_app_bot(&payload, id)) && open == 0 {
                crate::taskbox::assigned(env, &payload, slots).await
            } else {
                reply(202, json!({ "accepted": event, "followed": open }))
            }
        }
        // F146 (A3 step 8): a `graftyard-insights` verdict on a Graftyard-run task's ref goes to that task's box, which
        // the running harness reads at `controller.graftyard.internal/verdicts`. The payload's `pull_requests` is `[]`,
        // so the ref comes from `external_id` (`graftyard_git::taskbox::verdict_of`).
        Intake::Accepted { event, .. } if event == "check_run" => {
            let payload: serde_json::Value = serde_json::from_slice(&body)?;
            let Some((task, v)) = graftyard_git::taskbox::verdict_of(&payload) else {
                return reply(202, json!({ "accepted": event }));
            };
            let stub = env.durable_object("TASKBOX")?.get_by_name(&task.text())?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post).with_body(Some(serde_json::to_string(&v)?.into()));
            let code =
                stub.fetch_with_request(Request::new_with_init("https://taskbox/verdict", &init)?).await?.status_code();
            reply(202, json!({ "accepted": event, "task": task.text(), "box": code }))
        }
        Intake::Accepted { event, .. } => reply(202, json!({ "accepted": event })),
        Intake::Duplicate => reply(200, json!({ "duplicate": true })),
        Intake::Refused(code, why) => reply(code, json!({ "message": why })),
    }
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    let front = req.headers().has(FRONT_HEADER)?;
    let version = env.get_binding::<WorkerVersionMetadata>("VERSION").map(|v| v.id()).ok();
    #[cfg(feature = "test-faults")]
    if let Some(r) = box_fault(&env, &req).await? {
        return Ok(r);
    }
    let tenant_keys = env.var("TENANT_KEYS").is_ok_and(|v| v.to_string() == "on");
    let resp = match req.method() {
        Method::Get if req.path() == STATUS_PATH => status(&env, &req, version.clone())?,
        Method::Post if tenant_keys && req.path().starts_with(TENANT_PATH) && operator(&env, &req)? => {
            tenant(&env, &req.path()[TENANT_PATH.len()..]).await?
        }
        // tenantbed only: a JWT the org's `OrgSlots` signed, as a `TaskBox` gets one, so the bed sends what the box
        // would.
        #[cfg(feature = "test-faults")]
        Method::Post if tenant_keys && req.path().starts_with("/_controller/tenant-jwt/") && operator(&env, &req)? => {
            let org = req.path()["/_controller/tenant-jwt/".len()..].to_ascii_lowercase();
            let stub = env.durable_object("ORGSLOTS")?.get_by_name(&org)?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post).with_body(Some(req.clone()?.text().await?.into()));
            stub.fetch_with_request(Request::new_with_init("https://orgslots/tenant/jwt", &init)?).await?
        }
        // F245's row: the org's `OrgSlots` storage deleted, as a lost object's would be.
        #[cfg(feature = "test-faults")]
        Method::Post if tenant_keys && req.path().starts_with("/_controller/tenant-wipe/") && operator(&env, &req)? => {
            let org = req.path()["/_controller/tenant-wipe/".len()..].to_ascii_lowercase();
            let stub = env.durable_object("ORGSLOTS")?.get_by_name(&org)?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post).with_body(Some("{}".into()));
            stub.fetch_with_request(Request::new_with_init("https://orgslots/tenant/wipe", &init)?).await?
        }
        Method::Post => webhook(req, &env).await?,
        _ => reply(405, json!({ "message": "Method Not Allowed" }))?,
    };
    // The version report `graft-agents-front` asked for: it checks it against its `ControllerPointer` pin. A
    // `graftyard_task` delivery's response is its `TaskBox`'s, whose headers are immutable, so the report goes on a
    // copy of them (F144).
    if front && let Some(v) = &version {
        let h = resp.headers().clone();
        h.set(VERSION_HEADER, v)?;
        return Ok(resp.with_headers(h));
    }
    Ok(resp)
}

/// LM-3's kill row, test installs only: `/_controller/box/{task}/{status|_kill|_late}` with `x-controller-token` goes
/// to that task's `TaskBox` (`taskbox.rs`), so the row can read a box, destroy its Sandbox, and replay a killed
/// Sandbox's traffic. `None` for any other path or without the token.
#[cfg(feature = "test-faults")]
async fn box_fault(env: &Env, req: &Request) -> Result<Option<Response>> {
    let path = req.path();
    let Some(rest) = path.strip_prefix("/_controller/box/") else { return Ok(None) };
    let token = env.secret("STATUS_TOKEN").map(|s| s.to_string()).ok();
    if token.is_none() || req.headers().get("x-controller-token")? != token {
        return Ok(None);
    }
    let Some((task, what)) = rest.split_once('/') else { return Ok(None) };
    let stub = env.durable_object("TASKBOX")?.get_by_name(task)?;
    let mut init = RequestInit::new();
    init.with_method(req.method());
    if req.method() == Method::Post {
        init.with_body(Some(req.clone()?.text().await?.into()));
    }
    let url = match what {
        "status" => "https://taskbox/status",
        "_kill" => "https://taskbox/_kill",
        "_late" => "https://taskbox/_late",
        _ => return Ok(None),
    };
    Ok(Some(stub.fetch_with_request(Request::new_with_init(url, &init)?).await?))
}
