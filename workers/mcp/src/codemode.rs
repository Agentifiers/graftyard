//! Code Mode on `/codemode` (`design/AGENT-LAYER.md`, Shape, `CodeMode`; `build/BUILD-PLAN.md`, AM4-WP3;
//! `decisions/DECISIONS.md`, "`codemode-own-lane`"). The same MCP door and the same two protocol lanes as `/`
//! (`crate::rpc`), with two tools in place of the static toolsets:
//!
//! - **`search`** runs model code in a Dynamic Worker with the GHES 3.22 operations under `/repos/{owner}/{repo}`
//!   (`ghes-3.22-repos.json`, written by `spec.py`) and no capability at all.
//! - **`execute`** runs model code in a Dynamic Worker whose only capability is `codemode.request(method, path, body)`.
//!   Each request goes through `deny` (the tool deny-list `call` keeps: the grant's repositories, repository REST paths
//!   only, and the write scope) and then to the edge with the scoped `upstream`, which the model code never sees, so
//!   rulesets, `decide`, and `Authz` rule as they do for every tool.
//!
//! **The gate.** A token is served only while its repositories' owner is an org whose `OrgPolicy.code_mode` is on,
//! read through `GET /api/graftyard/v1/orgs/{org}/agents` with the `Graftyard MCP` client credentials and kept for
//! `POLICY_TTL_MS`, so turning it off refuses new calls within that. A user's repositories answer 404 there and never
//! get Code Mode. Every request to `/codemode` passes the gate, `tools/list` included.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64S;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::flow::Env;
use crate::tools::{AGENT_MEDIA_TYPE, Answer, ToolError, trusted};
use crate::{McpToken, Sealed, WriteScope};

/// How long an org's `code_mode` read is kept: LF-18's "refused within 60 s of turning it off" [guess, the design's].
pub const POLICY_TTL_MS: u64 = 60_000;
/// The longest model code one call takes [guess].
pub const CODE_MAX_BYTES: usize = 64 * 1024;
/// The longest result one call returns to the client [guess: a tool result past this fills a model's context].
pub const RESULT_MAX_BYTES: usize = 256 * 1024;
/// GitHub's published GHES 3.22 description, cut to the paths `codemode.request()` takes (`spec.py`).
pub const SPEC: &str = include_str!("ghes-3.22-repos.json");

/// What a Dynamic Worker runs: which tool, the model's code, and for `execute` the sealed access token and the version
/// override that the capability's calls carry back to `request`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    Search { code: String },
    Execute { code: String, bearer: String },
}

/// What an org's policy read said, kept per org for `POLICY_TTL_MS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Policy {
    On,
    Off,
    /// The owner is no org (404): a user's repositories.
    NotAnOrg,
}

/// The owner every repository of the grant shares (`crate::parse_repos` keeps them to one).
fn owner(tok: &McpToken) -> Option<&str> {
    tok.repos.first().and_then(|r| r.split_once('/')).map(|(o, _)| o)
}

/// Whether `tok` may use Code Mode now: `Ok` to serve, else the answer.
pub async fn gate<E: Env>(e: &E, tok: &McpToken) -> Result<(), (u16, &'static str, &'static str)> {
    let off = (403, "code_mode_off", "Code Mode is off for this organization");
    let Some(org) = owner(tok) else { return Err(off) };
    let now = e.now();
    let p = match e.policy_cached(org, now) {
        Some(p) => p,
        None => {
            let (id, secret) = e.client();
            let auth = format!("Basic {}", B64S.encode(format!("{id}:{secret}")));
            let path = format!("/api/graftyard/v1/orgs/{}/agents", seg(org));
            let headers = [("authorization", auth), ("accept", "application/json".to_owned())];
            let a = e.edge_answer("GET", &path, &headers, None).await.map_err(|_| unread())?;
            let p = match a.status {
                200 => match serde_json::from_slice::<Value>(&a.body).ok().and_then(|v| v["code_mode"].as_bool()) {
                    Some(true) => Policy::On,
                    Some(false) => Policy::Off,
                    None => return Err(unread()),
                },
                404 => Policy::NotAnOrg,
                _ => return Err(unread()),
            };
            e.policy_keep(org, p, now + POLICY_TTL_MS);
            p
        }
    };
    match p {
        Policy::On => Ok(()),
        Policy::Off => Err(off),
        Policy::NotAnOrg => Err((403, "code_mode_off", "Code Mode is only for an organization's repositories")),
    }
}

fn unread() -> (u16, &'static str, &'static str) {
    (503, "temporarily_unavailable", "the organization's Code Mode setting could not be read; retry")
}

/// `tools/list` on `/codemode`.
pub fn list() -> Vec<Value> {
    let code = |d: &str| json!({ "type": "object", "properties": { "code": { "type": "string", "description": d } }, "required": ["code"] });
    vec![
        json!({ "name": "search",
            "description": "Search the GHES 3.22 REST operations this connection can call. `code` is the body of an \
                async JavaScript function with `spec` in scope: `{version, prefix, operations: [{method, path, \
                operationId, summary, tags, parameters, body, bodyRequired}]}`, every operation under \
                /repos/{owner}/{repo}. Return what you need, for example the operations whose summary mentions \
                \"label\". It has no network.",
            "inputSchema": code("The body of an async function, with `spec` in scope") }),
        json!({ "name": "execute",
            "description": "Run JavaScript against this connection's repositories. `code` is the body of an async \
                function with `codemode` in scope, whose only method is `await codemode.request(method, path, \
                body?)`, returning `{status, body}`. `path` is `spec.prefix` plus an operation's path with owner and \
                repo filled in, such as /api/v3/repos/acme/app/issues?state=open, or a /api/graftyard/v1/repos/... \
                path. Text fields come back as the trust view shows them. Approve and merge need the \
                write_approve_merge grant; a read grant may only GET. It has no other network. Return the result.",
            "inputSchema": code("The body of an async function, with `codemode` in scope") }),
    ]
}

/// A `tools/call` on `/codemode`: the tool's result, or the `ToolError` it fails with.
pub async fn call<E: Env>(e: &E, name: &str, args: &Value, bearer: &str) -> Result<Value, ToolError> {
    let Some(code) = args.get("code").and_then(Value::as_str) else {
        return Err(err(422, "code is required"));
    };
    if code.len() > CODE_MAX_BYTES {
        return Err(err(413, &format!("code over {CODE_MAX_BYTES} bytes")));
    }
    let run = match name {
        "search" => Run::Search { code: code.to_owned() },
        "execute" => Run::Execute { code: code.to_owned(), bearer: bearer.to_owned() },
        _ => return Err(err(404, &format!("no tool {name}"))),
    };
    let out = e.run_code(&run).await.map_err(|why| err(502, &format!("the Dynamic Worker failed: {why}")))?;
    if out["ok"].as_bool() != Some(true) {
        return Err(err(400, out["error"].as_str().unwrap_or("the code threw")));
    }
    let result = out.get("result").cloned().unwrap_or(Value::Null);
    if result.to_string().len() > RESULT_MAX_BYTES {
        return Err(err(413, &format!("the result is over {RESULT_MAX_BYTES} bytes; return less")));
    }
    Ok(result)
}

fn err(status: u16, message: &str) -> ToolError {
    ToolError { status, message: message.into(), retry_after_s: None, rate: None }
}

/// One `codemode.request()` from an `execute` Worker, as the capability hands it over.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Request {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub body: Option<Value>,
}

/// `codemode.request()`: `bearer` must still open as an access token of this server for this audience, `deny` must
/// pass it, and then it goes to the edge with the token's `upstream`, asking for the trust view. Answers
/// `{status, body}`, a refusal `{status: 403, body: {message, refused_by}}` with no edge call.
pub async fn request<E: Env>(e: &E, bearer: &str, r: &Request) -> Value {
    let Some(tok) = e.sealer().open::<McpToken>(Sealed::Access, bearer) else {
        return json!({ "status": 401, "body": { "message": "not a token this server issued" } });
    };
    if tok.aud.0.as_ref() != format!("{}/", e.origin()) || tok.exp <= e.now() {
        return json!({ "status": 401, "body": { "message": "the token expired or is for another server" } });
    }
    let method = r.method.to_ascii_uppercase();
    if let Some(why) = deny(&method, &r.path, r.body.as_ref(), &tok) {
        return json!({ "status": 403, "body": { "message": why, "refused_by": "graft-mcp deny-list" } });
    }
    let mut h = vec![("authorization", format!("Bearer {}", tok.upstream)), ("accept", AGENT_MEDIA_TYPE.to_owned())];
    let body = r.body.as_ref().map(|b| {
        h.push(("content-type", "application/json".to_owned()));
        b.to_string().into_bytes()
    });
    match e.edge_answer(&method, &r.path, &h, body).await {
        Ok(Answer { status, body, .. }) => {
            let v = if body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into()))
            };
            json!({ "status": status, "body": trusted(v) })
        }
        Err(why) => json!({ "status": 502, "body": { "message": why } }),
    }
}

/// The tool deny-list (Shape, `WriteScope`; M0-WP13's `codeModeDenied`, `tests/m0/src/agent/mcp.ts`): why a request
/// is refused before it reaches the edge, or `None`. The host enforces the write scope again from the scoped token's
/// row; this is the first of the two layers.
///
/// - Only `GET`, `POST`, `PUT`, `PATCH`, and `DELETE`, on `/api/v3/repos/{owner}/{repo}` or
///   `/api/graftyard/v1/repos/{owner}/{repo}` for a repository of the grant, with no `..`, `//`, `\`, or encoded
///   slash or dot before the repository's own path, so no GraphQL, user, org, or other repository.
/// - `Read` may only `GET`.
/// - Without `WriteApproveMerge`: no `APPROVE` review (on create or as a pending review's event), no merge
///   (`PUT .../pulls/{n}/merge`, `POST .../merges`), no auto-merge, and no update of an existing ref, which can move a
///   base branch to a pull request's head and so merge it [inference: the design names ref updates that would merge an
///   agent PR; telling which do needs the PR heads, so every update of an existing ref is refused].
pub fn deny(method: &str, path: &str, body: Option<&Value>, tok: &McpToken) -> Option<String> {
    if !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Some(format!("method {method} is not served"));
    }
    let p = path.split(['?', '#']).next().unwrap_or_default();
    let Some(rest) = ["/api/v3/repos/", "/api/graftyard/v1/repos/"].iter().find_map(|b| p.strip_prefix(b)) else {
        return Some(format!("path {p} is not a repository REST path"));
    };
    let mut it = rest.splitn(3, '/');
    let (o, r, tail) = (it.next().unwrap_or_default(), it.next().unwrap_or_default(), it.next());
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    if !plain(o) || !plain(r) || o.starts_with('.') || r == ".." {
        return Some(format!("path {p} does not name a repository"));
    }
    let full = format!("{o}/{r}");
    if !tok.repos.iter().any(|g| g.eq_ignore_ascii_case(&full)) {
        return Some(format!("{full} is not a repository of this grant"));
    }
    let tail = tail.map(|t| format!("/{t}")).unwrap_or_default();
    if p.contains("..") || p.contains("//") || p.contains('\\') || path.contains('#') {
        return Some("path is not normalized".into());
    }
    if method == "GET" {
        return None;
    }
    match tok.write {
        WriteScope::Read => return Some("this grant is read-only".into()),
        WriteScope::WriteApproveMerge => return None,
        WriteScope::Write => {}
    }
    let segs: Vec<&str> = tail.split('/').skip(1).collect();
    let num = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let event = body.and_then(|b| b.get("event")).and_then(Value::as_str).map(str::to_ascii_uppercase);
    let approve = event.as_deref() == Some("APPROVE");
    let refuse = match segs.as_slice() {
        ["pulls", n, "reviews"] if num(n) && approve => Some("approve needs the write_approve_merge grant"),
        ["pulls", n, "reviews", r, "events"] if num(n) && num(r) && approve => {
            Some("approve needs the write_approve_merge grant")
        }
        ["pulls", n, "merge"] if num(n) => Some("merge needs the write_approve_merge grant"),
        ["pulls", n, "auto-merge"] if num(n) => Some("auto-merge needs the write_approve_merge grant"),
        ["merges"] => Some("merge needs the write_approve_merge grant"),
        ["git", "refs", ..] if method == "PATCH" => {
            Some("updating an existing ref can merge a pull request: it needs the write_approve_merge grant")
        }
        _ => None,
    };
    refuse.map(str::to_owned)
}

/// One path segment, percent-encoded.
fn seg(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>().replace('+', "%20")
}
