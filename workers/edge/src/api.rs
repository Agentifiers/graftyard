//! REST, GraphQL, LFS, uploads, and codeload on the edge (`build/BUILD-PLAN.md`, M2-WP2 and M2-WP4): `crates/api`'s
//! handlers over a repository's tiers, read through `fresh` on its group.
//!
//! - A read is one `{"q": {"rows": true}}` read of the repository's leader: both tiers at one index, loaded into
//!   `MemStore`s and read through `graftyard_api::view::Repo`. A repository over `hosted::ROWS_MAX` rows answers 503.
//! - The `Directory` is `hosted::HostedDir`: the owner's `Authz` fold, read as a `dep` through `fresh`, the owner's
//!   login from the path, every other account's login from its `AccountLogin` row on its `account_shard` (F50), and
//!   the signed-in account from its token.
//! - A write is an `IssueCall` committed through `commit_hedged`. Its leader renders the reply from the `&Acked` over
//!   its own tiers (`hosted::render_ok`), and the edge adds only the cross-cutting headers (`graftyard_wire::finish`).
//!   The edge sends one only once `FormatsEnable` has enabled `REPO_FORMAT_ISSUES`; until then a write answers 503.
//! - Upload and LFS transfer bytes go to the placement's buckets through `BlobStore::place`, and are read back through
//!   `BlobStore::read`. LFS `verify` and the asset upload commit an `IssueCall` naming the `BlobRef`; the leader
//!   rebuilds the `DurableBlob` with `BlobStore::confirm` before it decides (BF-25).
//! - `DELETE /git/refs/{ref}` is a `Push`, M1's write path.
//! - A merge (`mergePullRequest`, `PUT /pulls/{n}/merge`) reads `merge_request` from the fresh core tier, asks the
//!   leader site's shard of the network for the `MergePlan` (`GitCacheShard::merge`, the container's `/merge` with
//!   `method`), and
//!   commits `Merge` as a `MergeCall`; `enqueuePullRequest`, `enablePullRequestAutoMerge` on a queued base, and
//!   `dequeuePullRequest` commit a `QueueOp`. All are format 32.4, sent only once `FormatsEnable` enabled it.

use graftyard_api::exec::Request as Gql;
use graftyard_api::hosted::{CommandSpec, HostedDir, MergeOf, Render, TierRows, What, WireReply};
use graftyard_api::view::{Repo as View, RepoRef};
use graftyard_api::{graphql, lfs, release, rest};
use graftyard_fold::MemStore;
use graftyard_git::blob::{ArchiveFormat, ArchiveRequest, Archiver, BlobRef, BlobStore};
use graftyard_git::group::{CommitReq, PushOutcome};
use graftyard_git::host::R2;
use graftyard_git::issue_ops::IssueOp;
use graftyard_git::issue_ops::call::{IssueCall, REPO_FORMAT_ISSUES};
use graftyard_git::merge::{MergeCmd, MergeError, MergePlan, MergeRequest, REPO_FORMAT_V4};
use graftyard_git::merge_cache::{CacheError, ChainAnswer};
use graftyard_git::merge_call::MergeCall;
use graftyard_git::queue::{QueueAction, QueueOp};
use graftyard_git::refs::Atomicity;
use graftyard_git::repo::Push;
use graftyard_git::{Copies, ObjectMeta};
use graftyard_identity::{Actor, AuthzFold, Principal};
use graftyard_types::{ChainId, NetworkId, SiteId, Timestamp};
use graftyard_wire::{Body, Endpoint, Host, Incoming, Meta, RateLimits, Reply, Surface};
use serde_json::{Value, json};
use worker::*;

use crate::{Ctx, Repo, authenticate, ensure_group, resolve};

/// Whether `endpoint` is one this module serves; `Repo` and `Web` are git's or nobody's.
pub fn serves(e: &Endpoint<'_>) -> bool {
    // The consent page is the web app's (M7-WP10): its browser `GET` gets the shell, and its decision is posted to
    // `/_t/ui/oauth/authorize` (`crate::signin`).
    !matches!(e, Endpoint::Repo { .. } | Endpoint::Web(_) | Endpoint::OAuth("/login/oauth/authorize"))
}

fn surface(e: &Endpoint<'_>) -> Surface {
    match e {
        Endpoint::Rest(_) | Endpoint::Uploads(_) => Surface::Rest,
        Endpoint::Graphql => Surface::Graphql,
        Endpoint::Lfs { .. } => Surface::Lfs,
        _ => Surface::Content,
    }
}

/// Frames a reply: the cross-cutting headers, then the Worker response.
fn frame(i: &Incoming<'_>, r: Reply, s: Surface, m: &Meta) -> Result<Response> {
    let r = graftyard_wire::finish(i, r, s, m);
    let h = Headers::new();
    for (k, v) in &r.headers {
        h.set(k, v)?;
    }
    let resp = match r.body {
        Body::Json(v) => Response::from_bytes(serde_json::to_vec(&v)?)?,
        Body::Bytes(b) => Response::from_bytes(b)?,
        Body::Empty => Response::empty()?,
    };
    Ok(resp.with_status(r.status).with_headers(h))
}

/// Each stage of one request and its own time in ms, held in the request's `Ctx` (a Workers isolate serves many
/// requests at once, so no isolate-wide list can hold them). Reads that run at once each record their own wall
/// (`timed`), so stages may overlap and `total` is the request's. Test installs send it back as `server-timing`; every
/// install logs it for 1 request in `TIMING_SAMPLE` (Workers Observability), so a latency gate can say where the time
/// went (`design/DESIGN.md`, "Follower read").
#[derive(Default)]
pub(crate) struct Timing {
    start: std::cell::Cell<f64>,
    last: std::cell::Cell<f64>,
    phases: std::cell::RefCell<Vec<(&'static str, f64)>>,
    /// Test installs: the commit's hedge steps (`x-graft-trace`) and the shard's timing of its merge plan
    /// (`x-graft-shard-timing`). Per request, as the stages are: kept per isolate, a concurrent request took them, and
    /// 66 of 68 merges in LM-1's m19 smokes answered no shard timing (`merge-p99`).
    trace: std::cell::RefCell<Vec<Value>>,
    shard: std::cell::RefCell<String>,
    /// `edge-read-batch`: this request's write-class `rcache` reads it ran, shared, and the ms it waited in batches.
    rc: std::cell::Cell<(u32, u32, f64)>,
    /// Test installs: each spread read pass this request ran, with its ms and its member tries
    /// (`graftyard_lookup::read_spread_traced`), for `x-graft-spread` (`gate-trace`).
    pub(crate) spread: std::cell::RefCell<Vec<(u64, String)>>,
}

impl Timing {
    pub(crate) fn start(&self) {
        let now = js_sys::Date::now();
        self.start.set(now);
        self.last.set(now);
        self.phases.borrow_mut().clear();
        self.trace.borrow_mut().clear();
        self.shard.borrow_mut().clear();
        self.spread.borrow_mut().clear();
        self.rc.set((0, 0, 0.0));
    }
    /// One write-class `rcache` read: its own (`shared` false) or another call's, after `waited` ms in its batch.
    pub(crate) fn rcache(&self, shared: bool, waited: f64) {
        let (run, share, wait) = self.rc.get();
        self.rc.set(if shared { (run, share + 1, wait + waited) } else { (run + 1, share, wait + waited) });
    }
    /// Sets `bound` to AGENT_PUSH_BOUND after this request's start, its arrival at the edge.
    pub(crate) fn bound_from_start(&self, bound: &std::cell::Cell<Option<f64>>) {
        bound.set(Some(self.start.get() + graftyard_raft::admit::AGENT_PUSH_BOUND.as_millis() as f64));
    }
    /// Closes the phase that ends now.
    pub(crate) fn mark(&self, name: &'static str) {
        let now = js_sys::Date::now();
        self.phases.borrow_mut().push((name, now - self.last.get()));
        self.last.set(now);
    }
    /// A stage that ran from `since` to now, whatever ran beside it; the next `mark` measures from the later of the
    /// last mark and now.
    pub(crate) fn add(&self, name: &'static str, since: f64) {
        let now = js_sys::Date::now();
        self.phases.borrow_mut().push((name, now - since));
        self.last.set(self.last.get().max(now));
    }
    /// A stage another party measured, such as the member's own split of a tier read (`member_stages`).
    pub(crate) fn put(&self, name: &'static str, ms: f64) {
        self.phases.borrow_mut().push((name, ms));
    }
    /// Each stage and its ms, then `total`.
    fn phases(&self) -> Vec<(&'static str, f64)> {
        let mut out = self.phases.borrow().clone();
        let (run, share, wait) = self.rc.get();
        if run + share > 0 {
            out.extend([("rcread", f64::from(run)), ("rcshare", f64::from(share)), ("rcwait", wait)]);
        }
        out.push(("total", js_sys::Date::now() - self.start.get()));
        out
    }
    #[cfg(feature = "test-faults")]
    pub(crate) fn header(&self) -> String {
        self.phases().iter().map(|(n, d)| format!("{n};dur={d:.0}")).collect::<Vec<_>>().join(", ")
    }
    /// Test installs: the spread passes as `x-graft-spread`, `<ms> <chain> <tries> <end>` joined by `; `.
    #[cfg(feature = "test-faults")]
    pub(crate) fn spread_header(&self) -> String {
        self.spread.borrow().iter().map(|(ms, l)| format!("{ms} {l}")).collect::<Vec<_>>().join("; ")
    }
}

/// `f`, with its own wall time recorded as stage `name` of `c`'s request.
pub(crate) async fn timed<F: std::future::Future>(c: &Ctx<'_>, name: &'static str, f: F) -> F::Output {
    let since = js_sys::Date::now();
    let out = f.await;
    c.timing.add(name, since);
    out
}

/// One request in this many logs its stages (`timing`).
const TIMING_SAMPLE: f64 = 100.0;

/// A commit's hedge steps for this request's `x-graft-trace` (test installs only).
pub(crate) fn trace(c: &Ctx<'_>, t: Vec<Value>) {
    *c.timing.trace.borrow_mut() = t;
}

pub(crate) fn unavailable(why: &str) -> Reply {
    Reply::error(503, why, "rest").with("retry-after", "5")
}

/// A managed front's count of a request it sends to a cell (`crate::cell`), as `serve` counts one it serves: with
/// rate limits on, a REST or GraphQL request counts against its caller's `RateCounter` in the front account, and a
/// spent window answers 403 here, before the cell sees it. `Ok` carries the `x-ratelimit-*` headers the cell's answer
/// is sent back with (none with limits off, as a cell's own edge counts nothing).
pub(crate) async fn front_count(
    c: &Ctx<'_>,
    req: &Request,
    e: Option<Endpoint<'_>>,
) -> Result<std::result::Result<Vec<(&'static str, String)>, Response>> {
    let resource = match e {
        Some(Endpoint::Rest(p)) => graftyard_wire::Resource::of_rest(p),
        Some(Endpoint::Graphql) => Some(graftyard_wire::Resource::Graphql),
        _ => None,
    };
    let Some(r) = resource.filter(|_| crate::rate::on(c.env)) else { return Ok(Ok(Vec::new())) };
    c.rate.borrow_mut().resource = Some(r);
    let who = crate::authenticate_only(c, req).await.ok().flatten();
    let _ = crate::rate::count(c, who.as_ref(), req).await;
    let (refused, limits) = (c.rate.borrow().refusal(), c.rate.borrow().limits());
    // A content-creating write also counts against the caller's content windows here, a new account's reduced ones
    // read from its `Identity` chain in its cell over the ring (`rate::content`), so the cell's edge, which runs
    // with limits off, never counts them and a caller has one window across cells ("`front-content`").
    let no = match refused {
        Some(no) => no,
        None if front_content(req, e).await? => match crate::rate::content(c, false).await {
            Some(no) => no,
            None => return Ok(Ok(limits.headers(r.name()))),
        },
        None => return Ok(Ok(limits.headers(r.name()))),
    };
    let (ua, ver) = (req.headers().get("user-agent")?, req.headers().get("x-github-api-version")?);
    let i = Incoming { user_agent: ua.as_deref(), api_version: ver.as_deref(), accept: None, if_none_match: None };
    let s = e.map_or(Surface::Rest, |e| surface(&e));
    let version = graftyard_wire::serve(&i, s).unwrap_or(graftyard_wire::ApiVersion::V2022_11_28);
    Ok(Err(frame(&i, no, s, &Meta { rid: c.rid, version, rate: limits })?))
}

/// Whether a request the front sends to a cell is a content-creating write (`graftyard_wire::rate::content_rest` and
/// `content_graphql`), as the cell's `commit_issue` would count it. A GraphQL body is read from a copy, so the cell
/// still gets the client's stream.
async fn front_content(req: &Request, e: Option<Endpoint<'_>>) -> Result<bool> {
    let method = req.method();
    match e {
        Some(Endpoint::Rest(p)) => Ok(graftyard_wire::rate::content_rest(method.as_ref(), p)),
        Some(Endpoint::Graphql) if method == Method::Post => {
            let body: Value = req.clone()?.json().await.unwrap_or(Value::Null);
            let q = match crate::ui::persisted(&body) {
                Ok(Some(text)) => text,
                Ok(None) => body["query"].as_str().unwrap_or("").to_owned(),
                Err(_) => return Ok(false),
            };
            let op = body["operationName"].as_str().map(str::to_owned);
            let Ok(gq) = Gql::parse(&q, body["variables"].as_object().cloned(), op) else { return Ok(false) };
            Ok(gq.is_mutation().unwrap_or(false)
                && gq.roots().is_ok_and(|roots| {
                    roots.iter().any(|(f, a)| graftyard_wire::rate::content_graphql(f, a.get("input")))
                }))
        }
        _ => Ok(false),
    }
}

/// One request to a surface this module serves.
pub async fn serve(c: &Ctx<'_>, req: &mut Request, host: &Host, e: Endpoint<'_>) -> Result<Response> {
    let s = surface(&e);
    let (ua, ver, accept, inm) = (
        req.headers().get("user-agent")?,
        req.headers().get("x-github-api-version")?,
        req.headers().get("accept")?,
        req.headers().get("if-none-match")?,
    );
    let i = Incoming {
        user_agent: ua.as_deref(),
        api_version: ver.as_deref(),
        accept: accept.as_deref(),
        if_none_match: inm.as_deref(),
    };
    let version = match graftyard_wire::serve(&i, s) {
        Ok(v) => v,
        Err(r) => {
            return frame(
                &i,
                r,
                s,
                &Meta { rid: c.rid, version: graftyard_wire::ApiVersion::V2022_11_28, rate: RateLimits::Off },
            );
        }
    };
    // Rate limits (`crate::rate`): REST and GraphQL spend a resource, and `/rate_limit` none. `authenticate` counts
    // the request against its caller; a route that never authenticates counts here, by its source address.
    let limits = crate::rate::on(c.env);
    if limits {
        c.rate.borrow_mut().resource = match &e {
            Endpoint::Rest(p) => graftyard_wire::Resource::of_rest(p),
            Endpoint::Graphql => Some(graftyard_wire::Resource::Graphql),
            _ => None,
        };
    }
    let rate_limit = matches!(e, Endpoint::Rest(p) if p.trim_end_matches('/') == "/rate_limit");
    let mut m = Meta { rid: c.rid, version, rate: RateLimits::Off };
    // Started before the count, so a counter wait shows as stage `rate` and in `total`.
    c.timing.start();
    if limits && rate_limit {
        let who = crate::authenticate_only(c, req).await.ok().flatten();
        m.rate = crate::rate::windows(c, who.as_ref(), req).await;
    } else if limits && req.headers().get("authorization")?.is_none() {
        // An anonymous request counts by its source address before any handler runs.
        if crate::rate::count(c, None, req).await.is_err()
            && let Some(no) = c.rate.borrow().refusal()
        {
            m.rate = c.rate.borrow().limits();
            return frame(&i, no, s, &m);
        }
    }
    // The colo this edge ran in, so a latency gate can show where the client entered (BM-2's home-site clause).
    #[cfg(feature = "test-faults")]
    let colo = crate::colo(req);
    let kind = match &e {
        Endpoint::Graphql => "graphql",
        Endpoint::Rest(p) if p.starts_with("/repos/") => "rest-repo",
        _ => "other",
    };
    let r = match route(c, req, host, e, &m).await {
        Ok(r) => r,
        Err(err) => unavailable(&format!("Service Unavailable: {err}")),
    };
    let r = match (c.classic_refused.get(), c.classic_need.get(), c.classic.get()) {
        (true, Some(need), Some(have)) => crate::usertok::scope_refusal(need, have),
        _ => r,
    };
    if limits && !rate_limit {
        // A spent window stopped the handler at its `authenticate`. A route that never authenticated (the root,
        // `/meta`) counts now against the caller its token names.
        if !c.rate.borrow().refused {
            let who = crate::authenticate_only(c, req).await.ok().flatten();
            let _ = crate::rate::count(c, who.as_ref(), req).await;
        }
        let refused = c.rate.borrow().refusal();
        m.rate = c.rate.borrow().limits();
        if let Some(no) = refused {
            return frame(&i, no, s, &m);
        }
        // A `304` does not count against the limit (`graftyard_wire::counts_against_limit`).
        if r.status == 200 && r.header("etag").is_some_and(|t| graftyard_wire::not_modified(i.if_none_match, t)) {
            crate::rate::release(c);
        }
    }
    if js_sys::Math::random() * TIMING_SAMPLE < 1.0 {
        let stages: serde_json::Map<String, Value> =
            c.timing.phases().into_iter().map(|(n, d)| (n.to_owned(), json!(d.round()))).collect();
        worker::console_log!("{}", json!({ "apiTiming": stages, "kind": kind, "status": r.status }));
    }
    #[cfg(feature = "test-faults")]
    let r = r
        .with("server-timing", c.timing.header())
        .with("x-graft-trace", Value::from(c.timing.trace.take()).to_string())
        .with("x-graft-shard-timing", c.timing.shard.take())
        .with("x-graft-colo", colo)
        .with("x-graft-rate-isolate", crate::rate::isolate());
    frame(&i, r, s, &m)
}

/// What a handler reads: the repository, its tiers at one index, and the directory.
pub(crate) struct Read {
    pub(crate) repo: Repo,
    pub(crate) at: RepoRef,
    pub(crate) core: MemStore,
    pub(crate) meta: MemStore,
    pub(crate) dir: HostedDir,
    /// The leader's applied index the tiers were read at, which `GET /repos/{o}/{r}`'s ETag names.
    pub(crate) index: u64,
}

impl Read {
    pub(crate) fn view<'a>(&'a self, host: &'a Host) -> View<'a> {
        View { host, at: self.at.clone(), core: &self.core, meta: &self.meta, dir: &self.dir }
    }

    /// The same read under another name, as a rename's `Settings` renders under the new one.
    pub(crate) fn clone_at(&self, at: RepoRef) -> Read {
        Read {
            repo: self.repo.clone(),
            at,
            core: self.core.clone(),
            meta: self.meta.clone(),
            dir: self.dir.clone(),
            index: self.index,
        }
    }
}

/// `read_repo` of a repository `crate::repos` just created, under the login and name it was created with, behind the
/// same read gate as every repository route.
pub(crate) async fn read_new(
    c: &Ctx<'_>,
    repo: Repo,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
) -> Result<std::result::Result<Read, Reply>> {
    read_repo(c, repo, owner, name, viewer, None, Rows::All, Gate::Readers).await
}

/// `o/r` resolved, then its tiers and the owner's `Authz` read through `fresh`. `Ok(Err(reply))` when the repository
/// is unknown, cannot be read now, or is hidden from `viewer` (404).
pub(crate) async fn read(
    c: &Ctx<'_>,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
) -> Result<std::result::Result<Read, Reply>> {
    read_as(c, owner, name, viewer, Rows::All).await
}

/// `read` with the rows `rows` names: a narrow API read (`Rows::Api`) or both whole tiers.
pub(crate) async fn read_as(
    c: &Ctx<'_>,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
    rows: Rows,
) -> Result<std::result::Result<Read, Reply>> {
    let found = resolve(c, owner, name).await?;
    read_found(c, found, owner, name, viewer, rows).await
}

/// `read_as` of a name `resolve` already answered.
pub(crate) async fn read_found(
    c: &Ctx<'_>,
    found: std::result::Result<Option<Repo>, String>,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
    rows: Rows,
) -> Result<std::result::Result<Read, Reply>> {
    let repo = match found {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(Err(Reply::not_found())),
        Err(e) => return Ok(Err(read_failed("the repository lookup failed; retry", &e))),
    };
    read_repo(c, repo, owner, name, viewer, None, rows, Gate::Readers).await
}

/// One `uses:` action for the launch service (`crate::actions::launch`): its repository resolved by name on this
/// install (case-insensitive, renames followed, as every repository route), read as an anonymous caller, so only a
/// repository anyone may read resolves (`decisions/OPEN-QUESTIONS.md`, F90), and its version resolved in the refs the
/// narrow `tarball` read records; a full SHA must be a commit the network's git cache holds, as REST's
/// `commits/{sha}` reads it. Nothing is looked up outside the install.
pub(crate) async fn launch_resolve(
    c: &Ctx<'_>,
    host: &Host,
    a: &graftyard_actions::launch::ActionRef,
) -> graftyard_actions::launch::Found {
    use graftyard_actions::launch::{self, Found, Resolved};
    if a.owner.is_empty() {
        return Found::NoRepo;
    }
    let route = graftyard_api::narrow::Route::Rest {
        tail: vec!["tarball".into(), a.version.clone()],
        query: String::new(),
        path: format!("/repos/{}/{}/tarball/{}", a.owner, a.repo, a.version),
        agent: false,
    };
    let rd = match read_as(c, &a.owner, &a.repo, None, Rows::Api(route)).await {
        Ok(Ok(rd)) => rd,
        Ok(Err(r)) if r.status == 404 => return Found::NoRepo,
        Ok(Err(r)) => return Found::Failed(format!("{} {}: {}", a.name, r.status, wire_body(&r))),
        Err(e) => return Found::Failed(format!("{}: {e}", a.name)),
    };
    let view = rd.view(host);
    let sha = match launch::resolve(&a.version, |n| view.ref_value(n)) {
        Ok(Resolved::Ref(sha)) => sha,
        Ok(Resolved::Sha(sha)) => match commit_object(c, &rd.repo, sha).await {
            Ok(Some(_)) => sha,
            Ok(None) => return Found::NoVersion,
            Err(e) => return Found::Failed(format!("{}: the git cache: {e}", a.name)),
        },
        Err(f) => return f,
    };
    let (tar_url, zip_url) = launch::archive_urls(&host.codeload(&a.owner, &a.repo), sha);
    Found::Commit { sha, tar_url, zip_url }
}

fn wire_body(r: &Reply) -> String {
    match &r.body {
        Body::Json(v) => v.to_string(),
        _ => String::new(),
    }
}

/// `read` for a command that decides on the core tier alone (a lease command, L0-16): served while the metadata
/// tier loads, with an empty metadata view, behind the same read gate as `read`.
pub(crate) async fn read_core(
    c: &Ctx<'_>,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
) -> Result<std::result::Result<Read, Reply>> {
    let repo = match resolve(c, owner, name).await? {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(Err(Reply::not_found())),
        Err(e) => return Ok(Err(read_failed("the repository lookup failed; retry", &e))),
    };
    read_repo(c, repo, owner, name, viewer, None, Rows::Core, Gate::Readers).await
}

/// `read` for a command that reads only the read gate's rows and the one task it names (`Rows::Command`,
/// `decisions/DECISIONS.md`, "`command-rows`"): a lease, task, or row-free REST write.
pub(crate) async fn read_command(
    c: &Ctx<'_>,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
    spec: CommandSpec,
) -> Result<std::result::Result<Read, Reply>> {
    let repo = match resolve(c, owner, name).await? {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(Err(Reply::not_found())),
        Err(e) => return Ok(Err(read_failed("the repository lookup failed; retry", &e))),
    };
    read_repo(c, repo, owner, name, viewer, None, Rows::Command(spec), Gate::Readers).await
}

/// `read` as the host, with no viewer and no read gate: the workspace endpoint reads the base for
/// `graftyard-workspace`, whose installation is on the workspace org (`crate::forks::workspace`).
pub(crate) async fn read_as_host(c: &Ctx<'_>, owner: &str, name: &str) -> Result<std::result::Result<Read, Reply>> {
    let repo = match resolve(c, owner, name).await? {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(Err(Reply::not_found())),
        Err(e) => return Ok(Err(read_failed("the repository lookup failed; retry", &e))),
    };
    read_repo(c, repo, owner, name, None, None, Rows::Core, Gate::Invitees).await
}

/// `read` for the invitee's side of a repository invitation (`crate::collab::user_invitation`), with no read gate: an
/// invitee is not yet a collaborator. The caller answers 404 unless the viewer holds an invitation or `readable`.
pub(crate) async fn read_for_invitee(
    c: &Ctx<'_>,
    owner: &str,
    name: &str,
    viewer: &Principal,
) -> Result<std::result::Result<Read, Reply>> {
    let repo = match resolve(c, owner, name).await? {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(Err(Reply::not_found())),
        Err(e) => return Ok(Err(read_failed("the repository lookup failed; retry", &e))),
    };
    read_repo(c, repo, owner, name, Some(viewer), None, Rows::All, Gate::Invitees).await
}

/// Which callers `read_repo` serves: those `authorize_read` allows, or anyone, for a route that checks the caller
/// against the repository's invitations itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gate {
    Readers,
    Invitees,
}

/// `graftyard_identity::authorize_read` over the core rows a read holds and the owner's `Authz` it read.
fn may_read(
    c: &Ctx<'_>,
    repo: &Repo,
    core: &MemStore,
    authz: Option<&AuthzFold>,
    viewer: Option<&Principal>,
) -> graftyard_identity::Decision {
    let access = graftyard_git::issue_ops::Access { repo: repo.id, owner: repo.owner, core };
    let folds: Vec<&dyn graftyard_identity::AuthzRead> = authz.iter().map(|a| *a as _).collect();
    graftyard_identity::authorize_read(viewer, c.token_fields.borrow().as_ref(), &folds, &access)
}

/// Whether `viewer` may read the repository `rd` holds, as `read` checks it.
pub(crate) fn readable(c: &Ctx<'_>, rd: &Read, viewer: &Principal) -> bool {
    may_read(c, &rd.repo, &rd.core, rd.dir.authz.as_ref(), Some(viewer)) == graftyard_identity::Decision::Allow
}

/// `read` of a repository already resolved: its tiers and the owner's `Authz`, both read through `fresh` at once.
/// `known` is the owner's `Authz` this request already read through `fresh` to resolve the repository, if it did.
/// With `Rows::Merge`, only the rows a `mergePullRequest` plans from are read (`TierRows::merge_rows`), or taken as
/// the caller already read them, and `dir.logins` is left for the caller to read alongside the merge plan.
#[expect(clippy::too_many_arguments, reason = "each caller supplies a different subset of what it already read")]
pub(crate) async fn read_repo(
    c: &Ctx<'_>,
    repo: Repo,
    owner: &str,
    name: &str,
    viewer: Option<&Principal>,
    known: Option<AuthzFold>,
    rows: Rows,
    gate: Gate,
) -> Result<std::result::Result<Read, Reply>> {
    // edge-refusal: an Agent-classed write whose group's leader advertised more than AGENT_PUSH_BOUND of agent queue is
    // refused before its tier read, as GitHub's secondary rate limit (`design/DESIGN.md`, Shape, the agent block). B0-33
    // pfA's and pgA's slow leaders shed these reads on their learners, 3,999 and 3,476 times, as 503s.
    if c.write.get()
        && gate == Gate::Readers
        && let Some(who) = viewer
    {
        let budget = graftyard_raft::admit::AGENT_PUSH_BOUND;
        if let Some(s) = crate::advert_refusal(c, &repo, who, false, crate::At::Check, budget).await {
            return Ok(Err(Reply::secondary_rate_limit(s)));
        }
    }
    let merge = match &rows {
        Rows::All | Rows::Core | Rows::Api(_) | Rows::Command(_) | Rows::Write(_) => None,
        Rows::Merge(of, _) => Some(*of),
    };
    let core_only = matches!(&rows, Rows::Core) || matches!(&rows, Rows::Command(s) if !s.loaded);
    let at = RepoRef { id: repo.id, owner: owner.to_owned(), owner_id: repo.owner, name: name.to_owned() };
    let read_authz = timed(c, "authz", async {
        match known {
            Some(a) => Some(a),
            None => authz(c, &repo).await,
        }
    });
    let read_rows = async {
        match rows {
            Rows::Merge(_, Some(v)) => v,
            Rows::Api(route) => {
                let spec = graftyard_api::narrow::Spec { at: at.clone(), route };
                let v = api_rows(c, &repo, &spec).await?;
                if let Ok(v) = &v {
                    member_stages(c, v);
                }
                let unserved = matches!(
                    spec.route,
                    graftyard_api::narrow::Route::Overlaps(_) | graftyard_api::narrow::Route::Provenance { .. }
                );
                match v {
                    // Whole tiers leave out `path_set` and `provenance` (`UNSERVED`): over them these routes would
                    // answer an empty list that reads as true.
                    Ok(v) if unserved && (v["value"].get("whole").is_some() || v["value"].get("error").is_some()) => {
                        Ok(Err(unavailable("the repository's members do not serve this read yet (site release)")))
                    }
                    // A route the member answers whole, or a member that cannot read the spec: both whole tiers.
                    Ok(v) if v["value"].get("whole").is_some() || v["value"].get("error").is_some() => {
                        tier_rows(c, &repo, None).await
                    }
                    v => Ok(v),
                }
            }
            Rows::Command(mut spec) => {
                spec.owner = repo.owner.0.0;
                command_tier_rows(c, &repo, &spec).await
            }
            Rows::Write(write) => {
                let milestones = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_MILESTONES);
                let spec = graftyard_api::narrow::WriteSpec { at: at.clone(), milestones, write };
                write_tier_rows(c, &repo, &spec).await
            }
            _ => tier_rows(c, &repo, merge).await,
        }
    };
    // M7-WP13: the install's `Authz` beside them, for `site_admin` on every user the reply renders; it is cached per
    // isolate as any owner's is, so it adds no wait to a warm read.
    let (v, mut authz, install) =
        futures_util::future::join3(timed(c, "tier", read_rows), read_authz, crate::install_authz(c)).await;
    let v = match v? {
        Ok(v) => v,
        Err(r) => return Ok(Err(shed_reply(c, viewer, r).await)),
    };
    let rows = match parsed_rows(repo.id, &v) {
        Ok(rows) => rows,
        Err(e) if e.contains(graftyard_lookup::OVERLOADED) => {
            return Ok(Err(shed_reply(c, viewer, read_failed(TIER_FAILED, &e)).await));
        }
        Err(e) => return Ok(Err(unavailable(&e))),
    };
    if !rows.complete {
        return Ok(Err(unavailable("the repository is too large for this edge's tier read")));
    }
    let no_meta = Vec::new();
    let Some(meta) = served_meta(&rows, core_only, &no_meta) else {
        return Ok(Err(unavailable("the repository's metadata tier is loading; retry")));
    };
    // The read gate (`crate::read_gate`), on the rows this read already holds: every read and merge row set carries
    // `settings` and the `collaborator` rows. A private repository whose owner's `Authz` did not answer is 503, not a
    // 404 the caller would take as "no such repository".
    let core = TierRows::store(&rows.core);
    repo.fix(graftyard_git::tiers::fork(&core).map(|f| f.network));
    // The network's record for its shards and buckets (`crate::Repo::net_record`, F320), once the network is fixed.
    if let Err(e) = repo.net_record(c).await {
        return Ok(Err(unavailable(&format!("the network's placement did not answer; retry ({e})"))));
    }
    // A read-class request's owner `Authz` may be up to `READ_CACHE` old (`crate::rcache`): one that would hide the
    // repository is read again fresh first, so a grant shows at once and only a revocation waits out the cache.
    if gate == Gate::Readers
        && c.read_class.get()
        && may_read(c, &repo, &core, authz.as_ref(), viewer) != graftyard_identity::Decision::Allow
    {
        authz = timed(c, "authz_fresh", crate::authz_read_as(c, repo.owner, &repo.record, false)).await.ok().flatten();
    }
    if gate == Gate::Readers {
        match may_read(c, &repo, &core, authz.as_ref(), viewer) {
            graftyard_identity::Decision::Allow => {}
            _ if authz.is_none() => return Ok(Err(unavailable("the owner's Authz chain did not answer; retry"))),
            // M7-WP13: a site admin under a live unlock reads it; the unlock is the read's audit.
            _ if viewer.is_some_and(|v| matches!(v.actor, Actor::User(_)))
                && crate::admin::unlocked(c, viewer.expect("checked"), repo.id, repo.owner).await =>
            {
                c.site_admin.set(true)
            }
            _ => return Ok(Err(Reply::not_found())),
        }
        // M7-WP10: a member or collaborator without a second factor, in an org that requires one (`crate::signin`).
        if !c.site_admin.get()
            && let Some(a) = authz.as_ref()
        {
            let public = may_read(c, &repo, &core, Some(a), None) == graftyard_identity::Decision::Allow;
            let root = graftyard_git::tiers::fork(&core).map(|f| f.network.root());
            match crate::signin::barred(c, viewer, public, repo.owner, crate::signin::requires(a), root).await {
                Ok(false) => {}
                Ok(true) => return Ok(Err(Reply::not_found())),
                Err(e) => return Ok(Err(read_failed("the two-factor check's read failed; retry", &e))),
            }
        }
    }
    let picks = graftyard_api::narrow::Picks::of(rows.picks.clone());
    let mut dir = HostedDir { home: Some(at.clone()), authz, viewer: None, picks, ..HostedDir::default() };
    dir.milestones = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_MILESTONES);
    dir.viewer = viewer.and_then(|p| p.actor.user()).map(|u| u.0);
    dir.site_admins = crate::enterprise_admin::site_admins(install.as_ref());
    let meta = TierRows::store(meta);
    let mut rd = Read { repo, at, core, meta, dir, index: rows.index };
    if merge.is_none() {
        rd.dir.logins = timed(c, "logins", read_logins(c, &rd)).await;
    }
    Ok(Ok(rd))
}

/// The metadata rows a read serves: the member's, or, while that tier loads, `empty` for a core-only read and none
/// otherwise.
pub(crate) fn served_meta<'a>(
    rows: &'a TierRows,
    core_only: bool,
    empty: &'a Vec<(String, graftyard_fold::Key, Vec<graftyard_fold::Val>)>,
) -> Option<&'a Vec<(String, graftyard_fold::Key, Vec<graftyard_fold::Val>)>> {
    match rows.meta.as_ref() {
        Some(m) => Some(m),
        None => core_only.then_some(empty),
    }
}

/// Which tier rows `read_repo` reads: both whole tiers; both, served with an empty metadata view while that tier
/// loads (`Core`); a merge's rows (`TierRows::merge_rows`) for the pull request it names, with the leader's answer
/// if the caller already read it; or only the rows one API read's reply renders
/// (`graftyard_api::narrow`), else both whole tiers when the member answers that the route needs them.
pub(crate) enum Rows {
    All,
    Core,
    Merge(MergeOf, Option<Result<std::result::Result<Value, Reply>>>),
    Api(graftyard_api::narrow::Route),
    /// A command's read (`CommandSpec`): the read gate's rows and the one task it names. `served_meta` serves it with
    /// an empty metadata view while that tier loads unless the spec needs it loaded.
    Command(CommandSpec),
    /// A write's read (`graftyard_api::narrow::write_answer`, F107): the rows its plan reads, else both whole tiers
    /// when the member answers that the plan needs them or predates the read.
    Write(graftyard_api::narrow::Write),
}

/// The member's split of a read it answered (`stages`, `[grant, waited]` ms): `tier_grant`, the wait for the
/// leader's read index to be applied, and `tier_wait`, the wait for the answer's build (narrow-reads-3). A member built
/// before it sends none.
fn member_stages(c: &Ctx<'_>, v: &Value) {
    if let Some([g, w]) = v.get("stages").and_then(Value::as_array).map(Vec::as_slice) {
        c.timing.put("tier_grant", g.as_f64().unwrap_or(0.0));
        c.timing.put("tier_wait", w.as_f64().unwrap_or(0.0));
    }
}

/// A narrow API read (`{"rows": {"api": spec}}`, `graftyard_api::narrow::answer`) on the repository's learners and
/// followers by read-index, as `tier_rows` reads: only the rows one reply renders.
async fn api_rows(
    c: &Ctx<'_>,
    repo: &Repo,
    spec: &graftyard_api::narrow::Spec,
) -> Result<std::result::Result<Value, Reply>> {
    rows_read(c, repo, &json!({ "q": { "rows": { "api": spec } } })).await
}

/// A command read (`{"rows": {"access": true, "command": spec}}`, `hosted::TierRows::command_rows`), or both whole
/// tiers from a member that answers it without `"command": true`, which a member built before it does.
async fn command_tier_rows(c: &Ctx<'_>, repo: &Repo, spec: &CommandSpec) -> Result<std::result::Result<Value, Reply>> {
    let q = json!({ "q": { "rows": { "access": true, "command": spec }, "ranges": true } });
    match rows_read(c, repo, &q).await? {
        Ok(v) if v["value"]["command"] == json!(true) => Ok(Ok(v)),
        Ok(_) => tier_rows(c, repo, None).await,
        Err(r) => Ok(Err(r)),
    }
}

/// A write's read (`{"rows": {"access": true, "write": spec}}`, `graftyard_api::narrow::write_answer`), or both whole
/// tiers from a member that answers without `"write": true`: one whose plan needs them answers `whole`, and one built
/// before the read answers the access rows alone.
async fn write_tier_rows(
    c: &Ctx<'_>,
    repo: &Repo,
    spec: &graftyard_api::narrow::WriteSpec,
) -> Result<std::result::Result<Value, Reply>> {
    let q = json!({ "q": { "rows": { "access": true, "write": spec }, "ranges": true } });
    match rows_read(c, repo, &q).await? {
        // A split parent that missed a child row answers so (`missedChild`), which `parsed_rows` sheds, as a narrow
        // read's: the whole tiers would be the read this one replaces.
        Ok(v) if v["value"]["write"] == json!(true) || v["value"].get("missedChild").is_some() => Ok(Ok(v)),
        Ok(_) => tier_rows(c, repo, None).await,
        Err(r) => Ok(Err(r)),
    }
}

/// A rows read `q` on the repository's learners and followers by read-index, as `tier_rows` reads, creating its group
/// on first use.
async fn rows_read(c: &Ctx<'_>, repo: &Repo, q: &Value) -> Result<std::result::Result<Value, Reply>> {
    let chain = ChainId::Repo(repo.id);
    let b = c.bindings();
    let q = q.clone();
    let mut v = crate::spread_read(c, &b, chain, &repo.record, &q).await.map(|o| o.map(with_member));
    if let Ok(None) = v {
        if let Err(r) = first_use(c, repo).await? {
            return Ok(Err(r));
        }
        v = crate::spread_read(c, &b, chain, &repo.record, &q).await.map(|o| o.map(with_member));
    }
    Ok(match v {
        Ok(Some(v)) => Ok(v),
        Ok(None) => Err(unavailable("the repository's group has no leader; retry")),
        Err(e) => Err(read_failed(TIER_FAILED, &e)),
    })
}

/// The logins of every account `rd`'s tiers name, the viewer's, and the owner's from the request path (F50).
/// For a narrow read, the member's picks name them, cut as a whole-tier read's were
/// (`graftyard_api::narrow::Picks::login_accounts`).
async fn read_logins(c: &Ctx<'_>, rd: &Read) -> std::collections::BTreeMap<i64, String> {
    let named = match rd.dir.picks.login_accounts(rd.dir.viewer, rd.repo.owner) {
        Some(n) => n.into_iter().collect(),
        None => {
            let mut named = graftyard_api::hosted::accounts(&rd.core, &rd.meta);
            named.extend(rd.dir.viewer);
            named.remove(&rd.repo.owner);
            named
        }
    };
    let mut out = account_logins(c, &named, LOGIN_SHARDS_MAX).await;
    out.insert(rd.repo.owner.0.0, rd.at.owner.clone());
    for (id, l) in logins(c) {
        out.entry(id).or_insert(l);
    }
    out
}

/// The repository's `{"rows": true}` read, on a follower by read-index first and then the leader
/// (`graftyard_lookup::read_spread`), creating its group on first use; `{"rows": {"merge": id}}` (`MergeOf::query`)
/// for a merge's rows only, which a member built before it answers with every row. A leader that kept shedding the
/// read (`graftyard_lookup::OVERLOADED`) answers 503 with `Retry-After: 1`. Identical reads are not shared across
/// requests: a Workers isolate refuses a promise resolved from another request's context, and every such read
/// answered 500 (`tests/am1/results/lm1-memory.md`); the member's dump cache serves them instead.
pub(crate) async fn tier_rows(
    c: &Ctx<'_>,
    repo: &Repo,
    merge: Option<MergeOf>,
) -> Result<std::result::Result<Value, Reply>> {
    let chain = ChainId::Repo(repo.id);
    let b = c.bindings();
    let q = tier_rows_query(merge);
    // A merge's few rows are read on the leader its commit goes to next, from its lease: through a learner or
    // follower they waited out a read-index round from a far region or a member behind, p99 1.0 to 1.4 s at 500
    // agents, for 10 merges a minute (`merge-p99`). Whole-tier reads stay off the leader.
    let read = || async {
        let r = match merge {
            Some(_) => graftyard_lookup::call_opt(&b, chain, &repo.record, "/read", q.to_string().as_bytes()).await,
            None => crate::spread_read(c, &b, chain, &repo.record, &q).await,
        };
        r.map(|o| o.map(with_member))
    };
    let mut v = read().await;
    if let Ok(None) = v {
        if let Err(r) = first_use(c, repo).await? {
            return Ok(Err(r));
        }
        v = read().await;
    }
    Ok(match v {
        Ok(Some(v)) => Ok(v),
        Ok(None) => Err(unavailable("the repository's group has no leader; retry")),
        Err(e) => Err(read_failed(TIER_FAILED, &e)),
    })
}

/// A repository read's group, created on first use (`crate::ensure_group`). A repository whose create has not
/// committed its `RepoOwner` row yet is 404, as GitHub answers a repository no one can see yet: its members refuse to
/// join for that reason alone (`graftyard_lookup::NOT_CREATED`). So is one whose group was retired, as a deleted one
/// reads (`graftyard_lookup::RETIRED`). Any other failure stays an error, a 503.
async fn first_use(c: &Ctx<'_>, repo: &Repo) -> Result<std::result::Result<(), Reply>> {
    match ensure_group(c, repo).await {
        Ok(()) => Ok(Ok(())),
        Err(e) if graftyard_lookup::is_gone(&e) => Ok(Err(Reply::not_found())),
        Err(e) => Err(Error::RustError(e)),
    }
}

/// A spread or leader read that failed (`graftyard_lookup::read_spread`): 503 with `Retry-After`, 1 s when the
/// members shed it (`graftyard_lookup::OVERLOADED`), which they answer within about one FOLLOWER_WAIT, else 5 s.
/// A read that `tier-off-leader` shed (`graftyard_lookup::TIER_OFF`: every member declined a whole-tier dump, which
/// the leader never serves) is also logged as `{"shed": "tierOff"}`, so a row counts the 503s this rule makes apart from
/// the members' own sheds (`decisions/DECISIONS.md`, "`tier-off-leader`", the flip). One a leaderless group shed after
/// its probe (`graftyard_lookup::ELECT`) is logged `{"shed": "elect"}`, apart from both: before F128 it was counted as
/// `tierOff`.
pub(crate) fn read_failed(why: &str, e: &str) -> Reply {
    #[cfg(target_arch = "wasm32")]
    if let Some(line) = tier_off_line(why, e) {
        worker::console_log!("{line}");
    }
    let retry = if e.contains(&format!("({})", graftyard_lookup::UNANSWERED)) {
        // F173: the leader answered no member's read index: ask again after one LEADER_RESTART, not at once.
        "3"
    } else if e.contains(graftyard_lookup::OVERLOADED) {
        "1"
    } else {
        "5"
    };
    Reply::error(503, &format!("{why} ({e})"), "rest").with("retry-after", retry)
}

/// edge-shed-429: a write's row read every member shed (`read_failed`'s 503 with `Retry-After: 1`, whose reason names
/// `graftyard_lookup::OVERLOADED`) is, for a writer the edge classes Agent (`crate::admission`), GitHub's secondary
/// rate limit, 429 `retry-after: 1`, as the advert's refusal and the leader's `full` answer it (`design/DESIGN.md`,
/// Shape, the agent block). Any other reply, a read, and every Human, Bot, or MergeQueue writer keep it as it is. B0-33
/// erDA answered 4,669 Agent writes this 503 (`tests/am1/results/edge-refusal.md`, "Row B2"). It runs in `read_repo`,
/// which every REST, GraphQL, task, and lease write's rows pass through, `command_tier_rows` included. `task_claim`'s
/// own `command_tier_rows` is an App's token request under its JWT, not an agent's write, and keeps its 503.
fn shed_for(r: Reply, write: bool, class: Option<graftyard_git::group::ClassWire>) -> Reply {
    let shed =
        r.status == 503 && r.value()["message"].as_str().is_some_and(|m| m.contains(graftyard_lookup::OVERLOADED));
    if write && shed && class == Some(graftyard_git::group::ClassWire::Agent) {
        return Reply::secondary_rate_limit(1);
    }
    r
}

/// `shed_for` with the writer's class read only when it can change the answer: a shed reply on a write. A plain user
/// token's write is Human without a read (`crate::admission`, its actor only), so its 503 stays byte for byte.
async fn shed_reply(c: &Ctx<'_>, who: Option<&Principal>, r: Reply) -> Reply {
    if !c.write.get() || r.status != 503 {
        return r;
    }
    let Some(who) = who else { return r };
    let class = crate::admission(c, who, &[], false, 0).await.map(|a| a.class);
    shed_for(r, true, class)
}

/// `read_failed`'s log line for a `tier-off-leader` or `Elect` shed, each by its own name, `None` for any other failed
/// read. Each reason carries its name in parentheses (`graftyard_lookup::tier_off_why`, `elect_why`).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn tier_off_line(why: &str, e: &str) -> Option<String> {
    [graftyard_lookup::TIER_OFF, graftyard_lookup::ELECT]
        .into_iter()
        .find(|name| e.contains(&format!("({name})")))
        .map(|name| json!({ "shed": name, "why": why }).to_string())
}

const TIER_FAILED: &str = "the repository's tier rows did not answer; retry";

/// A member's read answer with the member that gave it, `member: {site, do}`, so a `rows` answer that does not parse
/// (`parsed_rows`) names its member.
fn with_member((mut v, _, t): (Value, graftyard_lookup::Step, graftyard_lookup::Target)) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.insert("member".into(), json!({ "site": t.site.0, "do": t.do_name }));
    }
    v
}

/// A member's `rows` answer (`with_member`'s) as tier rows. A member built before the `rows` read answers its `ranges`
/// reply (`promoted`, `first`), which only a site day serves: "site release", 503 with `Retry-After: 5`. Any other
/// value that does not parse is a member that could not answer now, as a shed is (B0-33 lpB: five Agent writes at
/// 04:47:13Z, while a learner reset, all on members of one release): its reason names `graftyard_lookup::OVERLOADED`,
/// so `read_failed` gives `Retry-After: 1`, `shed_for` an Agent write's 429, and `gate_ng` an Agent push's `ng`. It is
/// logged with its member and the value's first 200 bytes.
fn parsed_rows(repo: graftyard_types::RepoId, v: &Value) -> std::result::Result<TierRows, String> {
    let value = &v["value"];
    #[cfg_attr(not(target_arch = "wasm32"), allow(unused_variables))]
    let e = match TierRows::from_value(value) {
        Ok(rows) => return Ok(rows),
        Err(e) => e,
    };
    if value.get("promoted").is_some() || value.get("first").is_some() {
        return Err("the repository's members do not serve tier rows yet (site release)".into());
    }
    #[cfg(target_arch = "wasm32")]
    worker::console_log!("{}", unparsed_line(repo, v, &e));
    Err(format!("repo:{}: a member's tier rows did not parse: {}", repo.0.0, graftyard_lookup::OVERLOADED))
}

/// `parsed_rows`' log line: the repository, the member that answered, the parse error, and the value's first 200
/// bytes.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn unparsed_line(repo: graftyard_types::RepoId, v: &Value, e: &serde_json::Error) -> String {
    let text = match &v["value"] {
        Value::String(s) => s.clone(),
        value => value.to_string(),
    };
    let head = String::from_utf8_lossy(&text.as_bytes()[..text.len().min(200)]).into_owned();
    json!({ "rowsUnparsed": { "repo": repo.0.0, "member": v["member"], "error": e.to_string(), "head": head } })
        .to_string()
}

/// `tier_rows`'s query. `ranges` too: a member built before the `rows` read answers its small ranges reply instead of
/// every ref. `packed`: the whole tiers as one JSON string (`TierRows::packed`), which `TierRows::from_value` reads.
fn tier_rows_query(merge: Option<MergeOf>) -> Value {
    let rows = merge.map_or(json!(true), MergeOf::query);
    json!({ "q": { "rows": rows, "ranges": true, "packed": true } })
}

/// The repository's narrow `{"rows": {which: true}}` core read, on a follower by read-index first and then the
/// leader (`graftyard_lookup::read_spread`): `access` for `crate::read_gate`, `agent` for an agent push, or `actions`
/// for `acquirejob`'s secrets and variables. `Ok(Err(why))` when the leader cannot answer it now.
pub(crate) async fn core_rows(c: &Ctx<'_>, repo: &Repo, which: &str) -> Result<std::result::Result<MemStore, String>> {
    Ok(core_rows_q(c, repo, json!({ which: true })).await?.map(|(store, _)| store))
}

/// A push's read gate rows and its agent rows in one read (`{"rows": {"access": true, "agent": true}}`, `design/DESIGN.md`,
/// journey 1, step 1): the store, and whether the member answered the agent rows too (`"agent": true` beside them; a
/// member built before it answers the access rows alone, and `agents::push_context` then reads them on their own).
pub(crate) async fn push_rows(c: &Ctx<'_>, repo: &Repo) -> Result<std::result::Result<(MemStore, bool), String>> {
    core_rows_q(c, repo, json!({ "access": true, "agent": true })).await
}

async fn core_rows_q(c: &Ctx<'_>, repo: &Repo, rows: Value) -> Result<std::result::Result<(MemStore, bool), String>> {
    core_rows_at(c, repo, rows, true).await
}

/// The read gate's access rows on a guessed repository (`beside`): `core_rows`, but a group that answers no leader is
/// not created on a guess; `None` then, and the gate reads again on the resolved repository.
pub(crate) async fn guessed_rows(c: &Ctx<'_>, repo: &Repo) -> Result<std::result::Result<Option<MemStore>, String>> {
    Ok(match core_rows_at(c, repo, json!({ "access": true }), false).await? {
        Ok((store, _)) => Ok(Some(store)),
        Err(e) if e == NO_LEADER => Ok(None),
        Err(e) => Err(e),
    })
}

const NO_LEADER: &str = "the repository's group has no leader";

async fn core_rows_at(
    c: &Ctx<'_>,
    repo: &Repo,
    rows: Value,
    create: bool,
) -> Result<std::result::Result<(MemStore, bool), String>> {
    let chain = ChainId::Repo(repo.id);
    let b = c.bindings();
    let q = json!({ "q": { "rows": rows, "ranges": true } });
    let mut v = crate::spread_read(c, &b, chain, &repo.record, &q).await;
    if create && let Ok(None) = v {
        if let Err(e) = ensure_group(c, repo).await {
            // `crate::read_gate` reads "not created yet" and a retired group as a repository the caller cannot see.
            return if graftyard_lookup::is_gone(&e) { Ok(Err(e)) } else { Err(Error::RustError(e)) };
        }
        v = crate::spread_read(c, &b, chain, &repo.record, &q).await;
    }
    Ok(match v {
        Ok(Some(o)) => {
            let v = with_member(o);
            parsed_rows(repo.id, &v).map(|rows| (TierRows::store(&rows.core), v["value"]["agent"] == json!(true)))
        }
        Ok(None) => Err(NO_LEADER.into()),
        Err(e) => Err(e),
    })
}

/// The owner's `Authz` fold by read-index (`crate::authz_read`), for permissions and `author_association`.
async fn authz(c: &Ctx<'_>, repo: &Repo) -> Option<AuthzFold> {
    crate::authz_read(c, repo.owner, &repo.record).await.ok().flatten()
}

/// The placement's content buckets (its Full sites', never a Witness's: F317), home site first. A repository's blobs
/// are the chain's own objects, so they follow the chain owner's record, not the network's (F320).
pub(crate) fn buckets(c: &Ctx<'_>, repo: &Repo) -> Result<Vec<(SiteId, R2)>> {
    let mut out: Vec<(SiteId, R2)> =
        crate::buckets(c.env, c.sites)?.into_iter().filter(|(s, _)| repo.record.content_sites().contains(s)).collect();
    out.sort_by_key(|(s, _)| *s != repo.record.home);
    Ok(out)
}

/// Whether `who` may write the repository's contents before a command is planned: a user with `Write`, or an
/// installation token whose claims and current installation row both hold `contents: write` (F163: GHES 3.22's
/// "Permissions required for GitHub Apps" lists a release's writes under "Contents" write, and `decide`'s `app_needs`
/// asks the same of `PutAsset` and LFS). The leader's `decide` authorizes the command again either way.
fn can_write(rd: &Read, who: Option<&Principal>) -> bool {
    use graftyard_identity::{Credential, RepoPermission};
    match who {
        Some(Principal { actor: Actor::User(u), .. }) => {
            graftyard_api::view::Directory::permission(&rd.dir, u.0) >= Some(RepoPermission::Write)
        }
        Some(Principal { actor: Actor::App { .. }, credential: Credential::Stateless(claims), .. }) => {
            let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
            let folds: Vec<&dyn graftyard_identity::AuthzRead> =
                rd.dir.authz.iter().map(|a| a as &dyn graftyard_identity::AuthzRead).collect();
            graftyard_identity::app_permission(claims, &folds, &access) >= Some(RepoPermission::Write)
        }
        _ => false,
    }
}

/// Whether `who`'s single-PR read, GraphQL or REST, has its missing test merge computed (`ask_merges`): a writer's or
/// an App's (CI) does, anyone else's is counted as a list's.
fn merge_computes(rd: &Read, who: Option<&Principal>) -> bool {
    can_write(rd, who) || who.is_some_and(|w| matches!(w.actor, Actor::App { .. }))
}

async fn route(c: &Ctx<'_>, req: &mut Request, host: &Host, e: Endpoint<'_>, m: &Meta) -> Result<Reply> {
    let method = req.method();
    let url = req.url()?;
    let query = url.query().unwrap_or("").to_owned();
    // M4-WP2 (`crate::activity`): only once 32.19 and 0x14.3 are enabled; before that every path falls through.
    if let Endpoint::Rest(p) = e {
        let segs: Vec<&str> = p.trim_end_matches('/').split('/').skip(1).collect();
        // M7-WP16: what this route asks of a classic token stored with named scopes, before any handler authenticates.
        c.classic_need.set(crate::usertok::classic_need(&method, &segs));
        // M7-WP11 (`crate::gpg`): only once 0x14.6 is enabled.
        if c.cfg.enabled.contains(&graftyard_identity::IDENTITY_FORMAT_V6)
            && let Some(r) = crate::gpg::route(c, req, &segs).await?
        {
            return Ok(r);
        }
        if let Some(r) = crate::activity::route(c, req, host, &segs, &query).await? {
            return Ok(r);
        }
        // M7-WP6's `rest:migrations`: only where exports are on (`GRAFTYARD_MIGRATIONS`); 404 as before otherwise.
        if crate::migrations::ours(&method, &segs) && crate::migrations::served(c.env) {
            return Box::pin(crate::migrations::route(c, req, &segs, &query)).await;
        }
        // M7-WP13's `rest:enterprise-admin`: only once 0x14.9 is enabled, and then 404 for anyone but a site admin.
        if c.cfg.enabled.contains(&graftyard_identity::IDENTITY_FORMAT_V9)
            && crate::enterprise_admin::ours(&method, &segs)
        {
            return Box::pin(crate::enterprise_admin::route(c, req, &segs)).await;
        }
    }
    match e {
        Endpoint::Status => Ok(rest::status()),
        Endpoint::Rest("" | "/") => Ok(rest::root(host)),
        Endpoint::Rest("/meta") => Ok(rest::meta()),
        Endpoint::Rest("/status") => Ok(rest::status()),
        Endpoint::Rest("/rate_limit") => Ok(rest::rate_limit(&m.rate, m.version)),
        Endpoint::Rest(p) => match (&method, p.trim_end_matches('/').split('/').skip(1).collect::<Vec<_>>().as_slice())
        {
            (Method::Post, ["app", "installations", id, "access_tokens"]) => {
                crate::ident::access_tokens(c, req, id).await
            }
            (Method::Get, ["app"]) => crate::ident::get_app(c, req).await,
            (Method::Get, ["app", "installations"]) => crate::ident::app_installations(c, req, &query).await,
            (Method::Get, ["app", "installations", id]) => crate::ident::app_installation(c, req, id).await,
            (m @ (Method::Get | Method::Patch), ["app", "hook", "config"]) => {
                crate::ident::app_hook_config(c, req, m.clone()).await
            }
            (Method::Delete, ["installation", "token"]) => crate::ident::delete_installation_token(c, req).await,
            (Method::Post, ["app-manifests", code, "conversions"]) if crate::manifest::on(c) => {
                crate::manifest::convert(c, code).await
            }
            (Method::Get, ["repos", owner, repo, "installation"]) => {
                crate::ident::repo_installation(c, req, owner, repo).await
            }
            (Method::Get, ["orgs", org, "installation"]) => crate::ident::org_installation(c, req, org).await,
            (Method::Delete, ["applications", client, "token"]) => crate::ident::revoke_app_token(c, req, client).await,
            (Method::Post, ["applications", client, "token", "scoped"]) => {
                crate::mcp::token_scoped(c, req, client).await
            }
            (Method::Get, ["user"]) => crate::ident::get_user(c, req).await,
            (Method::Get, ["users", login]) => crate::ident::get_named_user(c, login).await,
            (Method::Get, ["orgs", org]) => crate::ident::get_org(c, req, org).await,
            (m @ (Method::Get | Method::Put | Method::Delete), ["orgs", org, "memberships", user]) => {
                crate::ident::membership(c, req, m.clone(), org, user).await
            }
            (Method::Post, ["repos", owner, repo, "transfer"]) => crate::transfer::transfer(c, req, owner, repo).await,
            (Method::Delete, ["orgs", org, "members", user]) => {
                crate::ident::membership(c, req, Method::Delete, org, user).await
            }
            (Method::Get, ["user", "keys"]) => crate::keys::list(c, req).await,
            (Method::Post, ["user", "keys"]) => crate::keys::add(c, req).await,
            (Method::Delete, ["user", "keys", id]) => crate::ssh::delete_key(c, req, id).await,
            (_, ["orgs", org, "invitations"]) => crate::mail::org_invitations(c, req, org, None).await,
            (_, ["orgs", org, "invitations", id]) => crate::mail::org_invitations(c, req, org, Some(id)).await,
            (_, ["orgs", _, "teams", ..] | ["user", "memberships", "orgs", _]) => {
                crate::collab::org_route(c, req, p).await
            }
            (_, ["orgs", _, "actions", "oidc", "customization", "sub"]) => {
                let segs: Vec<&str> = p.trim_end_matches('/').split('/').skip(1).collect();
                match crate::actions::sub::org_route(c, req, &segs).await? {
                    Some(r) => Ok(r),
                    None => Ok(Reply::not_found()),
                }
            }
            (_, ["orgs", _, "actions", "secrets" | "variables", ..]) => {
                let segs: Vec<&str> = p.trim_end_matches('/').split('/').skip(1).collect();
                match crate::secrets::org_route(c, req, &segs).await? {
                    Some(r) => Ok(r),
                    None => Ok(Reply::not_found()),
                }
            }
            (Method::Post, ["orgs", org, "repos"]) => {
                let body = req.json().await.unwrap_or(Value::Null);
                crate::repos::create(c, req, crate::repos::Via::Org((*org).to_owned()), body).await
            }
            (Method::Post, ["user", "repos"]) => {
                let body = req.json().await.unwrap_or(Value::Null);
                crate::repos::create(c, req, crate::repos::Via::User, body).await
            }
            (Method::Get, ["user", "repository_invitations"]) => crate::collab::user_invitation(c, req, None).await,
            (Method::Patch | Method::Delete, ["user", "repository_invitations", id]) => {
                crate::collab::user_invitation(c, req, Some(id)).await
            }
            _ => rest_repo(c, req, host, p, &query).await,
        },
        Endpoint::Graphql => graphql_post(c, req, host).await,
        Endpoint::Uploads(p) => upload(c, req, host, p, &query).await,
        Endpoint::Lfs { owner, repo, rest } => lfs_route(c, req, host, owner, repo, rest, &query, method).await,
        Endpoint::Objects(p) => transfer(c, req, host, p, method).await,
        Endpoint::Codeload { owner, repo, rest } => codeload(c, req, host, owner, repo, rest).await,
        Endpoint::Raw { owner, repo, rest } if matches!(method, Method::Get | Method::Head) => {
            raw(c, req, host, owner, repo, rest).await
        }
        Endpoint::Raw { .. } => Ok(graftyard_api::raw::not_found()),
        Endpoint::OAuth(p) => match (method, p) {
            (Method::Post, "/login/device/code") => crate::ident::device_code(c, req).await,
            (Method::Post, "/login/oauth/access_token") => crate::ident::access_token(c, req).await,
            (Method::Post, "/login/oauth/link") => crate::ident::sign_in_link(c, req).await,
            _ => Ok(Reply::not_found()),
        },
        Endpoint::Repo { .. } | Endpoint::Web(_) => Ok(Reply::not_found()),
    }
}

// ---- writes ----

/// Commits an issue command and returns the reply its leader rendered.
pub(crate) async fn commit_issue(
    c: &Ctx<'_>,
    rd: &Read,
    who: &Principal,
    op: IssueOp<BlobRef>,
    what: What,
) -> Result<Reply> {
    commit_issue_in(c, rd, who, op, what, None).await
}

/// `commit_issue` under its own request id, for an edge route that commits several commands in one request (the
/// Actions rotations): under the request's own id the leader would take the second as a replay of the first and
/// answer the first's outcome without committing it (BF-59 run 1, `tests/m4/results/m4-wp3.md`).
pub(crate) async fn commit_issue_as(
    c: &Ctx<'_>,
    rd: &Read,
    who: &Principal,
    op: IssueOp<BlobRef>,
    what: What,
    rid: graftyard_types::RequestId,
) -> Result<Reply> {
    commit_issue_rid(c, rd, who, op, what, None, rid, None).await
}

/// `commit_issue` of a command whose 204 is `What::Deleted`, refused with `doc`, the route's own documentation path
/// (`Render::doc`), as GHES names it; a release's delete keeps the releases page through `commit_issue`.
pub(crate) async fn commit_deleted(
    c: &Ctx<'_>,
    rd: &Read,
    who: &Principal,
    op: IssueOp<BlobRef>,
    doc: &str,
) -> Result<Reply> {
    commit_issue_rid(c, rd, who, op, What::Deleted, None, c.rid, Some(doc)).await
}

/// `commit_issue` with the session a pull request's creator named in `X-Graftyard-Agent-Session` (AM1-WP3), which
/// `decide` records in `AgentMeta` only for a task of the creating App. Carried only on `OpenPr` by an App's token or
/// a user-to-server token, and only once 32.12 is enabled; otherwise the header changes nothing.
async fn commit_issue_in(
    c: &Ctx<'_>,
    rd: &Read,
    who: &Principal,
    op: IssueOp<BlobRef>,
    what: What,
    session: Option<graftyard_identity::SessionId>,
) -> Result<Reply> {
    commit_issue_rid(c, rd, who, op, what, session, c.rid, None).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "each wrapper supplies a different subset: a session, a request id, a doc"
)]
async fn commit_issue_rid(
    c: &Ctx<'_>,
    rd: &Read,
    who: &Principal,
    op: IssueOp<BlobRef>,
    what: What,
    session: Option<graftyard_identity::SessionId>,
    rid: graftyard_types::RequestId,
    doc: Option<&str>,
) -> Result<Reply> {
    if !c.cfg.enabled.contains(&REPO_FORMAT_ISSUES) {
        return Ok(unavailable(&format!(
            "issue writes need record format {}.{}, which FormatsEnable has not enabled on this install",
            REPO_FORMAT_ISSUES.family, REPO_FORMAT_ISSUES.version
        )));
    }
    // M7-WP14: an issue-family write is a content-creating request under GitHub's secondary limits, except
    // `graftyard-insights`' verdicts and an approval that writes `AgentGate` (`design/AGENT-LAYER.md`, A1.12), which
    // still count against `core`.
    let meta = match &op {
        IssueOp::Review { n, .. } => graftyard_git::tiers::agent_meta(&rd.core, *n).is_some(),
        _ => false,
    };
    let exempt = crate::rate::content_exempt(&op, meta);
    if let Some(r) = crate::rate::content(c, exempt).await {
        return Ok(r);
    }
    let rest_issue = what == What::IssueCreated;
    let rest_pull = what == What::PullCreated;
    let rest_comment = matches!(what, What::IssueCommentCreated { .. });
    let rest_edit = matches!(what, What::IssueCommentUpdated { .. } | What::IssueLocked);
    let rest_label = matches!(what, What::LabelUpdated { .. });
    let render =
        Render { host: c.cfg.host.clone(), isolation: false, dir: rd.dir.clone(), what, doc: doc.map(Into::into) };
    // M7-WP13: a site admin whose read went through on an unlock writes as `Actor::SiteAdmin` (32.46), and the leader
    // checks the admin and the unlock again and audits the write in its own entry.
    let mut who = who.clone();
    if c.site_admin.get()
        && let Actor::User(u) = who.actor
    {
        who.actor = Actor::SiteAdmin(u);
    }
    let who = &who;
    let mut call = IssueCall::new(op, who.clone(), rid, serde_json::to_value(&render)?);
    // 32.29 (`bf77-routes`) for a REST issue create, whose reply only a member of that release renders.
    call.rest_issue = rest_issue && !matches!(call.op, IssueOp::OpenPr { .. });
    // 32.52 (F264) for a REST pull request create, likewise; GraphQL's `createPullRequest` is never marked.
    call.rest_pull = rest_pull && matches!(call.op, IssueOp::OpenPr { .. });
    // 32.32 (F137) for a REST issue comment, likewise.
    call.rest_comment = rest_comment && IssueCall::issue_comment(&call.op);
    // 32.35 (F137) for a REST comment edit or lock change, likewise; an `Edit` is always 32.35.
    call.rest_edit = rest_edit && IssueCall::edit_mark(&call.op);
    // 32.36 (F137) for a REST label update, likewise.
    call.rest_label = rest_label && IssueCall::label_mark(&call.op);
    // Format 32.8, once `FormatsEnable` enabled it, only for a command that can write an agent event: a pull request
    // opened by an App or with a user-to-server token (`AgentMeta` when its App is an `AgentApp`), and a review of a
    // pull request that has `AgentMeta` (`AgentGate`). Every other command keeps its format and its bytes; under a
    // `ghs_` token that is 32.9.
    let agent_event = match &call.op {
        IssueOp::OpenPr { .. } => c.token_app.get().is_some() || matches!(who.actor, Actor::App { .. }),
        IssueOp::Review { n, .. } => graftyard_git::tiers::agent_meta(&rd.core, *n).is_some(),
        _ => false,
    };
    call.agent = agent_event && c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_AGENT);
    if call.agent && matches!(call.op, IssueOp::OpenPr { .. }) {
        call.session = session.filter(|_| c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_TASKS));
    }
    // 32.14 (AM1-WP4) only for a command whose entry may write lease events (`graftyard_git::lease::marks`).
    call.leases = !call.op.is_lease()
        && c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_LEASES)
        && graftyard_git::lease::marks(&call.op, &rd.core);
    // 32.22 for a review comment outside a review, whose single-comment review then leaves an APPROVED or
    // CHANGES_REQUESTED verdict alone. A 32.8 or 32.14 mark wins, and the comment keeps that format's review.
    call.reviews = !call.agent
        && !call.leases
        && IssueCall::single_comment(&call.op)
        && c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_REVIEWS);
    // 32.33 (`host-pause`) for every title or body edit and assignment change once it is enabled, whether or not the
    // issue has a task: its entry may pause or resume the issue's Graftyard-run tasks, and carries a body edit's leases.
    call.pause = IssueCall::pausable(&call.op)
        && c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_HOST_PAUSE);
    // 32.38 (F160) for an App's release create, asset upload or review comment, which `decide` then authors by its bot;
    // a review comment's single-comment review rides it as 32.22's does.
    call.app_bot = matches!(who.actor, Actor::App { .. })
        && IssueCall::bot_mark(&call.op)
        && c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_APP_AUTHOR);
    call.reviews |= call.app_bot && IssueCall::single_comment(&call.op);
    // 32.39 (`fork-mode`) for a Graftyard-run create, whose `decide` then takes `agents_workspace: Fork`.
    call.fork_mode =
        matches!(call.op, IssueOp::CreateRun(_)) && c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_FORK_MODE);
    // F155: a row this command's `decide` writes may name the App's bot account, which the tiers did not name when the
    // edge read its logins; its login goes into the render, or the reply names `ghost[bot]`.
    if let Some(app) = call.names_bot()
        && !rd.dir.logins.contains_key(&app.bot().0.0)
        && let Some(l) = bot_login(c, app).await
    {
        call.name_bot(l);
    }
    if !c.cfg.enabled.contains(&call.format()) {
        let f = call.format();
        return Ok(unavailable(&format!(
            "this write needs record format {}.{}, which FormatsEnable has not enabled on this install",
            f.family, f.version
        )));
    }
    let admit = crate::admission(c, who, &[], false, 0).await;
    let admit = graftyard_git::group::AdmitWire::for_issue(admit, &call.op);
    let mut body = json!({ "rid": rid.to_string(), "cmd": { "issue": call } });
    if let Some(a) = admit {
        body["admit"] = serde_json::to_value(a)?;
    }
    // `leader-render`: the first send carries the render without the owner's `Authz`, which the leader fills from its
    // own dependency read; a later send and `outcome_by_request` carry the whole render, for a duplicate answered from
    // its `request` row, which has no dependency.
    let first = without_authz(&body).to_string();
    let whole = body.to_string();
    // `rd` came from the group's leader, so the group exists: no create probe before the commit.
    let hooks = graftyard_lookup::Hooks {
        first: Some(first.as_bytes()),
        trace: None,
        lookup: None,
        #[cfg(feature = "test-faults")]
        lean: c.lean,
    };
    let (b, chain) = (c.bindings(), ChainId::Repo(rd.repo.id));
    let mut r =
        graftyard_lookup::commit_hedged(&b, chain, &rd.repo.record, whole.as_bytes(), c.colo, 60_000, hooks).await;
    // Test installs: which `Authz` the committed reply rendered from (`authz_source`), one Workers Logs line per command.
    #[cfg(feature = "test-faults")]
    if let Some(source) = r.as_ref().ok().and_then(authz_source) {
        worker::console_log!("{}", json!({ "authzSource": source, "rid": rid.to_string() }));
    }
    // A member built before `leader-render` rendered the first send as it came, with no owner `Authz`: its answer
    // names no source. The command committed, so its outcome by request id renders it again with the whole render.
    if let Ok(done) = &r
        && graftyard_api::hosted::rendered_without_authz(done)
    {
        r = match graftyard_lookup::call_raw(&b, chain, &rd.repo.record, "/outcome_by_request", whole.as_bytes()).await
        {
            Ok((v, _, _)) => match v.get("done") {
                Some(d) => Ok(d.clone()),
                None => Err(Err(format!("the leader answered no outcome for the committed command: {v}"))),
            },
            Err(e) => Err(Err(e)),
        };
    }
    Ok(match r {
        Ok(done) => {
            // The refusal's cause (`IssueErr`) is not in the client's reply, so it is logged.
            if let Some(e) = done.pointer("/refused/err") {
                worker::console_log!("issue command {} refused: {e}", rid);
            }
            done_reply(&done, "/ok/out/issue/reply", "/refused/issue")
        }
        Err(Ok(e)) => match e.pointer("/unsupported") {
            Some(u) => unavailable(&format!("the repository's members do not read record format {u}")),
            None => unavailable(&format!("{e}")),
        },
        Err(Err(e)) => unavailable(&e),
    })
}

/// An issue command's `/commit` body with its render's owner `Authz` left out (`decisions/DECISIONS.md`,
/// "`leader-render`"): about 10 KB of each command, which the leader fills from its own dependency read.
/// Where a committed issue command's reply took the owner's `Authz` from (`leader-render`): `"dep"`, the leader's own
/// dependency read; `"render"`, the edge's render (a later send or an `outcome_by_request`); `"fallback"`, a member that
/// names no source, which the edge then asks `outcome_by_request` with the whole render. `None` for a refusal or any
/// answer that is not an issue command's.
#[cfg(any(test, feature = "test-faults"))]
fn authz_source(done: &Value) -> Option<&'static str> {
    if graftyard_api::hosted::rendered_without_authz(done) {
        return Some("fallback");
    }
    match done.pointer("/ok/out/issue/authz")?.as_str()? {
        "dep" => Some("dep"),
        "render" => Some("render"),
        _ => None,
    }
}

fn without_authz(body: &Value) -> Value {
    let mut b = body.clone();
    if let Some(dir) = b.pointer_mut("/cmd/issue/render/dir") {
        dir["authz"] = Value::Null;
    }
    b
}

/// `GET` and `PUT /api/graftyard/v1/repos/{o}/{r}/agents/policy` (`crate::agents`): the repository's `AgentPolicy`,
/// for a repository admin. The write is `SetAgentPolicy`, format 32.8, whose `decide` checks the admin right.
pub(crate) async fn agent_policy(
    c: &Ctx<'_>,
    _req: &mut Request,
    owner: &str,
    name: &str,
    who: Option<Principal>,
    method: Method,
    body: &Value,
) -> Result<Reply> {
    let Some(who) = who else { return Ok(Reply::error(401, "Requires authentication", "rest")) };
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_AGENT) {
        return Ok(unavailable("agent settings need record format 32.8, which FormatsEnable has not enabled"));
    }
    let rd = match read(c, owner, name, Some(&who)).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let admin = match who.actor {
        Actor::User(u) => {
            graftyard_api::view::Directory::permission(&rd.dir, u.0) >= Some(graftyard_identity::RepoPermission::Admin)
        }
        _ => false,
    };
    match method {
        Method::Get if admin => {
            Ok(Reply::json(200, graftyard_api::agents::policy_json(&graftyard_git::tiers::agent_policy(&rd.core))))
        }
        Method::Get => Ok(graftyard_api::agents::refused(403, "")),
        Method::Put => match graftyard_api::agents::parse_policy(body) {
            Ok(p) => commit_issue(c, &rd, &who, IssueOp::SetAgentPolicy(p), What::AgentPolicy).await,
            Err(r) => Ok(r),
        },
        _ => Ok(Reply::error(405, "Method Not Allowed", "graftyard/agents")),
    }
}

/// The task API under `/api/graftyard/v1/repos/{o}/{r}/tasks` (AM1-WP3, `graftyard_api::tasks`), served only once
/// `FormatsEnable` enabled 32.12; until then 503. Reads render the repository's tiers and the owner's `Authz` from one
/// `read`, so an uninstalled App's tasks read cancelled with no sweep; writes commit an `IssueCall` whose leader renders
/// the reply from the `&Acked`.
pub(crate) async fn tasks(
    c: &Ctx<'_>,
    route: graftyard_api::tasks::Route<'_>,
    who: Option<Principal>,
    method: Method,
    body: &Value,
    query: &str,
) -> Result<Reply> {
    use graftyard_api::tasks::{self as t, Route};
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_TASKS) {
        return Ok(unavailable("the task API needs record format 32.12, which FormatsEnable has not enabled"));
    }
    let (Route::Tasks { owner, repo }
    | Route::Task { owner, repo, .. }
    | Route::Cancel { owner, repo, .. }
    | Route::Log { owner, repo, .. }) = route;
    let caller = who.as_ref().and_then(|p| match p.actor {
        Actor::App { app, .. } => Some(app),
        _ => None,
    });
    // A create's requester, by login, before the read: its reply names the account (`CommandSpec::accounts`).
    let requester = match (&route, &method, body.get("requester").and_then(Value::as_str)) {
        (Route::Tasks { .. }, Method::Post, Some(login)) => match crate::account_of(c, login).await {
            Ok(a) => a,
            Err(e) => return Ok(unavailable(&e)),
        },
        _ => None,
    };
    let rd = match task_command(&route, &method, caller, requester) {
        None => read(c, owner, repo, who.as_ref()).await?,
        Some(spec) => read_command(c, owner, repo, who.as_ref(), spec).await?,
    };
    let rd = match rd {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let Some(authz) = rd.dir.authz.as_ref() else {
        return Ok(unavailable("the owner's Authz chain did not answer; retry"));
    };
    let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
    let reader = t::Reader::of(who.as_ref(), authz, &access);
    let Ok(host) = Host::new(&c.cfg.host, false) else { return Ok(unavailable("the install's host is not valid")) };
    let view = rd.view(&host);
    let op = match (route, method) {
        (Route::Tasks { .. }, Method::Get) => {
            let f = match t::parse_filter(query, &|l| graftyard_api::view::Directory::by_login(&rd.dir, l)) {
                Ok(f) => f,
                Err(r) => return Ok(r),
            };
            return Ok(t::list(&view, authz, crate::now(), &f, reader, &format!("/repos/{owner}/{repo}/tasks")));
        }
        (Route::Task { id, .. }, Method::Get) => return Ok(t::get(&view, authz, crate::now(), id, query, reader)),
        (Route::Log { id, .. }, Method::Get) => {
            let id = match t::log_reader(&view, id, reader) {
                Ok(id) => id,
                Err(r) => return Ok(r),
            };
            return Ok(match session_log(c, &rd, &id).await? {
                Ok(l) => t::log(l.as_ref()),
                Err(r) => r,
            });
        }
        (Route::Tasks { .. }, Method::Post) => t::parse_create(body, requester.map(graftyard_identity::UserId)),
        (Route::Task { id, .. }, Method::Patch) => match t::path_id(id, caller) {
            Some(id) => t::parse_patch(id, body),
            None => return Ok(Reply::not_found()),
        },
        (Route::Cancel { id, .. }, Method::Post) => match t::path_id(id, caller) {
            Some(id) => Ok(IssueOp::CancelTask { id }),
            None => return Ok(Reply::not_found()),
        },
        _ => return Ok(Reply::error(405, "Method Not Allowed", "graftyard/tasks")),
    };
    let op = match op {
        Ok(op) => op,
        Err(r) => return Ok(r),
    };
    let Some(who) = who else { return Ok(Reply::error(401, "Requires authentication", "rest")) };
    if let Some(r) = t::agent_session_create(&op, c.agent_session, authz) {
        return Ok(r);
    }
    let created = matches!(op, IssueOp::CreateTask(_) | IssueOp::CreateRun(_));
    commit_issue(c, &rd, &who, op, What::Task { created, contents: reader.contents }).await
}

/// Task `id`'s stored session log (`design/AGENT-LAYER.md`, Shape, `SessionLog`), for a reader `log_reader` let
/// through on the base `rd`: `session.json` at its session ref's tip on the base, else on the base owner's workspace
/// fork `<owner>-agents/<repo>`, read as the host (no viewer), since only `graftyard-workspace` under the task's live
/// claim writes a session ref. `Ok(None)` while neither holds the ref.
pub(crate) async fn session_log(
    c: &Ctx<'_>,
    rd: &Read,
    id: &graftyard_identity::SessionId,
) -> Result<std::result::Result<Option<graftyard_git::session_log::SessionLog>, Reply>> {
    use graftyard_git::session_log::{LOG_PATH, session_ref};
    let Ok(name) = graftyard_git::refs::RefName::parse(session_ref(id).as_bytes()) else { return Ok(Ok(None)) };
    let Ok(host) = Host::new(&c.cfg.host, false) else {
        return Ok(Err(unavailable("the install's host is not valid")));
    };
    let read_at = |r: &Read| r.view(&host).ref_value(&name);
    let fork;
    let (from, tip) = match read_at(rd) {
        Some(tip) => (rd, tip),
        None => {
            let Ok(owner) = graftyard_identity::Login::parse(&rd.at.owner) else { return Ok(Ok(None)) };
            let base = graftyard_git::controller::RepoRef {
                owner,
                name: match graftyard_identity::RepoName::parse(&rd.at.name) {
                    Ok(n) => n,
                    Err(_) => return Ok(Ok(None)),
                },
            };
            let Ok(graftyard_git::controller::Workspace::Fork(f)) =
                graftyard_git::controller::workspace(graftyard_identity::WorkspaceMode::Fork, &base)
            else {
                return Ok(Ok(None));
            };
            // The fork's refs are read with no read gate (`Gate::Invitees`): the viewer passed `log_reader` on the base,
            // and a base reader need not reach the fork (LF-10).
            let repo = match resolve(c, f.owner.as_str(), f.name.as_str()).await? {
                Ok(Some(r)) => r,
                Ok(None) => return Ok(Ok(None)),
                Err(e) => return Ok(Err(read_failed("the workspace fork's lookup failed; retry", &e))),
            };
            let (o, n) = (f.owner.as_str(), f.name.as_str());
            fork = match read_repo(c, repo, o, n, None, None, Rows::Core, Gate::Invitees).await? {
                Ok(r) => r,
                Err(r) if r.status == 404 => return Ok(Ok(None)),
                Err(r) => return Ok(Err(r)),
            };
            match read_at(&fork) {
                Some(tip) => (&fork, tip),
                None => return Ok(Ok(None)),
            }
        }
    };
    let q = [("commit", tip.hex()), ("path", LOG_PATH.to_owned())];
    match crate::ui::shard_json(c, from, "blob", &q).await {
        Ok(v) => Ok(Ok(graftyard_api::tasks::stored_log(id, v["text"].as_str()))),
        Err(r) if r.status == 404 => Ok(Ok(None)),
        Err(r) => Ok(Err(r)),
    }
}

/// `GET /{owner}/{repo}/files/{sha256}/{name}` (F254): an imported attachment, behind the repository's read gate, from
/// the blob store at the `BlobRef` its `attachment` row names (`graftyard_git::tiers::attachments`), the first row with
/// that SHA-256 and name. Any miss is raw's 404, so a reader cannot tell a private repository from a missing file.
pub(crate) async fn attachment_file(
    c: &Ctx<'_>,
    req: &Request,
    owner: &str,
    name: &str,
    oid: graftyard_types::Digest,
    file: &str,
) -> Result<Reply> {
    use graftyard_api::raw;
    c.read_class.set(true);
    let who = authenticate(c, req).await?;
    let rd = match read(c, owner, name, who.as_ref()).await? {
        Ok(r) => r,
        Err(x) if x.status == 404 => return Ok(raw::not_found()),
        Err(x) => return Ok(x),
    };
    let file = crate::ui::decode(file);
    let rows = graftyard_git::tiers::attachments(&rd.meta, &oid);
    let Some(a) = rows.iter().find(|a| *a.rec.name == *file) else { return Ok(raw::not_found()) };
    let refs_raw = buckets(c, &rd.repo)?;
    let refs: Vec<(SiteId, &R2)> = refs_raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = BlobStore { sites: c.sites, buckets: &refs, copies: Copies::of(&rd.repo.record) };
    Ok(match store.read(rd.repo.id, &a.rec.blob).await {
        Ok(Some(f)) => raw::attachment(f.bytes, &a.rec.content_type, &oid.hex()),
        Ok(None) => raw::not_found(),
        Err(e) => read_failed("the blob store did not answer; retry", &e.0),
    })
}

/// `GET /{owner}/{repo}/_graftyard/sessions/{id}` (`design/AGENT-LAYER.md`, Shape, `SessionLog`): the base's task
/// read with the viewer's access, as `GET .../tasks/{id}/log` reads it, then the stored log as JSON under `Accept:
/// application/json` or as HTML.
pub(crate) async fn session_page(c: &Ctx<'_>, req: &Request, owner: &str, name: &str, id: &str) -> Result<Reply> {
    use graftyard_api::tasks as t;
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_TASKS) {
        return Ok(unavailable("session pages need record format 32.12, which FormatsEnable has not enabled"));
    }
    c.read_class.set(true);
    let who = authenticate(c, req).await?;
    let rd = match read(c, owner, name, who.as_ref()).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let Some(authz) = rd.dir.authz.as_ref() else {
        return Ok(unavailable("the owner's Authz chain did not answer; retry"));
    };
    let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
    let reader = t::Reader::of(who.as_ref(), authz, &access);
    let Ok(host) = Host::new(&c.cfg.host, false) else { return Ok(unavailable("the install's host is not valid")) };
    let view = rd.view(&host);
    let id = match t::log_reader(&view, id, reader) {
        Ok(id) => id,
        Err(r) => return Ok(r),
    };
    let json = req.headers().get("accept")?.is_some_and(|a| a.contains("application/json"));
    Ok(match session_log(c, &rd, &id).await? {
        Ok(l) => t::session_page(&view, l.as_ref(), json),
        Err(r) => r,
    })
}

/// The command read a task request makes (`command-rows`): none for a `GET`, which renders the tiers here; a write
/// reads the read gate's rows and the task it names, with the metadata tier loaded and the logins its reply may name
/// (a create's requester, resolved before the read), and its reply renders on the leader.
fn task_command(
    route: &graftyard_api::tasks::Route<'_>,
    method: &Method,
    caller: Option<graftyard_git::issues::AppId>,
    requester: Option<graftyard_types::AccountId>,
) -> Option<CommandSpec> {
    use graftyard_api::tasks::Route;
    if *method == Method::Get {
        return None;
    }
    let session = match route {
        Route::Task { id, .. } | Route::Cancel { id, .. } => graftyard_api::tasks::path_id(id, caller),
        _ => None,
    };
    let accounts = requester.map(|a| a.0.0).into_iter().collect();
    Some(CommandSpec { session, loaded: true, accounts, owner: 0 })
}

/// The `graftyard_task` field of an installation token request (AM1-WP3, `design/SHARED.md`, "Identity and tokens"):
/// the task's repository is the one the grant names, its tiers and its owner's `Authz` are read fresh, and
/// `graftyard_git::task::token_task` decides. `Ok(Err(reply))` is GitHub's 422, or 503 while 32.12 is not enabled.
pub(crate) async fn task_claim(
    c: &Ctx<'_>,
    owner_authz: &AuthzFold,
    grant: &graftyard_identity::stateless::Grant,
    owner: graftyard_types::AccountId,
    field: &Value,
) -> Result<std::result::Result<graftyard_identity::SessionId, Reply>> {
    let doc = "rest/apps/apps#create-an-installation-access-token-for-an-app";
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_TASKS) {
        return Ok(Err(unavailable("graftyard_task needs record format 32.12, which FormatsEnable has not enabled")));
    }
    let Some(session) = field.as_str().and_then(|s| graftyard_identity::SessionId::parse(s, None)) else {
        return Ok(Err(Reply::error(422, "graftyard_task is not a task id", doc)));
    };
    let first = match &grant.repos {
        graftyard_identity::RepoScope::Selected(ids) if !ids.is_empty() => ids[0],
        _ => {
            return Ok(Err(Reply::error(
                422,
                &graftyard_git::task::TaskTokenError::NeedsRepositories.to_string(),
                doc,
            )));
        }
    };
    // A token on a workspace fork names the fork, and its task lives on the base (`fork-mode`): checked there, with
    // the base owner's `Authz`. A fork still forming (F305) whose base holds the claimed task, created under
    // FORMING_MS ago, answers 503 to retry; the clock is read once, here.
    let now = crate::now();
    let found = workspace_claim(c, first).await;
    if let Err(why) = &found {
        worker::console_log!("graftyard_task: workspace fork {} unread: {why}", first.0.0);
    }
    let (repo, fork, base_authz) = match fork_or_retry(found) {
        Err(reply) => return Ok(Err(reply)),
        Ok(Found::Fork(base, a)) => (base, Some(first), Some(a)),
        Ok(Found::No(why)) => {
            worker::console_log!("{}", why.line(first));
            let Ok(Some(record)) = crate::placement(c, owner).await else {
                return Ok(Err(Reply::error(422, "no such repository", doc)));
            };
            (crate::Repo::new(first, owner, record), None, None)
        }
        Ok(Found::Forming { why, named, base, authz }) => {
            let task = match task_rows(c, &base, &session).await? {
                Ok(core) => graftyard_git::task::task_core(&core, &session),
                Err(_) => None,
            };
            if forming(named, task.as_ref(), &authz, base.id, now) {
                worker::console_log!("{}", forming_line(&why, first));
                return Ok(Err(forming_reply(&why, first)));
            }
            worker::console_log!("{}", why.line(first));
            let Ok(Some(record)) = crate::placement(c, owner).await else {
                return Ok(Err(Reply::error(422, "no such repository", doc)));
            };
            (crate::Repo::new(first, owner, record), None, None)
        }
    };
    let owner_authz = base_authz.as_ref().unwrap_or(owner_authz);
    let (rows, install) = futures_util::future::join(task_rows(c, &repo, &session), crate::install_authz(c)).await;
    let core = match rows? {
        Ok(core) => core,
        Err(r) => return Ok(Err(r)),
    };
    let checked = graftyard_git::task::token_task(
        &core,
        owner_authz,
        install.as_ref().map(|a| a as &dyn graftyard_identity::AuthzRead),
        now,
        grant.app,
        repo.id,
        fork,
        &grant.repos,
        &session,
    );
    Ok(checked.map_err(|e| Reply::error(422, &e.to_string(), doc)))
}

/// The task's own rows on `repo` (`command-rows`), as a store: `token_task` and `forming` read only its `agent_task`
/// row. A read that did not answer, or rows cut short, is the 503 to retry.
async fn task_rows(
    c: &Ctx<'_>,
    repo: &Repo,
    session: &graftyard_identity::SessionId,
) -> Result<std::result::Result<MemStore, Reply>> {
    let spec = CommandSpec { session: Some(session.clone()), owner: repo.owner.0.0, ..CommandSpec::default() };
    Ok(match command_tier_rows(c, repo, &spec).await? {
        Ok(v) => match TierRows::from_value(&v["value"]) {
            Ok(r) if r.complete => Ok(TierRows::store(&r.core)),
            _ => Err(unavailable("the task's repository could not be read; retry")),
        },
        Err(r) => Err(r),
    })
}

/// How long after the claimed task's create a workspace fork with no `fork` row yet reads as still forming (F305,
/// the lead's ruling after fh6): fh6's fork had no `fork` row 31 s after its task was stored and 16.7 s after the
/// controller's create answered 201, and the next token 2.2 s later was 201. The clock is the task's `created`
/// because a fork's `RepoOwner` row carries no time.
const FORMING_MS: u64 = 90_000;

/// Whether a workspace fork whose access rows hold no `fork` row yet is still forming, so its token is a 503 to retry
/// rather than the task check on the fork alone: its network root is a base it is named the workspace of (`named`),
/// the claimed task is a live Graftyard-run task of that base, and the task was created under FORMING_MS before
/// `now`. Anything else is no workspace fork, as before.
fn forming(
    named: bool,
    task: Option<&graftyard_git::task::TaskCore>,
    base_authz: &AuthzFold,
    base: graftyard_types::RepoId,
    now: Timestamp,
) -> bool {
    let Some(t) = task.filter(|_| named) else { return false };
    t.kind == graftyard_git::task::TaskKind::GraftyardRun
        && graftyard_git::task::effective(t, base_authz, base, now).is_live()
        && now.0.saturating_sub(t.created.0) < FORMING_MS
}

/// The line a forming fork's token logs: `workspace_base`'s line for its check, then "forming, retry".
fn forming_line(why: &NoFork, fork: graftyard_types::RepoId) -> String {
    format!("{}; forming, retry", why.line(fork))
}

/// A forming fork's token: the existing 503 with `retry-after: 5` (`unavailable`), naming the check.
fn forming_reply(why: &NoFork, fork: graftyard_types::RepoId) -> Reply {
    unavailable(&format!("the workspace fork is still forming ({}); retry", why.line(fork)))
}

/// `fork`'s base and the base owner's `Authz`, when `fork` is a workspace fork once 32.39 is enabled (`fork-mode`):
/// a repository of `<login>-agents` whose `fork` row names a base of `<login>` with the same name. `Ok(None)` when it
/// is not one; `Err` names the read that did not answer, such as a fork whose group is still forming (F305), which is
/// not proof that it is no workspace fork. A fork still forming (no `fork` row yet) is no workspace fork here: only a
/// token claim, which names a task, can tell it is forming (`workspace_claim`, `task_claim`).
async fn workspace_base(
    c: &Ctx<'_>,
    fork: graftyard_types::RepoId,
) -> std::result::Result<Option<(Repo, AuthzFold)>, String> {
    match workspace_fork(c, fork).await? {
        Ok(found) => Ok(Some(found)),
        Err((why, _)) => {
            worker::console_log!("{}", why.line(fork));
            Ok(None)
        }
    }
}

/// Whether a check that found no workspace fork may be a fork still forming: only access rows with no `fork` row yet
/// (fh6). The other five reasons keep today's answer (the lead's ruling).
fn probes_forming(why: &NoFork) -> bool {
    matches!(why, NoFork::MissingForkRow)
}

/// What `workspace_claim` found for a token's first repository.
enum Found {
    /// A workspace fork: its base and the base owner's `Authz`.
    Fork(Repo, AuthzFold),
    /// No workspace fork, and the check that proved it.
    No(NoFork),
    /// Its access rows hold no `fork` row (`why`), and its network root `base` read: whether the fork is named the
    /// base's workspace (`named`), and the base owner's `Authz`. `task_claim` decides with the claimed task.
    Forming { why: NoFork, named: bool, base: Repo, authz: AuthzFold },
}

/// `workspace_fork`, and for a fork whose access rows hold no `fork` row, its network root read as the base it may be
/// forming from. A read of that root or of either name that does not answer leaves it no workspace fork, as before.
async fn workspace_claim(c: &Ctx<'_>, fork: graftyard_types::RepoId) -> std::result::Result<Found, String> {
    let (why, f) = match workspace_fork(c, fork).await? {
        Ok((base, a)) => return Ok(Found::Fork(base, a)),
        Err((why, Some(f))) if probes_forming(&why) => (why, *f),
        Err((why, _)) => return Ok(Found::No(why)),
    };
    let Ok(root) = crate::repo_by_id(c, f.network().root()).await else { return Ok(Found::No(why)) };
    let (fork_named, base_named) = futures_util::future::join(repo_named_why(c, f), repo_named_why(c, root)).await;
    let (Ok((fl, fname, _, _)), Ok((bl, bname, base, authz))) = (fork_named, base_named) else {
        return Ok(Found::No(why));
    };
    let named = names_match((&fl, &fname), (&bl, &bname)).is_ok();
    Ok(Found::Forming { why, named, base, authz })
}

/// `workspace_base`'s reads and checks: the base, or the check that proved `fork` no workspace fork, with the fork's
/// `RepoOwner` read when it answered. Every `Ok(None)` of `workspace_base` comes from here with its reason, so none
/// goes unlogged (F305: fh5's refused token logged no unread line, and nothing said which check found the fork no fork).
#[allow(clippy::type_complexity)]
async fn workspace_fork(
    c: &Ctx<'_>,
    fork: graftyard_types::RepoId,
) -> std::result::Result<std::result::Result<(Repo, AuthzFold), (NoFork, Option<Box<Repo>>)>, String> {
    if !c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_FORK_MODE) {
        return Ok(Err((NoFork::FormatOff, None)));
    }
    let f = match crate::repo_by_id(c, fork).await {
        Ok(f) => f,
        Err(e) => {
            return unread_unless_absent::<std::convert::Infallible>(&e).map(|_| Err((NoFork::Absent, None)));
        }
    };
    if f.network().root() == fork {
        return Ok(Err((NoFork::Root, None)));
    }
    let rows = core_rows(c, &f, "access")
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .map_err(|e| format!("the fork's access rows: {e}"))?;
    let base = match base_of(&rows) {
        Ok(b) => b,
        Err(why) => return Ok(Err((why, Some(Box::new(f))))),
    };
    let base = crate::repo_by_id(c, base).await.map_err(|e| format!("the base's RepoOwner: {e}"))?;
    let (fork_named, base_named) = futures_util::future::join(repo_named_why(c, f), repo_named_why(c, base)).await;
    let (fl, fname, _, _) = fork_named.map_err(|e| format!("the fork's name: {e}"))?;
    let (bl, bname, base, a) = base_named.map_err(|e| format!("the base's name: {e}"))?;
    Ok(names_match((&fl, &fname), (&bl, &bname)).map(|()| (base, a)).map_err(|w| (w, None)))
}

/// The check that proved `workspace_base`'s repository no workspace fork (F305).
#[derive(Clone, Debug, PartialEq, Eq)]
enum NoFork {
    /// 32.39 (`fork-mode`) is not enabled.
    FormatOff,
    /// A fresh leader read proved no `RepoOwner` row (`NO_REPO_OWNER`).
    Absent,
    /// The repository's network root is itself: its `RepoOwner` read named no fork's network.
    Root,
    /// Its access rows hold no `fork` row.
    MissingForkRow,
    /// Its `fork` row names no `fork_of`.
    MissingForkOf,
    /// Its owner is not `<base owner>-agents`, or its name is not the base's: `fork` and `base` as `owner/name`.
    Names { fork: String, base: String },
}

impl NoFork {
    /// The one line `workspace_base` logs: the repository's id and the check.
    fn line(&self, fork: graftyard_types::RepoId) -> String {
        let check = match self {
            NoFork::FormatOff => "format 32.39 is not enabled".to_owned(),
            NoFork::Absent => "no RepoOwner row".to_owned(),
            NoFork::Root => "its network root is itself".to_owned(),
            NoFork::MissingForkRow => "its access rows hold no fork row".to_owned(),
            NoFork::MissingForkOf => "its fork row names no fork_of".to_owned(),
            NoFork::Names { fork, base } => format!("{fork} is not the workspace of {base}"),
        };
        format!("workspace_base: repository {} is no workspace fork: {check}", fork.0.0)
    }
}

/// The base a fork's access rows name: its `fork` row's `fork_of`.
fn base_of(rows: &MemStore) -> std::result::Result<graftyard_types::RepoId, NoFork> {
    let row = graftyard_git::tiers::fork(rows).ok_or(NoFork::MissingForkRow)?;
    row.fork_of.map(|(base, _)| base).ok_or(NoFork::MissingForkOf)
}

/// A workspace fork is `<login>-agents/<name>` of the base `<login>/<name>`, case-insensitively; each as (owner, name).
fn names_match(fork: (&str, &str), base: (&str, &str)) -> std::result::Result<(), NoFork> {
    if fork.0.eq_ignore_ascii_case(&format!("{}-agents", base.0)) && fork.1.eq_ignore_ascii_case(base.1) {
        Ok(())
    } else {
        Err(NoFork::Names { fork: format!("{}/{}", fork.0, fork.1), base: format!("{}/{}", base.0, base.1) })
    }
}

/// `workspace_base`'s answer to a `RepoOwner` read of the fork that failed: no such repository, which only a fresh
/// leader read proves (`NO_REPO_OWNER`, F169), is no workspace fork; any other failure is a read that did not answer.
fn unread_unless_absent<T>(e: &str) -> std::result::Result<Option<T>, String> {
    if e.ends_with(crate::NO_REPO_OWNER) { Ok(None) } else { Err(format!("the fork's RepoOwner: {e}")) }
}

/// `task_claim`'s answer to `workspace_base` (F305): a fork it could not read is a 503 to retry, never the base-less
/// check whose `NoTask` is GitHub's 422, which a client takes as a request that will never pass.
fn fork_or_retry<T>(found: std::result::Result<T, String>) -> std::result::Result<T, Reply> {
    found.map_err(|why| unavailable(&format!("the workspace fork could not be read ({why}); retry")))
}

/// The repository a `createPullRequest` head names and the head branch's tip, read fresh on that repository's own
/// group (`refs_page`): by id, or for gh's `owner:branch` as `owner`'s repository of the base's name, the name
/// `gh repo fork` gives the fork [inference: a fork renamed at creation is not found this way]. `None` when the
/// repository does not exist, the caller may not read it, or the branch is missing; the plan then answers as it did
/// before. A token with a `task` claim on the base may also name the base's own workspace fork, which its
/// `graftyard-agent` token cannot read (`token_task` gives it the base alone): that is the controller's draft
/// (`fork-mode-hosted`). Another network's repository is returned too: its `decide` refuses it with GHES's 422
/// (`IssueOp::OpenPr`). A detached fork's head on any other base is `Err(DetachedHead)`, which the caller answers with
/// the residency rule's 422 (M7-WP14, `decisions/DECISIONS.md`, "`residency`").
async fn fork_head_tip(
    c: &Ctx<'_>,
    who: &Principal,
    head: graphql::ForkHead,
    base: graftyard_types::RepoId,
    base_name: &str,
) -> Result<std::result::Result<Option<ForkHeadTip>, DetachedHead>> {
    let (repo, branch) = match head {
        graphql::ForkHead::Id { repo, branch } => match crate::repo_by_id(c, repo).await {
            Ok(r) => (r, branch),
            Err(_) => return Ok(Ok(None)),
        },
        graphql::ForkHead::Owner { owner, branch } => match resolve(c, &owner, base_name).await? {
            Ok(Some(r)) => (r, branch),
            _ => return Ok(Ok(None)),
        },
    };
    let readable = matches!(
        crate::read_gate(c, &repo, Some(who), None, crate::colo::OFF).await?,
        Ok(graftyard_identity::Decision::Allow)
    );
    let own_workspace = || async {
        graftyard_git::task::claim(who).is_some()
            && workspace_base(c, repo.id).await.is_ok_and(|w| w.is_some_and(|(b, _)| b.id == base))
    };
    if !readable && !own_workspace().await {
        return Ok(Ok(None));
    }
    // Only a head that roots its own network can be a detached fork, so a fork in the base's network reads no rows.
    if repo.id != base
        && repo.network().root() == repo.id
        && let Ok(Ok(rows)) = core_rows(c, &repo, "access").await
        && graftyard_git::tiers::detached(&rows).is_some()
    {
        return Ok(Err(DetachedHead));
    }
    let Ok(name) = graftyard_git::refs::RefName::parse(format!("refs/heads/{branch}").as_bytes()) else {
        return Ok(Ok(None));
    };
    let Some((login, repo_name, repo, a)) = repo_named(c, repo).await else { return Ok(Ok(None)) };
    let tip = match crate::refs_page(c, &repo, name.as_bytes(), None).await? {
        Ok((_, page)) => page.refs.into_iter().find(|(n, _)| n.as_bytes() == name.as_bytes()).map(|(_, o)| o),
        Err(_) => None,
    };
    let Some(tip) = tip.and_then(|o| graftyard_git::refs::ObjectId::parse_hex(o.as_bytes())) else {
        return Ok(Ok(None));
    };
    let at = RepoRef { id: repo.id, owner: login, owner_id: repo.owner, name: repo_name };
    let org = graftyard_identity::AuthzRead::opened(&a) == Some(graftyard_identity::AccountKind::Org);
    Ok(Ok(Some(((at, name, tip), org))))
}

/// A fork head's repository, branch and tip, and whether its owner is an org.
type ForkHeadTip = ((RepoRef, graftyard_git::refs::RefName, graftyard_git::refs::ObjectId), bool);

/// `fork_head_tip`'s head is a detached fork, which opens no pull request outside its own network.
struct DetachedHead;

/// The residency rule's 422 for a detached fork's head (`decisions/DECISIONS.md`, "`residency`").
const DETACHED_HEAD: &str = "The head repository is a fork kept in its owner's data residency region, outside the base \
                             repository's network, so it cannot open a pull request to it";

/// A merge's conflict, as `mergePullRequest` reports it [unverified: GitHub's text for a conflicting merge].
fn conflict() -> graftyard_git::merge::RuleViolation {
    graftyard_git::merge::RuleViolation::NotUpToDate
}

/// A fork head's tip, read through the fork's own `fresh` (`design/DESIGN.md`, journey 2, step 1): the request planned
/// at it, which the plan pins and `Merge::decide` lands, and the fork, whose chain the shard then catches up. GitHub's
/// `sha`, when given, must match it. A same-repository request is returned as it is, with no read.
async fn at_fork_tip(
    c: &Ctx<'_>,
    req: MergeRequest,
    sha: Option<graftyard_git::refs::ObjectId>,
) -> std::result::Result<std::result::Result<(MergeRequest, Option<Repo>), MergeError>, String> {
    let Some(head) = req.fork.clone() else { return Ok(Ok((req, None))) };
    let fork = crate::repo_by_id(c, head.repo).await?;
    let page = crate::refs_page(c, &fork, head.branch.as_bytes(), None)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:?}"))?;
    let name = head.branch.display();
    let tip = page
        .1
        .refs
        .iter()
        .find(|(n, _)| *n == name)
        .and_then(|(_, o)| graftyard_git::refs::ObjectId::parse_hex(o.as_bytes()));
    Ok(req.at_tip(tip, sha).map(|r| (r, Some(fork))))
}

/// `GitCacheShard::merge` on the leader site's shard of the network: the `MergePlan` of `req` (`POST /merge` with
/// `method` on the shard).
async fn merge_plan(
    c: &Ctx<'_>,
    repo: &Repo,
    req: &MergeRequest,
    fork: Option<&Repo>,
) -> std::result::Result<std::result::Result<MergePlan, CacheError>, String> {
    let q = graftyard_git::merge_cache::chain_query(req.base_old, &[(req.n, req.head)], req.method);
    let uri = |r: &Repo| serde_json::to_string(&r.record).map(|j| String::from(js_sys::encode_uri_component(&j)));
    let record = uri(repo).map_err(|e| e.to_string())?;
    let mut url = format!("{}&{q}&record={record}", crate::shard_at_url("/merge", repo));
    // A fork head's chain, so the shard's catch-up reads it and the fork's commits are on the disk it merges on.
    if let Some(f) = fork {
        url.push_str(&format!("&headfork={}&headrecord={}", f.id.0.0, uri(f).map_err(|e| e.to_string())?));
    }
    // The shard on the leader's site, which the read just before named, as `PrSync` and the `MergeQueue` consumer
    // merge "where the leader is" (`workers/site/src/prsync.rs`): it is the shard `PrSync`'s test merge caught up, and
    // its catch-up reads are local to the leader. The home site's shard, when the leader is elsewhere, caught up
    // across regions first, 280 to 610 ms (`tests/m2/results/m2-wp6.md`, "Merge latency").
    let leader = graftyard_lookup::cached_leader(ChainId::Repo(repo.id)).map(|t| t.site);
    #[cfg(feature = "test-faults")]
    let leader = c.shard.or(leader);
    let stub = crate::shard_at(c, repo, leader).map_err(|e| e.to_string())?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post);
    let mut r = crate::shard_call(&stub, Request::new_with_init(&url, &init).map_err(|e| e.to_string())?)
        .await
        .map_err(|e| e.to_string())?;
    let text = r.text().await.map_err(|e| e.to_string())?;
    if r.status_code() != 200 {
        return Err(format!("{} {text}", r.status_code()));
    }
    let a: ChainAnswer = serde_json::from_str(&text).map_err(|e| format!("{e}: {text}"))?;
    c.timing.mark("merge_plan");
    #[cfg(feature = "test-faults")]
    if let Ok(Some(t)) = r.headers().get("x-graft-timing") {
        *c.timing.shard.borrow_mut() = t;
    }
    Ok(a.merge_plan(req))
}

/// After a GraphQL read's reply, what its `mergeable` fields lacked (`graftyard_api::gql::MergeAsks`), to the leader
/// site's shard of the network, as `merge_plan` finds it: each single-PR read's merge as a GET's (`/demand?cause=get`),
/// which the shard coalesces per PR, budgets, computes, and commits, so a later poll reads it, and one count of the PRs
/// a list rendered (`/ask?cause=list`), which never computes. A GET computes only for a writer or an App token (CI);
/// another reader's is counted as a list's, a field that does not compute. The reply never waits on the shard.
fn ask_merges(c: &Ctx<'_>, repo: &Repo, asks: graftyard_api::gql::MergeAsks, computes: bool) {
    use graftyard_git::prsync::MergeCause;
    if asks.single.is_empty() && asks.listed.is_empty() {
        return;
    }
    let leader = graftyard_lookup::cached_leader(ChainId::Repo(repo.id)).map(|t| t.site);
    let Ok(stub) = crate::shard_at(c, repo, leader) else { return };
    let Ok(record) = serde_json::to_string(&repo.record) else { return };
    let record = String::from(js_sys::encode_uri_component(&record));
    let mut urls: Vec<String> = Vec::new();
    let mut listed = asks.listed.len();
    for (n, (base, head)) in &asks.single {
        if computes {
            let (b, h, cause) = (base.hex(), head.hex(), MergeCause::Get.as_str());
            urls.push(format!(
                "{}&n={}&base={b}&head={h}&cause={cause}&record={record}",
                crate::shard_at_url("/demand", repo),
                n.0
            ));
        } else {
            listed += 1;
        }
    }
    if listed > 0 {
        urls.push(format!("{}&cause={}&count={listed}", crate::shard_at_url("/ask", repo), MergeCause::List.as_str()));
    }
    c.ctx.wait_until(async move {
        for url in urls {
            let mut init = RequestInit::new();
            init.with_method(Method::Post);
            let Ok(req) = Request::new_with_init(&url, &init) else { continue };
            if let Err(e) = stub.fetch_with_request(req).await {
                console_error!("merge ask {}: {e}", url.split('&').next().unwrap_or(""));
            }
        }
    });
}

/// Commits a merge or merge-queue command and returns the reply its leader rendered from the `&Acked`, once
/// `FormatsEnable` has enabled 32.4; until then 503.
async fn commit_merge(c: &Ctx<'_>, rd: &Read, cmd: MergeCmd, what: What) -> Result<Reply> {
    // `Merged` and the queue row name the merging user (`UserId`), so a merge has no form for an App yet: an
    // installation token gets GitHub's 403 for a permission it lacks, not a 401 that says the token is bad.
    let app = |p: &Principal| matches!(p.actor, Actor::App { .. });
    let by_app = match &cmd {
        MergeCmd::Merge(m) => app(&m.actor),
        MergeCmd::Queue(q) => q.actor.as_ref().is_some_and(app),
        MergeCmd::Land(_) | MergeCmd::Cursor(_) => false,
    };
    if by_app {
        return Ok(Reply::error(
            403,
            "Resource not accessible by integration",
            "rest/pulls/pulls#merge-a-pull-request",
        ));
    }
    if !c.cfg.enabled.contains(&REPO_FORMAT_V4) {
        return Ok(unavailable(&format!(
            "merges need record format {}.{}, which FormatsEnable has not enabled on this install",
            REPO_FORMAT_V4.family, REPO_FORMAT_V4.version
        )));
    }
    let admit = match &cmd {
        MergeCmd::Merge(m) => crate::admission(c, &m.actor, &[], false, 0).await,
        MergeCmd::Queue(graftyard_git::queue::QueueOp { actor: Some(p), .. }) => {
            crate::admission(c, p, &[], false, 0).await
        }
        _ => None,
    };
    let render = Render { host: c.cfg.host.clone(), isolation: false, dir: rd.dir.clone(), what, doc: None };
    let call = MergeCall { cmd, render: serde_json::to_value(&render)? };
    let mut body = json!({ "rid": c.rid.to_string(), "cmd": { "merge": call } });
    if let Some(a) = admit {
        body["admit"] = serde_json::to_value(a)?;
    }
    c.timing.mark("plan");
    // BF-79 b: a test install's driver pushes to a fork head while the planned merge waits here (`Ctx::merge_hold_ms`).
    #[cfg(feature = "test-faults")]
    if let (Some(ms), MergeCmd::Merge(_)) = (c.merge_hold_ms, &call.cmd) {
        worker::Delay::from(std::time::Duration::from_millis(ms)).await;
        c.timing.mark("hold");
    }
    // `rd` came from the group's leader, so the group exists: no create probe before the commit.
    let trace_steps = std::cell::RefCell::new(Vec::new());
    let hooks = graftyard_lookup::Hooks {
        first: None,
        trace: cfg!(feature = "test-faults").then_some(&trace_steps),
        lookup: None,
        #[cfg(feature = "test-faults")]
        lean: c.lean,
    };
    let r = graftyard_lookup::commit_hedged(
        &c.bindings(),
        ChainId::Repo(rd.repo.id),
        &rd.repo.record,
        body.to_string().as_bytes(),
        c.colo,
        60_000,
        hooks,
    )
    .await;
    c.timing.mark("commit");
    trace(c, trace_steps.into_inner());
    Ok(match r {
        Ok(done) => {
            if let Some(e) = done.pointer("/refused/err") {
                worker::console_log!("merge command {} refused: {e}", c.rid);
            }
            done_reply(&done, "/ok/out/merge/reply", "/refused/merge/reply")
        }
        Err(Ok(e)) => match e.pointer("/unsupported") {
            Some(u) => unavailable(&format!("the repository's members do not read record format {u}")),
            None => unavailable(&format!("{e}")),
        },
        Err(Err(e)) => unavailable(&e),
    })
}

/// The reply to an issue or merge command's `done`: the leader's render at `ok` or `refused`, or, for an agent
/// command the leader refused at admission or let wait out its bound (`{"full": {"retry_after_s": n}}`), 429 with
/// `retry-after` and the secondary-rate-limit text, as the ref writes answer it (`design/DESIGN.md`, Shape, the agent
/// block). B0-33 pfA and pgA answered 2,754 and 1,728 of these 503 (`tests/am1/results/b033-pfa.md`).
fn done_reply(done: &Value, ok: &str, refused: &str) -> Reply {
    if let Some(s) = done.pointer("/full/retry_after_s").and_then(Value::as_u64) {
        return Reply::secondary_rate_limit(u32::try_from(s).unwrap_or(u32::MAX));
    }
    match done
        .pointer(ok)
        .or_else(|| done.pointer(refused))
        .and_then(|v| serde_json::from_value::<WireReply>(v.clone()).ok())
    {
        Some(w) => w.reply(),
        None => unavailable(&format!("the member answered {done}")),
    }
}

/// A `Push` with one ref update, M1's write path: `DELETE /git/refs/{ref}`.
async fn delete_ref(c: &Ctx<'_>, rd: &Read, who: &Principal, u: graftyard_git::refs::RefUpdate) -> Result<Reply> {
    let mut push = Push {
        updates: vec![u],
        atomicity: Atomicity::PerRef,
        pack: None,
        actor: who.clone(),
        options: Vec::new(),
        request: c.rid,
        agent: None,
        provenance: Vec::new(),
        protected: Vec::new(),
        changed: Vec::new(),
        leases: false,
        test_format: false,
        base_owner: None,
        audit: None,
        walked: None,
    };
    push.audit = crate::audit_mark(c);
    let admit = crate::admission(c, who, &[], true, 0).await;
    let mut body = serde_json::to_value(CommitReq { rid: c.rid.to_string(), cmd: push })?;
    if let Some(a) = admit {
        body["admit"] = serde_json::to_value(a)?;
    }
    Ok(match crate::commit(c, &rd.repo, &body, None, None, None).await? {
        Ok(PushOutcome::Ok(ok)) if ok.out.refs.iter().all(|o| *o == graftyard_git::repo::RefOutcome::Ok) => {
            Reply::empty(204)
        }
        Ok(PushOutcome::Ok(_)) => Reply::error(422, "Reference cannot be updated", "rest/git/refs"),
        Ok(PushOutcome::Refused(r)) if r.status == 403 => {
            Reply::error(403, "Resource not accessible by integration", "rest/git/refs")
        }
        Ok(PushOutcome::Refused(r)) => crate::agents::ref_refused(r.status, &r.err, "rest/git/refs"),
        Ok(PushOutcome::Full(f)) => Reply::secondary_rate_limit(f.retry_after_s),
        Ok(PushOutcome::NotLeader(_)) | Err(_) => unavailable("the repository's group has no leader; retry"),
    })
}

// ---- GraphQL ----

async fn graphql_post(c: &Ctx<'_>, req: &mut Request, host: &Host) -> Result<Reply> {
    let session = req.headers().get("x-graftyard-agent-session")?;
    let body: Value = req.json().await.unwrap_or(Value::Null);
    // A persisted document by hash (the web app's); a request that carries its own `query` is unchanged.
    let q = match crate::ui::persisted(&body) {
        Ok(Some(text)) => text,
        Ok(None) => body["query"].as_str().unwrap_or("").to_owned(),
        Err(reply) => return Ok(reply),
    };
    let vars = body["variables"].as_object().cloned();
    let gq = match Gql::parse(&q, vars.clone(), body["operationName"].as_str().map(str::to_owned)) {
        Ok(r) => r,
        Err(e) => return Ok(Reply::json(200, json!({ "errors": [e.json()] }))),
    };
    if graftyard_lookup::lifeboat() && gq.is_mutation().unwrap_or(true) {
        return Ok(Reply::error(503, "the lifeboat is read-only", "graphql"));
    }
    // What an MCP-scoped token needs for this request: the highest need of its root fields (`authenticate`).
    let mutation = gq.is_mutation().unwrap_or(true);
    c.gql_need.set(gq.roots().ok().and_then(|roots| {
        roots.iter().try_fold(graftyard_identity::WriteScope::Read, |most, (f, a)| {
            Some(most.max(graftyard_identity::WriteScope::graphql_need(mutation, f, a.get("input"))?))
        })
    }));
    // gh's `repo create` without a README: `createRepository(input:)` names no repository yet (`crate::repos`).
    if let Ok(roots) = gq.roots()
        && let [(field, args)] = roots.as_slice()
        && field == "createRepository"
    {
        let input = args.get("input").cloned().unwrap_or(Value::Null);
        let owner = input["ownerId"].as_str().and_then(graftyard_wire::NodeId::parse).and_then(|n| {
            matches!(n.ty, graftyard_wire::NodeType::User | graftyard_wire::NodeType::Organization)
                .then(|| graftyard_types::AccountId(graftyard_types::DbId(n.id())))
        });
        let via = crate::repos::Via::Graphql {
            owner,
            query: q.clone(),
            variables: vars.clone().map(Value::Object).unwrap_or(Value::Null),
        };
        let r = crate::repos::create(c, req, via, graftyard_api::repos::graphql_input(&input)).await?;
        // A refusal before the leader rendered is GraphQL's error shape, at 200.
        return Ok(if r.status == 200 {
            r
        } else {
            let m = r.value()["message"].as_str().unwrap_or("Repository creation failed.").to_owned();
            let m = r.value()["errors"][0]["message"].as_str().map(str::to_owned).unwrap_or(m);
            Reply::json(
                200,
                json!({ "data": { "createRepository": null },
                "errors": [{ "type": "UNPROCESSABLE", "path": ["createRepository"], "message": m }] }),
            )
        });
    }
    let target = match graphql::route(&gq) {
        Ok(t) => t,
        Err(e) => return Ok(Reply::json(200, json!({ "errors": [e.json()] }))),
    };
    // F149: `updateIssue` routes to its issue's repository only once 32.37 is enabled; until then it answers as on
    // main, which routed it nowhere.
    let milestones_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_MILESTONES);
    let target =
        target.filter(|_| milestones_on || !gq.roots().is_ok_and(|r| r.iter().any(|(f, _)| f == "updateIssue")));
    // A merge reads only the rows it plans from, and its logins while the git cache plans it: neither needs the
    // other, and only the leader's render reads them (the `Plan::Merge` arm). Every other request reads both tiers
    // and its logins first.
    let merging = merge_pull_id(&gq);
    // A query is read-class (`Ctx::read_class`); a mutation, including a merge, reads everything fresh.
    c.read_class.set(!gq.is_mutation().unwrap_or(true));
    c.write.set(!c.read_class.get());
    c.decided.set(graphql_decided(&gq));
    // The caller's token and the repository are read at once: neither read needs the other.
    let find = async {
        match &target {
            None => Ok::<_, Error>(None),
            Some(graphql::Target::Name { owner, name }) => Ok(Some(match resolve(c, owner, name).await? {
                Ok(Some(repo)) => Ok((owner.clone(), name.clone(), repo, None, None)),
                Ok(None) => Err(None),
                Err(e) => Err(Some(e)),
            })),
            // A node id names the repository by id: it is resolved once, by `repo_named`, not again by its name. A
            // merge's tier read needs only the repository, so it runs alongside the name's reads.
            Some(graphql::Target::Id(id)) => {
                let Ok(repo) = crate::repo_by_id(c, graftyard_types::RepoId(graftyard_types::DbId(*id))).await else {
                    return Ok(Some(Err(None)));
                };
                let rows = async {
                    match merging {
                        Some(id) => Some(tier_rows(c, &repo, Some(MergeOf::Id(graftyard_types::DbId(id)))).await),
                        None => None,
                    }
                };
                let (named, rows) = futures_util::future::join(repo_named(c, repo.clone()), rows).await;
                Ok(Some(match named {
                    Some((owner, name, repo, a)) => Ok((owner, name, repo, Some(a), rows)),
                    None => Err(None),
                }))
            }
        }
    };
    let (who, found) =
        futures_util::future::join(timed(c, "auth", authenticate(c, req)), timed(c, "resolve", find)).await;
    let Some(who) = who? else {
        let r = crate::refused(c);
        let m = r.value()["message"].clone();
        return Ok(Reply::json(r.status, json!({ "message": m, "status": r.status.to_string() })));
    };
    let (owner, name, rd, found) = match found? {
        None => {
            let viewer = match who.actor {
                Actor::User(u) => crate::ident::login(c, u.0).await.map(|login| graphql::Viewer { id: u.0, login }),
                _ => None,
            };
            return Ok(Reply::json(200, graphql::query_viewer(&gq, viewer.as_ref())));
        }
        Some(Ok((owner, name, repo, a, rows))) => {
            let rows = match merging {
                Some(id) => Rows::Merge(MergeOf::Id(graftyard_types::DbId(id)), rows),
                // A query reads only the rows its reply renders (`graftyard_api::narrow`), and a mutation only the rows
                // its plan reads (F107), else both whole tiers when the member says the plan needs them.
                None if !gq.is_mutation().unwrap_or(true) => Rows::Api(graftyard_api::narrow::Route::Graphql {
                    query: q.clone(),
                    variables: vars.clone(),
                    op: body["operationName"].as_str().map(str::to_owned),
                }),
                None => Rows::Write(graftyard_api::narrow::Write::Mutation {
                    query: q.clone(),
                    variables: vars.clone(),
                    op: body["operationName"].as_str().map(str::to_owned),
                }),
            };
            let rd = read_repo(c, repo.clone(), &owner, &name, Some(&who), a.clone(), rows, Gate::Readers).await?;
            (owner, name, rd, Some((repo, a)))
        }
        Some(Err(Some(e))) => return Ok(read_failed("the repository lookup failed; retry", &e)),
        Some(Err(None)) => match &target {
            Some(graphql::Target::Name { owner, name }) => (owner.clone(), name.clone(), Err(Reply::not_found()), None),
            _ => {
                return Ok(Reply::json(
                    200,
                    json!({ "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve to a node with that id." }] }),
                ));
            }
        },
    };
    let mut rd = match rd {
        Ok(r) => r,
        // A node id the caller may not read answers as an unknown node, so the reply never names the repository.
        Err(r) if r.status == 404 && matches!(target, Some(graphql::Target::Id(_))) => {
            return Ok(Reply::json(
                200,
                json!({ "errors": [{ "type": "NOT_FOUND", "message": "Could not resolve to a node with that id." }] }),
            ));
        }
        Err(r) if r.status == 404 => {
            let m = format!("Could not resolve to a Repository with the name '{owner}/{name}'.");
            return Ok(Reply::json(
                200,
                json!({ "data": { "repository": null },
                "errors": [{ "type": "NOT_FOUND", "path": ["repository"], "message": m }] }),
            ));
        }
        Err(r) => return Ok(r),
    };
    agent_reads(c, &mut rd, &gq, &q, host).await;
    // A `createPullRequest` whose head is another repository: that repository and its head's tip, read for the plan
    // (`graphql::fork_head`). Only once forks are enabled; before then every head is the addressed repository's.
    if crate::forks::on(c)
        && let Some(h) = graphql::fork_head(&gq, rd.repo.id)
    {
        match fork_head_tip(c, &who, h, rd.repo.id, &rd.at.name).await? {
            Ok(Some((found, org))) => {
                rd.dir.repos.borrow_mut().push((found.0.clone(), org));
                rd.dir.heads.push(found);
            }
            Ok(None) => {}
            Err(DetachedHead) => {
                return Ok(Reply::json(
                    200,
                    json!({ "data": { "createPullRequest": null }, "errors": [{ "type": "UNPROCESSABLE",
                        "path": ["createPullRequest"], "message": DETACHED_HEAD }] }),
                ));
            }
        }
    }
    let r = rd.view(host);
    if !gq.is_mutation().unwrap_or(false) {
        let rendered = js_sys::Date::now();
        let (mut v, mut asks) = graphql::query_asks(&gq, Some(&r));
        if crate::ui::read_compares(c, &rd).await {
            (v, asks) = graphql::query_asks(&gq, Some(&r));
        }
        if !rd.dir.picks.missed() {
            ask_merges(c, &rd.repo, asks, merge_computes(&rd, Some(&who)));
            c.timing.add("render", rendered);
            return Ok(Reply::json(200, v));
        }
        // The render asked for a selection the member did not make (a member of another release): both whole tiers.
        drop(r);
        let Some((repo, a)) = found else { return Ok(unavailable("the repository could not be read; retry")) };
        let mut rd = match read_repo(c, repo, &owner, &name, Some(&who), a, Rows::All, Gate::Readers).await? {
            Ok(rd) => rd,
            Err(r) => return Ok(r),
        };
        agent_reads(c, &mut rd, &gq, &q, host).await;
        let r = rd.view(host);
        let (mut v, mut asks) = graphql::query_asks(&gq, Some(&r));
        if crate::ui::read_compares(c, &rd).await {
            (v, asks) = graphql::query_asks(&gq, Some(&r));
        }
        ask_merges(c, &rd.repo, asks, merge_computes(&rd, Some(&who)));
        return Ok(Reply::json(200, v));
    }
    let p = match graphql::plan(&gq, &r) {
        Ok(p) => p,
        Err(e) => return Ok(Reply::json(200, e)),
    };
    let what = What::Graphql {
        query: q.clone(),
        variables: vars.map(Value::Object).unwrap_or(Value::Null),
        field: p.field.clone(),
        subject: p.subject.map(|n| n.0),
    };
    let queue = |op| MergeCmd::Queue(QueueOp { op, actor: Some(who.clone()) });
    match p.plan.clone() {
        graphql::Plan::Issue(op) => {
            // An assignment of `graftyard-agent`'s bot names it in a row the payload renders (`assignedActors`): its
            // login goes into the render, as `bot_login` does for a command that `names_bot` (F155).
            let added: &[graftyard_types::AccountId] = match &*op {
                IssueOp::Assign { add, .. } => add,
                _ => &[],
            };
            for app in added.iter().filter_map(|a| graftyard_identity::AppId::of_bot(*a)) {
                if !rd.dir.logins.contains_key(&app.bot().0.0)
                    && let Some(l) = bot_login(c, app).await
                {
                    rd.dir.logins.insert(app.bot().0.0, l);
                }
            }
            let op = op.map_blob(|b| Ok::<_, ()>(b.blob())).expect("no blob");
            // A bare name is scoped to the calling App, as in the task API's paths.
            let app = match who.actor {
                Actor::App { app, .. } => Some(app),
                _ => c.token_app.get(),
            };
            let session = session.as_deref().and_then(|s| graftyard_identity::SessionId::parse(s, app));
            commit_issue_in(c, &rd, &who, op, what, session).await
        }
        graphql::Plan::Merge(m) => {
            let req = match graphql::merge_request(&p.field, &m, &r) {
                Ok(req) => req,
                Err(e) => return Ok(Reply::json(200, e)),
            };
            let (req, fork) = match at_fork_tip(c, req, m.expected_head).await {
                Ok(Ok(x)) => x,
                Ok(Err(e)) => return Ok(Reply::json(200, graphql::refused_merge(&p, &e))),
                Err(e) => return Ok(unavailable(&format!("the head repository: {e}"))),
            };
            let (plan, logins) =
                futures_util::future::join(merge_plan(c, &rd.repo, &req, fork.as_ref()), read_logins(c, &rd)).await;
            let plan = match plan {
                Ok(Ok(plan)) => plan,
                Ok(Err(CacheError::Conflict(_))) => {
                    return Ok(Reply::json(200, graphql::refused_merge(&p, &MergeError::Protection(conflict()))));
                }
                Ok(Err(CacheError::Bad(e))) | Err(e) => return Ok(unavailable(&format!("the git cache: {e}"))),
            };
            // After the plan, whose call brought a fork head's commits to the shard's disk.
            let plan = match crate::rules::facts(c, &rd, &req).await {
                Ok(rules) => MergePlan { rules, ..plan },
                Err(e) => return Ok(unavailable(&format!("the merge rules: {e}"))),
            };
            let cmd = MergeCmd::Merge(graphql::merge_command(&m, plan, who.clone()));
            rd.dir.logins = logins;
            commit_merge(c, &rd, cmd, what).await
        }
        graphql::Plan::Enqueue { n, head } => commit_merge(c, &rd, queue(QueueAction::Enqueue { n, head }), what).await,
        graphql::Plan::Dequeue { n } => commit_merge(c, &rd, queue(QueueAction::Dequeue { n }), what).await,
    }
}

/// AM3-WP6's reads for a GraphQL document that lists or assigns actors, and only for one (so every other document reads
/// and renders as before): one that selects `suggestedActors`, sends `replaceActorsForAssignable`, or sends an
/// `agentAssignment`. It reads the install's `Authz` fold (`crate::install_authz`, cached per request), which with the
/// owner's fold `read_repo` already holds is what `assignable_bot` needs, as `Assign`'s `decide` reads both; the logins
/// of the writers `suggestedActors` lists that the tiers do not name; and each `actorLogins` login the tiers do not
/// name, `graftyard-agent[bot]` only as that App's bot account (`run_agent`), as REST's assignment reads them.
async fn agent_reads(c: &Ctx<'_>, rd: &mut Read, gq: &Gql<'_>, q: &str, host: &Host) {
    let roots = gq.roots().unwrap_or_default();
    let input = |f: &str| roots.iter().find(|(n, _)| n == f).and_then(|(_, a)| a.get("input")).cloned();
    let assigns = roots.iter().any(|(_, a)| a.get("input").is_some_and(|i| !i["agentAssignment"].is_null()));
    let replace = input("replaceActorsForAssignable");
    let lists = q.contains("suggestedActors");
    if !(lists || assigns || replace.is_some()) {
        return;
    }
    rd.dir.install = crate::install_authz(c).await;
    let mut want: Vec<String> = Vec::new();
    if lists {
        let r = rd.view(host);
        let users = graftyard_api::gql::assignable_users(&r);
        let missing = users.into_iter().filter(|a| !rd.dir.logins.contains_key(&a.0.0)).collect();
        rd.dir.logins.extend(account_logins(c, &missing, LOGIN_SHARDS_MAX).await);
    }
    for v in replace.iter().flat_map(|i| i["actorLogins"].as_array().cloned().unwrap_or_default()) {
        want.extend(v.as_str().map(str::to_owned));
    }
    for login in want {
        if graftyard_api::view::Directory::by_login(&rd.dir, &login).is_some() {
            continue;
        }
        if login.strip_suffix("[bot]") == Some(graftyard_git::task::AGENT_SLUG) {
            if let Some(app) = crate::run_agent(c).await {
                rd.dir.logins.insert(app.bot().0.0, login);
            }
        } else if let Ok(Some(a)) = crate::account_of(c, &login).await {
            rd.dir.logins.insert(a.0.0, login);
        }
    }
}

/// Whether a repository REST write is one whose token row may come from `rcache` (`Ctx::decided`, `write-identity`):
/// it commits one command on the repository's chain, an issue command or a `Push` with no pack, whose `decide` reads
/// the caller's credential shard first and whose refusal renders 401 "Bad credentials", and it does nothing under the
/// caller's authority before that commit. A merge plans on the git cache shard first, a run's cancel commits on the
/// Actions shard, whose `decide` reads no credential, and the routes `collab`, `repos`, `hooks`, `secrets`, and
/// `activity` serve may answer without a command or render the refusal as another status, so they read fresh.
fn rest_decided(method: &Method, tail: &[&str]) -> bool {
    matches!(
        (method, tail),
        (Method::Post, ["labels"])
            | (Method::Post, ["pulls", _, "comments"])
            | (Method::Post, ["check-runs"])
            | (Method::Post | Method::Put | Method::Delete, ["issues", _, "labels"] | ["issues", _, "labels", _])
            | (Method::Post, ["releases"])
            | (Method::Patch, ["releases", _])
            | (Method::Delete, ["releases", _] | ["releases", "assets", _])
            | (Method::Post, ["statuses", _])
            | (Method::Post, ["issues"])
            | (Method::Post, ["issues", _, "comments"])
            | (Method::Patch | Method::Delete, ["issues", "comments", _])
            | (Method::Put | Method::Delete, ["issues", _, "lock"])
            | (Method::Patch | Method::Delete, ["labels", _])
            | (Method::Post, ["milestones"])
            | (Method::Patch | Method::Delete, ["milestones", _])
            | (Method::Put | Method::Delete, ["branches", .., "protection"])
            | (Method::Post, ["git", "refs"])
            | (Method::Patch, ["git", "refs", ..])
            | (Method::Delete, ["git", "refs", ..])
    )
}

/// Whether a GraphQL request is a mutation whose token row may come from `rcache` (`Ctx::decided`): every root field
/// plans one command on the repository's chain whose `decide` reads the caller's credential shard and whose refusal
/// renders 401 (`refused_field`, `refused_merge_field`), with nothing done first. `mergePullRequest` plans on the git
/// cache shard first, and `createRepository` commits on the owner's `Authz` and renders its refusal 200
/// `UNPROCESSABLE`, so both read fresh, as a query is read-class anyway.
fn graphql_decided(gq: &Gql<'_>) -> bool {
    gq.is_mutation().unwrap_or(false)
        && gq.roots().is_ok_and(|roots| {
            !roots.is_empty()
                && roots.iter().all(|(f, _)| !matches!(f.as_str(), "mergePullRequest" | "createRepository"))
        })
}

/// Whether a REST write plans from no row of the tiers, so it reads the read gate's rows alone (`Rows::Command`): a
/// check run, a commit status, and a label create. Each reply renders on the leader; it needs the metadata tier
/// loaded, as its whole-tier read did, and the login picks for the status's creator. A git data API write
/// (`POST git/{blobs,trees,commits,tags}`, `write_object`) plans and renders from the git cache's answer and the
/// request's own path: read whole, each one streamed a 32 MB dump at 433 MB and answered 503 (F310).
fn rest_command(method: &Method, tail: &[&str]) -> bool {
    matches!(
        (method, tail),
        (Method::Post, ["check-runs"] | ["statuses", _] | ["labels"] | ["git", "blobs" | "trees" | "commits" | "tags"])
    )
}

/// The pull request a REST merge (`PUT pulls/{n}/merge`) names; `None` for every other request.
fn rest_merge(method: &Method, tail: &[&str]) -> Option<MergeOf> {
    match (method, tail) {
        (Method::Put, ["pulls", n, "merge"]) => {
            n.parse().ok().map(|n| MergeOf::Number(graftyard_git::issues::IssueNumber(n)))
        }
        _ => None,
    }
}

/// The reads a REST write made ahead for its `guess` (`crate::merge_guess`), kept only when its own fresh `resolve`
/// answered the same repository, owner, and placement record; a failed `Authz` read is dropped and read again.
fn kept_ahead<T, A, E>(
    found: &Option<std::result::Result<Option<Repo>, String>>,
    guess: Option<&Repo>,
    ahead: Option<(T, std::result::Result<Option<A>, E>)>,
) -> Option<(T, Option<A>)> {
    match (found, guess, ahead) {
        (Some(Ok(Some(r))), Some(g), Some((rows, authz))) if r == g => Some((rows, authz.ok().flatten())),
        _ => None,
    }
}

/// The database id of the pull request a `mergePullRequest` names, when the request is that one mutation.
fn merge_pull_id(gq: &Gql<'_>) -> Option<i64> {
    let roots = gq.roots().ok()?;
    let [(f, a)] = roots.as_slice() else { return None };
    let id = a.get("input")?.get("pullRequestId")?.as_str()?;
    let n = graftyard_api::wire::NodeId::parse(id)?;
    (f == "mergePullRequest" && n.ty == graftyard_api::wire::NodeType::PullRequest && !n.legacy).then(|| n.id())
}

/// A repository's `o/r` from its id: its owner from `RepoOwner` on `Names`, its name from the owner's `Authz` names,
/// and the owner's login from its `AccountLogin` row (F50), else from `logins`.
async fn repo_name(c: &Ctx<'_>, id: i64) -> Option<(String, String, Repo, AuthzFold)> {
    let repo = crate::repo_by_id(c, graftyard_types::RepoId(graftyard_types::DbId(id))).await.ok()?;
    repo_named(c, repo).await
}

/// `repo_name` of a repository already found by id.
pub(crate) async fn repo_named(c: &Ctx<'_>, repo: Repo) -> Option<(String, String, Repo, AuthzFold)> {
    repo_named_why(c, repo).await.ok()
}

/// `repo_named`, naming the read that failed: `acquirejob` logs it (F79).
pub(crate) async fn repo_named_why(
    c: &Ctx<'_>,
    repo: Repo,
) -> std::result::Result<(String, String, Repo, AuthzFold), String> {
    // The owner's login and `Authz` at once: each needs only the owner and its record.
    let owner = std::iter::once(repo.owner).collect();
    let (mut known, a) = futures_util::future::join(
        account_logins(c, &owner, LOGIN_SHARDS_MAX),
        crate::authz_read(c, repo.owner, &repo.record),
    )
    .await;
    let login = known
        .remove(&repo.owner.0.0)
        .or_else(|| logins(c).remove(&repo.owner.0.0))
        .ok_or("the owner's login did not answer")?;
    let a = a.map_err(|e| format!("the owner's Authz: {e}"))?.ok_or("the owner has no Authz")?;
    let name = a.id_name(repo.id).ok_or("the owner's Authz names no such repository")?.as_str().to_owned();
    Ok((login, name, repo, a))
}

/// The most `account_shard` groups one request reads for logins [guess]. An account past it renders as `ghost`, as an
/// account with no row does.
const LOGIN_SHARDS_MAX: usize = graftyard_api::narrow::LOGIN_SHARDS_MAX;

/// The logins of `accounts`, from each one's `AccountLogin` row (F50): one read-class `fresh` read per distinct
/// `account_shard`, at most `shards` of them, all at once. A shard that fails to answer, or whose members predate the
/// row, names none of its accounts, which then render as `ghost`.
pub(crate) async fn account_logins(
    c: &Ctx<'_>,
    accounts: &std::collections::BTreeSet<graftyard_types::AccountId>,
    shards: usize,
) -> std::collections::BTreeMap<i64, String> {
    // A read-class request may use a login up to `READ_CACHE` old (`crate::rcache`); an account with no login row
    // is read again.
    let at = crate::now();
    let mut out = std::collections::BTreeMap::new();
    let mut by_shard: std::collections::BTreeMap<_, Vec<i64>> = Default::default();
    // An App's bot account (`AppId::bot`, a status's creator) has no login row: its login is `{slug}[bot]`.
    let bots = accounts.iter().filter_map(|a| graftyard_identity::AppId::of_bot(*a));
    for (id, l) in
        futures_util::future::join_all(bots.map(|app| async move { (app.bot().0.0, bot_login(c, app).await) })).await
    {
        out.extend(l.map(|l| (id, l)));
    }
    for a in accounts.iter().filter(|a| graftyard_identity::AppId::of_bot(**a).is_none()) {
        match crate::rcache::get(&crate::rcache::ACCOUNT_LOGINS, &a.0.0, at, c.read_class.get()) {
            Some(l) => {
                out.insert(a.0.0, l);
            }
            None => by_shard.entry(graftyard_identity::account_shard(*a)).or_default().push(a.0.0),
        }
    }
    let reads = by_shard.into_iter().take(shards).map(|(shard, ids)| async move {
        crate::system_read(c, ChainId::Names(shard), json!({ "accountLogins": ids })).await
    });
    for v in futures_util::future::join_all(reads).await.into_iter().flatten() {
        for (id, l) in v["accountLogins"].as_object().into_iter().flatten() {
            if let (Ok(id), Some(l)) = (id.parse(), l.as_str()) {
                crate::rcache::put(&crate::rcache::ACCOUNT_LOGINS, id, at, l.to_owned());
                out.insert(id, l.to_owned());
            }
        }
    }
    out
}

/// An App's bot login, `{slug}[bot]`, from its record (`crate::ident::app_record`); `github-actions[bot]` for the
/// install's Actions App, which has no record. `None` when the record could not be read (`decisions/DECISIONS.md`,
/// "`app-bot`").
pub(crate) async fn bot_login(c: &Ctx<'_>, app: graftyard_identity::AppId) -> Option<String> {
    if app == graftyard_identity::stateless::ACTIONS_APP {
        return Some("github-actions[bot]".into());
    }
    let (_, rec) = crate::ident::app_record(c, app).await.ok()??;
    Some(format!("{}[bot]", rec.slug.as_str()))
}

/// Test installs' logins by account id, from `LOGINS` (`{"<id>": "<login>"}`), for accounts whose `AccountLogin` row
/// was never written: every account an install seeded before F50's row existed. A product edge has none.
fn logins(c: &Ctx<'_>) -> std::collections::BTreeMap<i64, String> {
    #[cfg(feature = "test-faults")]
    let v: Value = c.env.var("LOGINS").ok().and_then(|v| serde_json::from_str(&v.to_string()).ok()).unwrap_or_default();
    #[cfg(not(feature = "test-faults"))]
    let v = {
        let _ = c;
        Value::Null
    };
    v.as_object().into_iter().flatten().filter_map(|(k, l)| Some((k.parse().ok()?, l.as_str()?.to_owned()))).collect()
}

// ---- REST ----

async fn rest_repo(c: &Ctx<'_>, req: &mut Request, host: &Host, p: &str, query: &str) -> Result<Reply> {
    let Some((at, segs)) = graftyard_wire::repo_path(p) else { return Ok(Reply::not_found()) };
    let tail = segs.as_slice();
    let method = req.method();
    // A `GET` is read-class (`Ctx::read_class`). Any request reads its token and `o/r` at once, as `timed` stages:
    // neither needs the other. A write used to resolve after its token, untimed (`merge-p99`).
    c.read_class.set(method == Method::Get);
    c.write.set(method != Method::Get);
    // A REST issue create is a route only once 32.29 is enabled (`bf77-routes`); until then it reads fresh, as before.
    let routes_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_ROUTES);
    // F20's assignment routes are served only once 32.30 is enabled; until then they answer as before (404).
    let assign_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_ASSIGN);
    // F137's REST issue comment is served only once 32.32 is enabled; until then it answers as before (404).
    let comment_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_ISSUE_COMMENT);
    let comment_route = matches!(tail, ["issues", _, "comments"]);
    // F137's REST edits (a comment edit, a lock change, a multi-field issue edit) are served only once 32.35 is
    // enabled; until then they answer as before (404).
    let writes_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_ISSUE_EDIT);
    // F137's label update is served only once 32.36 is enabled; until then it answers as before (404).
    let label_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_LABEL_UPDATE);
    // Milestones are served only once 32.37 is enabled, reads included, so no client reads a list it cannot write;
    // until then every milestone route answers as before (404), and an issue body's `milestone` is ignored.
    let milestones_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_MILESTONES);
    let writes_route =
        matches!((&method, tail), (Method::Patch, ["issues", "comments", _]) | (_, ["issues", _, "lock"]));
    c.decided.set(
        rest_decided(&method, tail)
            && (routes_on || tail != ["issues"])
            && (comment_on || !comment_route)
            && (writes_on || !writes_route)
            && (label_on || !matches!((&method, tail), (Method::Patch, ["labels", _])))
            && (milestones_on || tail.first() != Some(&"milestones")),
    );
    let merge_of = rest_merge(&method, tail);
    c.leader_reads.set(merge_of.is_some());
    // A REST merge reads its rows and the owner's `Authz`, both fresh, for the repository it guesses the name names
    // (`crate::merge_guess`), while its own fresh `resolve` runs on the same guess; it keeps them only if that
    // `resolve` names the same repository and record, and reads again otherwise. Serial, the resolve was a REST
    // merge's third stage at 500 agents, p50 452 and p99 861 ms (`merge-p99`); with no guess, 15 of 332 merges paid a
    // front median of 530 ms against 121 (`merge-front`).
    let (guess, link) = match (&at, merge_of) {
        (graftyard_wire::RepoPath::Name { owner, name }, Some(of)) => {
            let (g, link) = crate::merge_guess(c, owner, name).await;
            (g.map(|g| (g, of)), link)
        }
        _ => (None, None),
    };
    let find = async {
        match &at {
            graftyard_wire::RepoPath::Name { owner, name } => {
                Some(crate::resolve_on(c, owner, name, guess.as_ref().map(|(g, _)| g)).await)
            }
            graftyard_wire::RepoPath::Id(_) => None,
        }
    };
    let ahead = async {
        let (g, of) = guess.as_ref()?;
        let rows = timed(c, "tier_ahead", tier_rows(c, g, Some(*of)));
        let authz = timed(c, "authz_ahead", crate::authz_read_as(c, g.owner, &g.record, false));
        Some(futures_util::future::join(rows, authz).await)
    };
    let (who, found, ahead) =
        futures_util::future::join3(timed(c, "auth", authenticate(c, req)), timed(c, "resolve", find), ahead).await;
    let who = who?;
    let found = found.transpose()?;
    if let (Some(u), Some(Ok(Some(r)))) = (link, &found)
        && guess.as_ref().map(|(g, _)| g) != Some(r)
    {
        c.ctx.wait_until(crate::colo::put_link(u, r.clone()));
    }
    // A credential the edge refuses (revoked, lapsed, unknown) is 401, as on GitHub, not an anonymous caller whom the
    // read gate would answer 404 on a private repository.
    if who.is_none() && crate::token_of(req)?.is_some() {
        return Ok(crate::refused(c));
    }
    let ahead = kept_ahead(&found, guess.as_ref().map(|(g, _)| g), ahead)
        .map(|(rows, authz)| (guess.as_ref().expect("kept only with a guess").1, rows, authz));
    let agent_accept = req.headers().get("accept")?;
    // A `GET` that `graftyard_api::narrow::rest_get` serves reads only the rows its reply renders.
    if method == Method::Get
        && graftyard_api::narrow::rest_serves(tail)
        && let Some(r) =
            rest_narrow(c, &at, found.clone(), tail, p, query, who.as_ref(), agent_accept.as_deref(), host).await?
    {
        return Ok(r);
    }
    // A merge reads only the rows it plans from (`TierRows::merge_rows`), as `mergePullRequest` does: read whole,
    // each one parsed a 1 MB dump at journey 9, and REST merges ran 1.2 to 4.4 s at 500 agents (LM-1 round 7).
    // A write whose plan reads no row reads the read gate's rows alone (`command-rows`).
    let command = rest_command(&method, tail);
    // F264's REST pull request create, served only once 32.52 is enabled (404 before, as it was).
    let pulls_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_PULL_CREATE);
    // F107: a served write whose plan reads a few rows of the fold reads only those (`Rows::Write`): its body is read
    // first, since the member plans it. Under the agent media type the reply's trust view reads rows the plan does not
    // (`trust::layer`), so that write reads the whole tiers as before.
    let write = graftyard_api::narrow::rest_write_serves(method.as_ref(), tail)
        && (routes_on || tail != ["issues"])
        && (comment_on || !comment_route)
        && (pulls_on || tail != ["pulls"])
        && !graftyard_api::trust::opted_in(agent_accept.as_deref());
    let mut write_body = match write {
        true => Some(serde_json::from_slice::<Value>(&req.bytes().await?).unwrap_or(Value::Null)),
        false => None,
    };
    let rows = || match (merge_of, &write_body) {
        (Some(of), _) => Rows::Merge(of, None),
        (None, _) if command => Rows::Command(CommandSpec { loaded: true, ..CommandSpec::default() }),
        (None, Some(b)) => Rows::Write(graftyard_api::narrow::Write::Rest {
            method: method.to_string(),
            tail: tail.iter().map(|s| (*s).to_owned()).collect(),
            body: b.clone(),
        }),
        (None, None) => Rows::All,
    };
    let rd = match (at, found) {
        (graftyard_wire::RepoPath::Name { owner, name }, Some(Ok(Some(repo)))) if ahead.is_some() => {
            let (of, v, authz) = ahead.expect("checked");
            read_repo(c, repo, owner, name, who.as_ref(), authz, Rows::Merge(of, Some(v)), Gate::Readers).await?
        }
        (graftyard_wire::RepoPath::Name { owner, name }, Some(found)) => {
            read_found(c, found, owner, name, who.as_ref(), rows()).await?
        }
        (graftyard_wire::RepoPath::Name { .. }, None) => unreachable!("a name is resolved beside the token"),
        (graftyard_wire::RepoPath::Id(id), _) => match repo_name(c, id).await {
            Some((owner, name, repo, a)) => {
                read_repo(c, repo, &owner, &name, who.as_ref(), Some(a), rows(), Gate::Readers).await?
            }
            None => return Ok(Reply::not_found()),
        },
    };
    let mut rd = match rd {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    // A `github_pat_` reads only inside its scope (BF-31); every write's leader checks it again.
    let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
    if let Some(r) = crate::usertok::reaches(c, &access) {
        return Ok(r);
    }
    if let Some(r) = crate::collab::repo_route(c, req, &rd, who.as_ref(), tail).await? {
        return Ok(r);
    }
    if let Some(r) = crate::repos::repo_route(c, req, &rd, who.as_ref(), tail, rd.index, host).await? {
        return Ok(r);
    }
    if let Some(r) = crate::forks::repo_route(c, req, &rd, who.as_ref(), tail).await? {
        return Ok(r);
    }
    if let Some(r) = crate::hooks::repo_route(c, req, &rd, who.as_ref(), tail, host).await? {
        return Ok(r);
    }
    if let Some(r) = crate::secrets::repo_route(c, req, &rd, who.as_ref(), tail).await? {
        return Ok(r);
    }
    if let Some(r) = crate::actions::sub::repo_route(c, req, &rd, who.as_ref(), tail).await? {
        return Ok(r);
    }
    if let Some(r) = crate::artifacts::repo_route(c, &rd, who.as_ref(), &method, tail, query, host).await? {
        return Ok(r);
    }
    if let Some(r) = crate::activity::repo_route(c, req, &rd, who.as_ref(), tail, query, host).await? {
        return Ok(r);
    }
    // The trust view (AM1-WP5): a reply changes only under `AGENT_MEDIA_TYPE`, and only then does the edge read the
    // install's `AgentApp` rows for `is_agent`.
    if graftyard_api::trust::opted_in(agent_accept.as_deref()) {
        rd.dir.install = crate::install_authz(c).await;
    }
    // A REST issue create's body, read before the view borrows `rd`: an assignee login the tiers do not name is read
    // into the directory, so the plan resolves it and the leader renders it.
    let issue_body = if routes_on && method == Method::Post && tail == ["issues"] {
        let b = held_body(req, &mut write_body).await?;
        for login in rest::issue_create_logins(&b) {
            if graftyard_api::view::Directory::by_login(&rd.dir, &login).is_none()
                && let Ok(Some(a)) = crate::account_of(c, &login).await
            {
                rd.dir.logins.insert(a.0.0, login);
            }
        }
        Some(b)
    } else {
        None
    };
    // F264's REST pull request create, served only once 32.52 is enabled (404 before, as it was): its body, read before
    // the view borrows `rd`. A `head` of `owner:branch` naming another owner is a fork's head, read for the plan as
    // GraphQL's `createPullRequest` reads one (`fork_head_tip`), once forks are enabled.
    let pull_body = if pulls_on && method == Method::Post && tail == ["pulls"] {
        let b = held_body(req, &mut write_body).await?;
        if let Some(w) = &who
            && crate::forks::on(c)
            && let Some(owner) = rest::pull_create_head_owner(&b).filter(|o| !o.eq_ignore_ascii_case(&rd.at.owner))
            && let Some((_, branch)) = b["head"].as_str().and_then(|h| h.split_once(':'))
        {
            let h = graphql::ForkHead::Owner { owner: owner.to_owned(), branch: branch.to_owned() };
            match fork_head_tip(c, w, h, rd.repo.id, &rd.at.name).await? {
                // The head's repository crosses with the render, so the leader's 201 names it (F273).
                Ok(Some((found, org))) => {
                    rd.dir.repos.borrow_mut().push((found.0.clone(), org));
                    rd.dir.heads.push(found);
                }
                Ok(None) => {}
                Err(DetachedHead) => {
                    return Ok(Reply::error(422, DETACHED_HEAD, "rest/pulls/pulls#create-a-pull-request"));
                }
            }
        }
        Some(b)
    } else {
        None
    };
    // An assignment's body, read before the view borrows `rd`: a login the tiers do not name is read into the
    // directory, so the plan resolves it and the leader renders it; a bot login (`{slug}[bot]`) resolves only to
    // `graftyard-agent`'s bot account, which `decide` checks is installed.
    // F141's single-field issue edit is served only once 32.33 is enabled, whose members may pause the issue's tasks in
    // the edit's own entry; until then a title or body `PATCH` answers as before (404).
    let edit_on = c.cfg.enabled.contains(&graftyard_git::issue_ops::call::REPO_FORMAT_HOST_PAUSE);
    let assign_body = match (assign_on, &method, tail) {
        (true, Method::Post | Method::Delete, ["issues", _, "assignees"]) | (_, Method::Patch, ["issues", _])
            if assign_on || edit_on || writes_on || milestones_on =>
        {
            let b = serde_json::from_slice::<Value>(&req.bytes().await?).unwrap_or(Value::Null);
            for login in rest::assignee_logins(&b) {
                if graftyard_api::view::Directory::by_login(&rd.dir, &login).is_some() {
                    continue;
                }
                if login.strip_suffix("[bot]") == Some(graftyard_git::task::AGENT_SLUG) {
                    if let Some(app) = crate::run_agent(c).await {
                        rd.dir.logins.insert(app.bot().0.0, login);
                    }
                } else if let Ok(Some(a)) = crate::account_of(c, &login).await {
                    rd.dir.logins.insert(a.0.0, login);
                }
            }
            Some(b)
        }
        _ => None,
    };
    let r = rd.view(host);
    let need = |w: &Option<Principal>| -> std::result::Result<Principal, Reply> {
        w.clone().ok_or_else(|| Reply::error(401, "Requires authentication", "rest"))
    };
    let body = |b: Vec<u8>| serde_json::from_slice::<Value>(&b).unwrap_or(Value::Null);
    let id = |s: &str| s.parse::<i64>().ok();
    let reply = match (method, tail) {
        (Method::Get, ["commits", reference, "statuses"]) => {
            rest::list_commit_statuses(&r, reference, graftyard_wire::Page::parse(query))
        }
        (Method::Get, ["issues"]) => rest::list_issues(&r, query),
        (Method::Get, ["pulls"]) => rest::list_pulls(&r, query),
        (Method::Get, ["actions", "jobs", job, "logs"]) => crate::actions::job_log(c, &rd, job).await?,
        (Method::Get, ["actions", "runs", _] | ["actions", "runs", _, "jobs"] | ["actions", "jobs", _]) => {
            crate::actions::rest_read(c, &rd, &r, &tail[1..]).await?
        }
        // LF-4's trust resources over REST (F61): each read renders the pinned GHES 3.22 shape from the fold, and a
        // commit from the git cache shard.
        // A writer's or an App's poll asks the shard for the test merge its `mergeable` lacks, as GraphQL's single-PR
        // read does (`ask_merges`); anyone else's is counted as a list's. `mergeable` stays null until the merge is recorded.
        (Method::Get, ["pulls", n]) => {
            let (mut reply, mut asks) = rest::get_pull_asks(&r, n);
            if crate::ui::read_compares(c, &rd).await {
                (reply, asks) = rest::get_pull_asks(&r, n);
            }
            ask_merges(c, &rd.repo, asks, merge_computes(&rd, who.as_ref()));
            reply
        }
        // F137: the repository-wide tails first, which `issues/{n}` would otherwise take.
        (Method::Get, ["issues", "comments"]) => rest::list_repo_issue_comments(&r, query),
        (Method::Get, ["issues", "events"]) => rest::list_repo_issue_events(&r, query),
        (Method::Get, ["issues", "comments", id]) => rest::get_issue_comment(&r, id),
        (Method::Get, ["issues", "events", id]) => rest::get_issue_event(&r, id),
        (Method::Get, ["issues", n]) => rest::get_issue(&r, n),
        (Method::Get, ["issues", n, "comments"]) => rest::list_issue_comments(&r, n, query),
        (Method::Get, ["issues", n, "labels"]) => rest::list_issue_labels(&r, n, query),
        (Method::Get, ["issues", n, "events"]) => rest::list_issue_events(&r, n, query),
        (Method::Get, ["issues", n, "timeline"]) => rest::list_timeline(&r, n, query),
        // The pull request's diff from the merge base, as the web app's `pulls/{n}/files` reads it from the git cache.
        (Method::Get, ["pulls", n, "files"]) => match graftyard_api::ui::pull_shas(&r, n) {
            Some((base, head)) => {
                match crate::ui::shard_json(c, &rd, "diff", &[("base", base.hex()), ("head", head.hex())]).await {
                    Ok(x) => graftyard_api::ui::rest_files(&r, n, head, &x, query),
                    Err(x) => x,
                }
            }
            None => Reply::not_found(),
        },
        (Method::Get, ["pulls", n, "reviews"]) => rest::list_reviews(&r, n, query),
        (Method::Get, ["pulls", n, "comments"]) => rest::list_review_comments(&r, n, query),
        (Method::Get, ["commits", reference, "check-runs"]) => rest::list_check_runs_for_ref(&r, reference, query),
        (Method::Get, ["check-runs", id]) => rest::get_check_run(&r, id),
        (Method::Get, ["check-runs", id, "annotations"]) => rest::list_check_run_annotations(&r, id, query),
        // The web app's chrome reads (`decisions/OPEN-QUESTIONS.md`, F61).
        (Method::Get, ["branches"]) => rest::list_branches(&r, query),
        (Method::Get, ["tags"]) => match peeled_tags(c, &rd, &r).await {
            Ok(peeled) => rest::list_tags(&r, query, &peeled),
            Err(e) => unavailable(&format!("the git cache: {e}")),
        },
        (Method::Get, ["labels"]) => rest::list_labels(&r, query),
        (Method::Get, ["milestones"]) if milestones_on => rest::list_milestones(&r, query),
        (Method::Get, ["milestones", n]) if milestones_on => rest::get_milestone(&r, n),
        (Method::Get, ["milestones", n, "labels"]) if milestones_on => rest::milestone_labels(&r, n, query),
        (Method::Get, ["commits", reference, "check-suites"]) => match rest::resolve(&r, reference) {
            Some(sha) => match commit_object(c, &rd.repo, sha).await {
                Ok(Some(raw)) => rest::list_check_suites_for_ref(&r, sha, &raw, query),
                Ok(None) => rest::commit_not_found(reference),
                Err(e) => unavailable(&format!("the git cache: {e}")),
            },
            None => rest::commit_not_found(reference),
        },
        (Method::Get, [on @ .., "reactions"]) => rest::list_reactions(&r, on, query),
        (Method::Get, ["commits", reference]) => match rest::resolve(&r, reference) {
            Some(sha) => match commit_object(c, &rd.repo, sha).await {
                Ok(Some(raw)) => rest::get_commit(&r, sha, &raw),
                Ok(None) => rest::commit_not_found(reference),
                Err(e) => unavailable(&format!("the git cache: {e}")),
            },
            None => rest::commit_not_found(reference),
        },
        (Method::Post, ["labels"]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_create_label(&body(req.bytes().await?)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::LabelCreated).await?,
                Err(x) => x,
            }
        }
        // Milestones (32.37): a create, an update and a delete, served only once `FormatsEnable` enabled it.
        (Method::Post, ["milestones"]) if milestones_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_create_milestone(&body(req.bytes().await?)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::MilestoneSaved { created: true }).await?,
                Err(x) => x,
            }
        }
        (Method::Patch, ["milestones", n]) if milestones_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_update_milestone(&r, n, &body(req.bytes().await?)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::MilestoneSaved { created: false }).await?,
                Err(x) => x,
            }
        }
        (Method::Delete, ["milestones", n]) if milestones_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_delete_milestone(&r, n) {
                Ok(op) => commit_deleted(c, &rd, &who, to_wire(op), rest::MILESTONE_DELETE_DOC).await?,
                Err(x) => x,
            }
        }
        // F137: one label by name. The read and the delete need no format; the update is 32.36's, served only once
        // `FormatsEnable` enabled it, and answers as before (404) until then.
        (Method::Get, ["labels", name]) => rest::get_label(&r, name),
        (Method::Delete, ["labels", name]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_delete_label(&r, name) {
                Ok(op) => commit_deleted(c, &rd, &who, to_wire(op), rest::LABEL_DELETE_DOC).await?,
                Err(x) => x,
            }
        }
        (Method::Patch, ["labels", name]) if label_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_update_label(&r, name, &body(req.bytes().await?)) {
                Ok(op) => {
                    let what = match &op {
                        IssueOp::DefineLabel { id: Some(id), .. } => What::LabelUpdated { id: id.0.0 },
                        _ => What::LabelCreated,
                    };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        (Method::Post, ["pulls", n, "comments"]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_create_review_comment(&r, n, &body(req.bytes().await?)) {
                Ok(op) => {
                    commit_issue(c, &rd, &who, to_wire(op), What::ReviewCommentCreated { n: n.parse().unwrap_or(0) })
                        .await?
                }
                Err(x) => x,
            }
        }
        // F137: GHES's REST issue comment, `addComment`'s `Comment`, on an issue or a pull request's conversation.
        // Served only once `FormatsEnable` enabled 32.32, whose members render its 201; until then it is 404, as before.
        (Method::Post, ["issues", n, "comments"]) if comment_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_create_issue_comment(&r, n, &held_body(req, &mut write_body).await?) {
                Ok(op) => {
                    let what = What::IssueCommentCreated { n: n.parse().unwrap_or(0) };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        (Method::Post, ["check-runs"]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let Actor::App { app, .. } = who.actor else {
                return Ok(Reply::error(
                    403,
                    "You must authenticate via a GitHub App.",
                    "rest/checks/runs#create-a-check-run",
                ));
            };
            // `decide` gives the run its id from the repository's `IdBlock` cursor (format 32.18).
            let now = Timestamp(js_sys::Date::now() as u64);
            match rest::plan_create_check_run(&body(req.bytes().await?), app, now) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::CheckRunCreated { id: 0 }).await?,
                Err(x) => x,
            }
        }
        // F20: `issues/{n}/assignees` add and remove, and an issue `PATCH` that sets only `assignees`.
        (m @ (Method::Post | Method::Delete | Method::Patch), ["issues", n] | ["issues", n, "assignees"])
            if assign_on
                && assign_body.is_some()
                && let Some(plan) = rest::plan_issue_assignees(
                    &r,
                    match m {
                        Method::Post => "POST",
                        Method::Delete => "DELETE",
                        _ => "PATCH",
                    },
                    n,
                    assign_body.as_ref().unwrap_or(&Value::Null),
                ) =>
        {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match plan {
                Ok(op) => {
                    let what = What::IssueAssigned { n: n.parse().unwrap_or(0), created: m == Method::Post };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        // F141 and F137: an issue `PATCH`. A body naming exactly one of `title` and `body` is one `Change` (32.33, which
        // may pause the issue's tasks in the same entry), with the assignment route's 200. Any other body, once 32.35 is
        // enabled, is one `Edit` that commits whole or not at all, with `What::IssueUpdated`'s; an assignees-only body
        // is F20's arm above. Until its format is enabled, each shape answers as before (404).
        // Once 32.37 is enabled, a body that names `milestone` is one 32.37 command: the rest of the body as it plans
        // alone, with the milestone set in the same command.
        (Method::Patch, ["issues", n])
            if let Some(plan) = {
                let b = assign_body.as_ref().unwrap_or(&Value::Null);
                match rest::split_milestone(&r, b) {
                    Ok((rest, Some(m))) if milestones_on => {
                        Some(rest::plan_issue_update(&r, n, &rest).map(|op| rest::with_milestone(op, m)))
                    }
                    Err(x) if milestones_on => Some(Err(x)),
                    _ => match rest::plan_issue_edit(&r, n, b) {
                        Some(plan) => edit_on.then_some(plan),
                        None => writes_on.then(|| rest::plan_issue_update(&r, n, b)),
                    },
                }
            } =>
        {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match plan {
                Ok(op) => {
                    let n = n.parse().unwrap_or(0);
                    // A `Change` keeps the single-field route's render, which every 32.33 member has.
                    let what = match op {
                        IssueOp::Edit { .. } | IssueOp::EditWithMilestone { .. } | IssueOp::SetMilestone { .. } => {
                            What::IssueUpdated { n }
                        }
                        _ => What::IssueAssigned { n, created: false },
                    };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        // F137: a REST comment edit (200 `issue-comment`) and a lock change (204), each in 32.35, served only once it is
        // enabled; a comment delete commits the existing `DeleteComment` in its own format, and answers 204.
        (Method::Patch, ["issues", "comments", cid]) if writes_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_edit_issue_comment(&r, cid, &body(req.bytes().await?)) {
                Ok(op) => {
                    let what = What::IssueCommentUpdated { id: id(cid).unwrap_or(0) };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        (Method::Delete, ["issues", "comments", cid]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_delete_issue_comment(&r, cid) {
                Ok(op) => commit_deleted(c, &rd, &who, to_wire(op), rest::ISSUE_COMMENT_DELETE_DOC).await?,
                Err(x) => x,
            }
        }
        (m @ (Method::Put | Method::Delete), ["issues", n, "lock"]) if writes_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let lock = m == Method::Put;
            let b = if lock { body(req.bytes().await?) } else { Value::Null };
            match rest::plan_issue_lock(&r, n, lock, &b) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::IssueLocked).await?,
                Err(x) => x,
            }
        }
        // B0-36's labels write: `issues/{n}/labels`, add, replace, remove all, and remove one.
        (m @ (Method::Post | Method::Put | Method::Delete), ["issues", n, "labels", rest @ ..]) if rest.len() <= 1 => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let m = match m {
                Method::Post => "POST",
                Method::Put => "PUT",
                _ => "DELETE",
            };
            let name = rest.first().copied();
            let b = if m == "DELETE" { Value::Null } else { held_body(req, &mut write_body).await? };
            match rest::plan_issue_labels(&r, m, n, name, &b) {
                Ok(op) => {
                    let what = What::IssueLabels { n: n.parse().unwrap_or(0), empty: m == "DELETE" && name.is_none() };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        (Method::Get | Method::Head, ["releases", "tags", tag]) => release::get_by_tag(&r, tag),
        (Method::Get, ["releases", n]) if id(n).is_some() => release::get(&r, id(n).unwrap_or(0)),
        (Method::Get, ["releases", "assets", n]) => {
            let accept = req.headers().get("accept")?;
            match release::get_asset(&r, id(n).unwrap_or(0), accept.as_deref()) {
                release::AssetGet::Reply(x) => x,
                release::AssetGet::Bytes(row) => {
                    let raw = buckets(c, &rd.repo)?;
                    let refs: Vec<(SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
                    let store = BlobStore { sites: c.sites, buckets: &refs, copies: Copies::of(&rd.repo.record) };
                    match store.read(rd.repo.id, &row.rec.blob).await {
                        Ok(Some(f)) => release::asset_bytes(&row, f.bytes),
                        Ok(None) => Reply::not_found(),
                        Err(e) => unavailable(&e.0),
                    }
                }
            }
        }
        (Method::Get, [kind @ ("tarball" | "zipball"), reference]) => {
            let f = if *kind == "tarball" { ArchiveFormat::TarGz } else { ArchiveFormat::Zip };
            release::archive_redirect(&r, f, reference)
        }
        (Method::Post, ["releases"]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match release::plan_create(&r, &held_body(req, &mut write_body).await?) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::ReleaseCreated).await?,
                Err(x) => x,
            }
        }
        (Method::Patch, ["releases", n]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match release::plan_update(&r, id(n).unwrap_or(0), &body(req.bytes().await?)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::ReleaseUpdated).await?,
                Err(x) => x,
            }
        }
        (Method::Delete, ["releases", "assets", n]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match release::plan_delete_asset(&r, id(n).unwrap_or(0)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::Deleted).await?,
                Err(x) => x,
            }
        }
        (Method::Delete, ["releases", n]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match release::plan_delete(&r, id(n).unwrap_or(0)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::Deleted).await?,
                Err(x) => x,
            }
        }
        (Method::Post, ["statuses", sha]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            // An installation token's status (a `GITHUB_TOKEN` with `statuses: write`) is its App's bot account's
            // (`AppId::bot`); `decide` checks the App's `statuses` permission (`decisions/DECISIONS.md`, "`app-bot`").
            // Until `FormatsEnable` enabled 32.29 it answers 401 as before.
            let me = match who.actor {
                Actor::User(u) => u.0,
                Actor::App { app, .. } if routes_on => app.bot(),
                _ => return Ok(Reply::error(401, "Requires authentication", "rest")),
            };
            let id = graftyard_types::DbId(js_sys::Date::now() as i64);
            match rest::plan_create_status(sha, &body(req.bytes().await?), me, id) {
                Ok(op) => {
                    let IssueOp::RecordStatus(st) = &op else { unreachable!("a status") };
                    let what = What::StatusCreated { sha: st.sha, id: id.0 };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        // GHES's REST issue create (`bf77-routes`): GraphQL `createIssue`'s `OpenIssue` and `decide`, which needs
        // `issues: write` of an installation token.
        // It is served only once `FormatsEnable` enabled 32.29, whose members render its 201 (even for a command a
        // task claim puts in 32.12); until then it is 404, as before.
        (Method::Post, ["issues"]) if routes_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            // Once 32.37 is enabled (`HostedDir::milestones`), a `milestone` is set in the create's own command.
            match rest::plan_issue_create(&r, issue_body.as_ref().unwrap_or(&Value::Null)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::IssueCreated).await?,
                Err(x) => x,
            }
        }
        // GHES's REST pull request create (F264): GraphQL `createPullRequest`'s `OpenPr` and `decide`, rendered as the
        // pinned `pull-request` with `Location` by a member that reads 32.52.
        (Method::Post, ["pulls"]) if pulls_on => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_create_pull(&r, pull_body.as_ref().unwrap_or(&Value::Null)) {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::PullCreated).await?,
                Err(x) => x,
            }
        }
        (Method::Post, ["actions", "runs", run, "cancel"]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            crate::actions::cancel_run(c, &rd, &who, run).await?
        }
        // `rest:branches` (BF-56's rule): admin only, as on GHES; the leader checks again in `SetRule`'s `decide`.
        (method @ (Method::Get | Method::Put | Method::Delete), ["branches", branch @ .., "protection"])
            if !branch.is_empty() =>
        {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
            let folds: Vec<&dyn graftyard_identity::AuthzRead> =
                rd.dir.authz.iter().map(|a| a as &dyn graftyard_identity::AuthzRead).collect();
            if graftyard_identity::permission(&who, &folds, &access) != Some(graftyard_identity::RepoPermission::Admin)
            {
                return Ok(Reply::error(404, "Not Found", graftyard_api::protection::DOC));
            }
            let branch = branch.join("/");
            let what = What::Protection { branch: branch.clone(), signatures: None };
            let plan = match method {
                Method::Get => Err(graftyard_api::protection::get(&r, &branch)),
                Method::Put => graftyard_api::protection::plan_put(&r, &branch, &body(req.bytes().await?)),
                _ => graftyard_api::protection::plan_delete(&r, &branch),
            };
            match plan {
                Ok(op) => commit_issue(c, &rd, &who, to_wire(op), what).await?,
                Err(x) => x,
            }
        }
        // `required_signatures` (M7-WP11's signature rule), once `REPO_FORMAT_RULES` is enabled, so a client that does
        // not opt in gets the 404 it got before: admin only, as the protection route; a `POST` or `DELETE` commits the
        // branch's rule with only `signatures` changed.
        (
            method @ (Method::Get | Method::Post | Method::Delete),
            ["branches", branch @ .., "protection", "required_signatures"],
        ) if !branch.is_empty() && c.cfg.enabled.contains(&graftyard_git::merge::REPO_FORMAT_RULES) => {
            use graftyard_api::protection as p;
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
            let folds: Vec<&dyn graftyard_identity::AuthzRead> =
                rd.dir.authz.iter().map(|a| a as &dyn graftyard_identity::AuthzRead).collect();
            if graftyard_identity::permission(&who, &folds, &access) != Some(graftyard_identity::RepoPermission::Admin)
            {
                return Ok(Reply::error(404, "Not Found", p::DOC_SIGNATURES));
            }
            let branch = branch.join("/");
            let on = method == Method::Post;
            let plan = match method {
                Method::Get => Err(p::get_signatures(&r, &branch)),
                _ => p::plan_signatures(&r, &branch, on),
            };
            match plan {
                Ok(op) => {
                    let what = What::Protection { branch, signatures: Some(on) };
                    commit_issue(c, &rd, &who, to_wire(op), what).await?
                }
                Err(x) => x,
            }
        }
        (Method::Put, ["pulls", n, "merge"]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let (n, req, sha) = match rest::plan_rest_merge(&r, n, &body(req.bytes().await?)) {
                Ok(x) => x,
                Err(x) => return Ok(x),
            };
            let (req, fork) = match at_fork_tip(c, req, sha).await {
                Ok(Ok(x)) => x,
                Ok(Err(e)) => return Ok(rest::refused_merge(&e)),
                Err(e) => return Ok(unavailable(&format!("the head repository: {e}"))),
            };
            match merge_plan(c, &rd.repo, &req, fork.as_ref()).await {
                Ok(Ok(plan)) => match crate::rules::facts(c, &rd, &req).await {
                    Ok(rules) => {
                        let plan = MergePlan { rules, ..plan };
                        let m = graftyard_git::merge::Merge { n, plan, expected_head: sha, actor: who.clone() };
                        commit_merge(c, &rd, MergeCmd::Merge(m), What::RestMerge).await?
                    }
                    Err(e) => unavailable(&format!("the merge rules: {e}")),
                },
                Ok(Err(CacheError::Conflict(_))) => {
                    Reply::error(405, "Pull Request is not mergeable", "rest/pulls/pulls#merge-a-pull-request")
                }
                Ok(Err(CacheError::Bad(e))) | Err(e) => unavailable(&format!("the git cache: {e}")),
            }
        }
        // AM1: `POST /git/refs` and `PATCH /git/refs/{ref}`, served in `crate::agents` so an agent's write carries
        // `validate`'s outputs on an empty pack and a lease check sees its `changed` paths.
        (Method::Post, ["git", "refs"]) | (Method::Patch, ["git", "refs", ..]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            let reference = match tail {
                [_, _, rest @ ..] if !rest.is_empty() => Some(rest.join("/")),
                _ => None,
            };
            match rest::plan_write_ref(&r, reference.as_deref(), &held_body(req, &mut write_body).await?) {
                Ok((u, force)) => crate::agents::write_ref(c, &rd, &r, &who, u, force).await?,
                Err(x) => x,
            }
        }
        // `rest:git` reads (`graftyard_api::git_objects`): refs from the fold, objects by id from the git cache.
        // Renovate's `platformCommit` sends `HEAD git/commits/{sha}` before it moves a branch.
        (Method::Get, ["git", "ref", reference @ ..]) => graftyard_api::git_objects::get_ref(&r, &reference.join("/")),
        (Method::Get, ["git", "matching-refs", prefix @ ..]) => {
            graftyard_api::git_objects::matching_refs(&r, &prefix.join("/"))
        }
        (m @ (Method::Get | Method::Head), ["git", kind @ ("blobs" | "trees" | "commits" | "tags"), named]) => {
            use graftyard_api::git_objects as g;
            // A tree read takes a branch or tag name too, and answers with the id it resolved to, a commit's when it
            // named one [measured: api.github.com, `git/trees/master` answers `sha` the branch's commit].
            let sha = match *kind {
                "trees" => rest::resolve(&r, named),
                _ => graftyard_git::refs::ObjectId::parse_hex(named.as_bytes()),
            };
            let reply = match sha {
                None if *kind == "blobs" => g::bad_sha(),
                None => g::not_found(kind),
                Some(sha) => {
                    let recursive =
                        *kind == "trees" && query.split('&').any(|p| p.split('=').next() == Some("recursive"));
                    match git_object(c, &rd, sha, *kind == "trees", recursive).await {
                        Ok(Ok(Some(o))) => match *kind {
                            "blobs" => g::blob(&r, &sha, &o),
                            "trees" => g::tree(&r, &sha, &o),
                            "commits" => g::commit(&r, &sha, &o),
                            _ => g::tag(&r, &sha, &o),
                        },
                        Ok(Ok(None)) => g::not_found(kind),
                        Ok(Err(())) if *kind == "trees" => g::not_a_tree(),
                        Ok(Err(())) => g::too_large(),
                        Err(x) => x,
                    }
                }
            };
            if m == Method::Head { Reply { body: graftyard_wire::Body::Empty, ..reply } } else { reply }
        }
        // `rest:git` writes (format 32.44): the git cache writes the object in quarantine and answers its pack, which
        // commits as a `Push` with no ref update. Until `FormatsEnable` enabled 32.44 these routes answer as before.
        (Method::Post, ["git", kind @ ("blobs" | "trees" | "commits" | "tags")])
            if c.cfg.enabled.contains(&graftyard_git::repo::REPO_FORMAT_OBJECTS) =>
        {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            write_object(c, &rd, &r, &who, kind, &body(req.bytes().await?)).await?
        }
        (Method::Delete, ["git", "refs", reference @ ..]) => {
            let who = match need(&who) {
                Ok(w) => w,
                Err(x) => return Ok(x),
            };
            match rest::plan_delete_ref(&r, &reference.join("/")) {
                Ok(u) => delete_ref(c, &rd, &who, u).await?,
                Err(x) => x,
            }
        }
        _ => Reply::not_found(),
    };
    Ok(graftyard_api::trust::layer(agent_accept.as_deref(), p, &r, reply))
}

/// A REST write's body as JSON (null when it is not): the one `rest_repo` read ahead for a write read (`Rows::Write`),
/// else read now.
async fn held_body(req: &mut Request, held: &mut Option<Value>) -> Result<Value> {
    match held.take() {
        Some(v) => Ok(v),
        None => Ok(serde_json::from_slice::<Value>(&req.bytes().await?).unwrap_or(Value::Null)),
    }
}

/// A repository `GET` that `graftyard_api::narrow::rest_get` serves, rendered from a narrow read: only the rows its
/// reply reads, and the member's selections. `None` when the render asked for a selection the member did not make
/// (a member and an edge of different releases): the caller then reads both whole tiers, as every route did before.
#[expect(clippy::too_many_arguments, reason = "the request's parts rest_repo already holds")]
async fn rest_narrow(
    c: &Ctx<'_>,
    at: &graftyard_wire::RepoPath<'_>,
    found: Option<std::result::Result<Option<Repo>, String>>,
    tail: &[&str],
    p: &str,
    query: &str,
    who: Option<&Principal>,
    accept: Option<&str>,
    host: &Host,
) -> Result<Option<Reply>> {
    let agent = graftyard_api::trust::opted_in(accept);
    let route = graftyard_api::narrow::Route::Rest {
        tail: tail.iter().map(|s| (*s).to_owned()).collect(),
        query: query.to_owned(),
        path: p.to_owned(),
        agent,
    };
    let rd = match at {
        graftyard_wire::RepoPath::Name { owner, name } => match found {
            Some(found) => read_found(c, found, owner, name, who, Rows::Api(route)).await?,
            None => read_as(c, owner, name, who, Rows::Api(route)).await?,
        },
        graftyard_wire::RepoPath::Id(id) => match repo_name(c, *id).await {
            Some((owner, name, repo, a)) => {
                read_repo(c, repo, &owner, &name, who, Some(a), Rows::Api(route), Gate::Readers).await?
            }
            None => return Ok(Some(Reply::not_found())),
        },
    };
    let mut rd = match rd {
        Ok(r) => r,
        Err(r) => return Ok(Some(r)),
    };
    let access = graftyard_git::issue_ops::Access { repo: rd.repo.id, owner: rd.repo.owner, core: &rd.core };
    if let Some(r) = crate::usertok::reaches(c, &access) {
        return Ok(Some(r));
    }
    if agent {
        rd.dir.install = crate::install_authz(c).await;
    }
    let r = rd.view(host);
    let rendered = js_sys::Date::now();
    let reply = match tail {
        ["commits", reference] => match rest::resolve(&r, reference) {
            // Under the media type, `graftyard_provenance` from the member's `provenance` rows; a member of an
            // earlier release made no `provenance.pull` pick, so the render misses and the whole-tier read answers
            // without the field rather than with an empty one.
            Some(sha) => match commit_object(c, &rd.repo, sha).await {
                Ok(Some(raw)) if agent => {
                    graftyard_api::trust::with_provenance(&r, sha, rest::get_commit(&r, sha, &raw))
                }
                Ok(Some(raw)) => rest::get_commit(&r, sha, &raw),
                Ok(None) => rest::commit_not_found(reference),
                Err(e) => unavailable(&format!("the git cache: {e}")),
            },
            None => rest::commit_not_found(reference),
        },
        _ => match graftyard_api::narrow::rest_get(&r, tail, query, graftyard_types::Index(rd.index)) {
            // A pull request's counts are the git cache's (`crate::ui::read_compares`): read the pairs the render
            // asked for, then render again.
            Some(reply) if crate::ui::read_compares(c, &rd).await => {
                graftyard_api::narrow::rest_get(&r, tail, query, graftyard_types::Index(rd.index)).unwrap_or(reply)
            }
            Some(reply) => reply,
            None => return Ok(None),
        },
    };
    let reply = graftyard_api::trust::layer(accept, p, &r, reply);
    c.timing.add("render", rendered);
    if rd.dir.picks.missed() {
        return Ok(None);
    }
    // `GET /repos/{o}/{r}` answers here before `repos::repo_route`, so it takes the fork fields here too once forks
    // are on (F201): the narrow read carries the `fork` row with the access rows.
    if tail.is_empty() && crate::forks::on(c) {
        return Ok(Some(crate::forks::with_fork_fields(c, &rd, reply, rd.index).await));
    }
    Ok(Some(reply))
}

/// A command planned over `DurableBlob`s, as it crosses the binding: its blob as the `BlobRef`.
pub(crate) fn to_wire(op: IssueOp) -> IssueOp<BlobRef> {
    op.map_blob(|d| Ok::<_, ()>(d.blob())).expect("infallible")
}

// ---- uploads ----

async fn upload(c: &Ctx<'_>, req: &mut Request, host: &Host, p: &str, query: &str) -> Result<Reply> {
    let segs: Vec<&str> = p.trim_start_matches('/').split('/').collect();
    let ["repos", owner, name, "releases", rid, "assets"] = segs.as_slice() else { return Ok(Reply::not_found()) };
    let Some(who) = authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", "rest"));
    };
    let rd = match read(c, owner, name, Some(&who)).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let r = rd.view(host);
    if !can_write(&rd, Some(&who)) {
        return Ok(Reply::error(403, "Resource not accessible by integration", "rest"));
    }
    let ct = req.headers().get("content-type")?;
    let u = match release::check_upload(&r, rid.parse().unwrap_or(0), query, ct.as_deref()) {
        Ok(u) => u,
        Err(x) => return Ok(x),
    };
    let bytes = req.bytes().await?;
    let raw = buckets(c, &rd.repo)?;
    let refs: Vec<(SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = BlobStore { sites: c.sites, buckets: &refs, copies: Copies::of(&rd.repo.record) };
    let meta = ObjectMeta { chain: ChainId::Repo(rd.repo.id), request: c.rid };
    let placed = match store.place(rd.repo.id, &bytes, None, meta).await {
        Ok(d) => d,
        Err(e) => return Ok(release::upload_failed(&e)),
    };
    let op = to_wire(release::plan_upload(u, placed));
    commit_issue(c, &rd, &who, op, What::ReleaseCreated).await
}

// ---- LFS ----

#[allow(clippy::too_many_arguments)]
async fn lfs_route(
    c: &Ctx<'_>,
    req: &mut Request,
    host: &Host,
    owner: &str,
    name: &str,
    rest: &str,
    query: &str,
    method: Method,
) -> Result<Reply> {
    let Some(who) = authenticate(c, req).await? else { return Ok(lfs::challenge()) };
    let rd = match read(c, owner, name, Some(&who)).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let r = rd.view(host);
    let write = can_write(&rd, Some(&who));
    let me = who.actor.user().map(|u| u.0);
    let auth = req.headers().get("authorization")?.unwrap_or_default();
    let body = serde_json::from_slice::<Value>(&req.bytes().await.unwrap_or_default()).unwrap_or(Value::Null);
    Ok(match (method, rest) {
        (Method::Post, "objects/batch") => lfs::batch(&r, &body, write, &auth),
        (Method::Post, "objects/verify") => {
            let (oid, size) = match lfs::verify_request(&body) {
                Ok(x) => x,
                Err(x) => return Ok(x),
            };
            let blob = BlobRef { oid, bytes: size, sites: Default::default() };
            commit_issue(c, &rd, &who, IssueOp::LfsObject(blob), What::LfsVerified).await?
        }
        (Method::Get, "locks") => lfs::list_locks(&r, query),
        (Method::Post, "locks/verify") => lfs::verify_locks(&r, me, write),
        (Method::Post, "locks") => match lfs::plan_lock(&r, &body) {
            Ok(op) => commit_issue(c, &rd, &who, to_wire(op), What::LfsLocked).await?,
            Err(x) => x,
        },
        (Method::Post, p) if let Some(id) = p.strip_prefix("locks/").and_then(|r| r.strip_suffix("/unlock")) => {
            match lfs::plan_unlock(&r, id, &body) {
                Ok((op, lock)) => commit_issue(c, &rd, &who, to_wire(op), What::LfsUnlocked { lock }).await?,
                Err(x) => x,
            }
        }
        _ => Reply::not_found(),
    })
}

/// The transfer: `PUT` places the bytes in two buckets and answers 200 with nothing committed; `GET` reads them back.
async fn transfer(c: &Ctx<'_>, req: &mut Request, host: &Host, p: &str, method: Method) -> Result<Reply> {
    let Some((repo_id, oid)) = lfs::transfer_path(p) else { return Ok(Reply::not_found()) };
    let Some(who) = authenticate(c, req).await? else { return Ok(lfs::challenge()) };
    let Ok(repo) = crate::repo_by_id(c, graftyard_types::RepoId(graftyard_types::DbId(repo_id))).await else {
        return Ok(Reply::not_found());
    };
    let share = if c.read_class.get() { crate::colo::READ } else { crate::colo::OFF };
    match crate::read_gate(c, &repo, Some(&who), None, share).await? {
        Ok(graftyard_identity::Decision::Allow) => {}
        Ok(_) => return Ok(Reply::not_found()),
        Err(e) => return Ok(read_failed("the repository's access rows did not answer; retry", &e)),
    }
    let raw = buckets(c, &repo)?;
    let refs: Vec<(SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = BlobStore { sites: c.sites, buckets: &refs, copies: Copies::of(&repo.record) };
    match method {
        Method::Put => {
            let _ = host;
            let bytes = req.bytes().await?;
            let meta = ObjectMeta { chain: ChainId::Repo(repo.id), request: c.rid };
            Ok(match store.place(repo.id, &bytes, Some((oid, bytes.len() as u64)), meta).await {
                Ok(d) => lfs::uploaded(&d),
                Err(e) => lfs::upload_failed(&e),
            })
        }
        Method::Get => {
            // The object's row names the sites that held it; reading every bucket of the placement finds it too.
            let blob = BlobRef { oid, bytes: 0, sites: Default::default() };
            let key = graftyard_git::R2Key::Blob { repo: repo.id, oid }.to_string();
            for (_, b) in &refs {
                if let Ok(Some(o)) = graftyard_git::Bucket::head(*b, &key).await {
                    let blob = BlobRef { bytes: o.size, ..blob };
                    if let Ok(Some(f)) = store.read(repo.id, &blob).await {
                        return Ok(lfs::download_reply(f.bytes));
                    }
                }
            }
            Ok(Reply::error(404, "Object does not exist on the server", "rest"))
        }
        _ => Ok(Reply::not_found()),
    }
}

// ---- codeload ----

/// `git archive` on the network's git cache shard (`/archive?repo=&commit=&prefix=&format=`).
struct ShardArchiver<'a> {
    c: &'a Ctx<'a>,
    repo: &'a Repo,
}

impl Archiver for ShardArchiver<'_> {
    async fn archive(
        &self,
        _: NetworkId,
        commit: &str,
        prefix: &str,
        format: ArchiveFormat,
    ) -> std::result::Result<Vec<u8>, String> {
        let url = format!(
            "{}&commit={commit}&prefix={}&format={}",
            crate::shard_at_url("/archive", self.repo),
            js_sys::encode_uri_component(prefix),
            format.ext()
        );
        let stub = crate::shard(self.c, self.repo).map_err(|e| e.to_string())?;
        let mut r = stub.fetch_with_str(&url).await.map_err(|e| e.to_string())?;
        if r.status_code() != 200 {
            return Err(format!("git cache archive: {} {}", r.status_code(), r.text().await.unwrap_or_default()));
        }
        r.bytes().await.map_err(|e| e.to_string())
    }
}

/// `POST /git/{blobs,trees,commits,tags}` (format 32.44): the git cache writes the object (`/objects`, disk first),
/// and its pack commits as a `Push` with no ref update; the 201 renders once that entry committed. A commit that names
/// no author is the caller's, by login and `default_email`, at the edge's time.
async fn write_object(
    c: &Ctx<'_>,
    rd: &Read,
    r: &View<'_>,
    who: &Principal,
    kind: &str,
    body: &Value,
) -> Result<Reply> {
    use graftyard_api::git_objects as g;
    let doc = g::write_doc(kind);
    let login = match who.actor {
        Actor::User(u) | Actor::SiteAdmin(u) => crate::ident::login(c, u.0).await.unwrap_or_default(),
        Actor::App { app, .. } => bot_login(c, app).await.unwrap_or_default(),
        Actor::Anonymous => String::new(),
    };
    let id = match who.actor {
        Actor::User(u) | Actor::SiteAdmin(u) => u.0.0.0,
        Actor::App { app, .. } => app.0.0,
        Actor::Anonymous => 0,
    };
    // F266: the caller's verified address (`default_email`). Only a commit that names no author writes it (a tag
    // without a tagger has none), so only it reads the caller's `Identity` fold.
    let defaulted = kind == "commits" && body["author"].is_null();
    let fold = match who.actor {
        Actor::User(u) | Actor::SiteAdmin(u) if defaulted => match crate::ui::identity_fold(c, u.0).await {
            Ok(f) => f,
            Err(e) => return Ok(unavailable(&format!("the caller's identity: {e}"))),
        },
        _ => None,
    };
    let email = g::default_email(fold.as_ref().map(|f| f.email()), id, &login, &c.cfg.host);
    let writer = g::Writer { login: &login, email: &email, at: crate::now() };
    let job = match g::plan_write(kind, body, &writer) {
        Ok(j) => j,
        Err(x) => return Ok(x),
    };
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    s.append_pair("repo", &rd.repo.id.0.0.to_string());
    if rd.repo.network().root() != rd.repo.id {
        s.append_pair("net", &rd.repo.network().0.0.to_string());
    }
    let url = format!("https://shard/objects?{}", s.finish());
    let fail = |e: String| read_failed("the git cache did not answer; retry", &e);
    let sent = serde_json::to_vec(&job)?;
    let mut res = match crate::shard_read(c, &rd.repo, &url, Method::Post, "version=2", Some(&sent)).await {
        Ok(res) => res,
        Err(e) => return Ok(fail(e.to_string())),
    };
    let text = res.text().await.unwrap_or_default();
    if res.status_code() != 200 {
        return Ok(match res.status_code() {
            404 | 422 => g::write_refused(kind, res.status_code(), &text),
            s => fail(format!("{s} {text}")),
        });
    }
    let w: g::Written = match serde_json::from_str(&text) {
        Ok(w) => w,
        Err(e) => return Ok(fail(e.to_string())),
    };
    let pack = w.pack.clone().unwrap_or_default();
    Ok(match crate::commit_objects(c, &rd.repo, who, &pack).await {
        Ok(Ok(PushOutcome::Ok(_))) => g::written(r, kind, &job, &w),
        Ok(Ok(PushOutcome::Refused(x))) if x.status == 403 => {
            Reply::error(403, "Resource not accessible by integration", doc)
        }
        Ok(Ok(PushOutcome::Refused(x))) => crate::agents::ref_refused(x.status, &x.err, doc),
        Ok(Ok(PushOutcome::Full(f))) => Reply::secondary_rate_limit(f.retry_after_s),
        Ok(Ok(PushOutcome::NotLeader(_)) | Err(_)) => unavailable("the repository's group has no leader; retry"),
        Err(e) => unavailable(&format!("the object's pack: {e}")),
    })
}

/// Object `sha` as the network's git cache holds it (`/ui/object`, disk first): its type and raw bytes, a tree as its
/// listing, and with `tree` the tree of a commit `sha` names. `Ok(None)` when the cache does not hold it once caught
/// up, and `Ok(Err(()))` when the cache refuses it 422: a blob over its limit, or a tree read of a blob or a tag.
async fn git_object(
    c: &Ctx<'_>,
    rd: &Read,
    sha: graftyard_git::refs::ObjectId,
    tree: bool,
    recursive: bool,
) -> std::result::Result<std::result::Result<Option<graftyard_api::git_objects::Object>, ()>, Reply> {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    s.append_pair("repo", &rd.repo.id.0.0.to_string());
    if rd.repo.network().root() != rd.repo.id {
        s.append_pair("net", &rd.repo.network().0.0.to_string());
    }
    s.append_pair("oid", &sha.hex());
    if tree {
        s.append_pair("peel", "tree");
    }
    if recursive {
        s.append_pair("recursive", "1");
    }
    let url = format!("https://shard/ui/object?{}", s.finish());
    let fail = |e: String| read_failed("the git cache did not answer; retry", &e);
    let mut r =
        crate::shard_read(c, &rd.repo, &url, Method::Get, "version=2", None).await.map_err(|e| fail(e.to_string()))?;
    match r.status_code() {
        200 => {
            let kind = r.headers().get("x-graft-type").ok().flatten().unwrap_or_default();
            let bytes = r.bytes().await.map_err(|e| fail(e.to_string()))?;
            Ok(Ok(Some(graftyard_api::git_objects::Object { kind, bytes })))
        }
        404 => Ok(Ok(None)),
        422 => Ok(Err(())),
        s => Err(fail(format!("{s} {}", r.text().await.unwrap_or_default()))),
    }
}

/// Commit `sha`'s raw object, fetched alone from the network's git cache shard over protocol v2
/// (`graftyard_git::commit_fetch`); `None` when the shard does not hold it.
async fn commit_object(
    c: &Ctx<'_>,
    repo: &Repo,
    sha: graftyard_git::refs::ObjectId,
) -> std::result::Result<Option<Vec<u8>>, String> {
    use graftyard_git::commit_fetch;
    let err = |e: worker::Error| e.to_string();
    let body = commit_fetch::request(sha);
    let url = crate::shard_at_url("/upload-pack", repo);
    let mut r = crate::shard_read(c, repo, &url, Method::Post, "version=2", Some(&body)).await.map_err(err)?;
    if r.status_code() != 200 {
        return Err(format!("{} {}", r.status_code(), r.text().await.unwrap_or_default()));
    }
    let bytes = r.bytes().await.map_err(err)?;
    match commit_fetch::commit_of(&bytes, sha) {
        Ok(raw) => Ok(Some(raw)),
        // upload-pack refuses a want it does not hold ("not our ref").
        Err(e) if e.contains("not our ref") || e.contains("no pack") => Ok(None),
        Err(e) => Err(e),
    }
}

/// The commit each annotated tag peels to, by short name, from the git cache's v2 `ls-refs` with `peel`
/// (`graftyard_git::ls_refs::peeled`). A repository with no tag asks nothing.
async fn peeled_tags(
    c: &Ctx<'_>,
    rd: &Read,
    r: &View<'_>,
) -> std::result::Result<std::collections::BTreeMap<String, graftyard_git::refs::ObjectId>, String> {
    use graftyard_git::ls_refs;
    if rest::refs_under(r, "refs/tags/").is_empty() {
        return Ok(Default::default());
    }
    let err = |e: worker::Error| e.to_string();
    let url = crate::shard_at_url("/upload-pack", &rd.repo);
    let body = ls_refs::peel_request("refs/tags/");
    let mut r = crate::shard_read(c, &rd.repo, &url, Method::Post, "version=2", Some(&body)).await.map_err(err)?;
    if r.status_code() != 200 {
        return Err(format!("{} {}", r.status_code(), r.text().await.unwrap_or_default()));
    }
    ls_refs::peeled(&r.bytes().await.map_err(err)?, "refs/tags/")
}

/// Read-gated like the API: the redirect from `/repos/{o}/{r}/tarball` lands on the same host, so the client sends
/// its credential again, and a private repository's archive is served only to a caller who may read it.
/// `raw-content` (`graftyard_api::raw`): the ref resolved on the core tier behind the read gate, then the file's bytes
/// from the network's git cache (`/ui/raw`, disk first). A repository the caller may not read answers the same 404 as
/// one that is not there.
async fn raw(c: &Ctx<'_>, req: &Request, host: &Host, owner: &str, name: &str, rest: &str) -> Result<Reply> {
    use graftyard_api::raw;
    let who = authenticate(c, req).await?;
    let rd = match read_core(c, owner, name, who.as_ref()).await? {
        Ok(r) => r,
        Err(x) if x.status == 404 => return Ok(raw::not_found()),
        Err(x) => return Ok(x),
    };
    let Some(ask) = raw::plan(&rd.view(host), &crate::ui::decode(rest)) else { return Ok(raw::not_found()) };
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    s.append_pair("repo", &rd.repo.id.0.0.to_string());
    if rd.repo.network().root() != rd.repo.id {
        s.append_pair("net", &rd.repo.network().0.0.to_string());
    }
    s.append_pair("commit", &ask.commit.hex()).append_pair("path", &ask.path);
    let url = format!("https://shard/ui/raw?{}", s.finish());
    let mut r = match crate::shard_read(c, &rd.repo, &url, Method::Get, "version=2", None).await {
        Ok(r) => r,
        Err(e) => return Ok(read_failed("the git cache did not answer; retry", &e.to_string())),
    };
    Ok(match r.status_code() {
        200 => {
            let oid = r.headers().get("x-graft-oid")?.unwrap_or_default();
            let binary = r.headers().get("x-graft-binary")?.as_deref() == Some("1");
            raw::file(r.bytes().await?, &oid, binary)
        }
        400 | 404 | 422 => raw::not_found(),
        s => read_failed("the git cache did not answer; retry", &format!("{s} {}", r.text().await.unwrap_or_default())),
    })
}

async fn codeload(c: &Ctx<'_>, req: &Request, host: &Host, owner: &str, name: &str, rest: &str) -> Result<Reply> {
    let who = authenticate(c, req).await?;
    let rd = match read(c, owner, name, who.as_ref()).await? {
        Ok(r) => r,
        Err(r) => return Ok(r),
    };
    let r = rd.view(host);
    let cl = match release::codeload(&r, rest) {
        Ok(cl) => cl,
        Err(x) => return Ok(x),
    };
    // The archive cache is the network's, on its record's home (F320).
    let warm = R2(c.env.bucket(&format!("BUCKET_{}", rd.repo.placed().home.0))?);
    let ar = ArchiveRequest { network: rd.repo.network(), commit: cl.commit, prefix: &cl.prefix, format: cl.format };
    let git = ShardArchiver { c, repo: &rd.repo };
    Ok(match graftyard_git::blob::archive(&warm, &git, &ar).await {
        Ok((bytes, _)) => release::archive_reply(&cl, bytes),
        Err(e) => unavailable(&e),
    })
}

#[cfg(test)]
mod tests {
    /// F305: a token request whose workspace fork could not be read answers 503 with `retry-after`, never the 422 of a
    /// task check on the fork alone; only a fork proved absent, or proved no workspace fork, goes on to that check.
    /// fh4's first Sandbox asked while the fork's group was forming and got 422 "graftyard_task names no task of this
    /// repository" twice.
    #[test]
    fn a_workspace_fork_that_does_not_answer_is_a_retry_not_a_refusal() {
        let unread: std::result::Result<Option<u8>, String> =
            super::unread_unless_absent("RepoId(DbId(5832706)): the group answered no leader");
        let why = unread.clone().unwrap_err();
        assert!(why.contains("the fork's RepoOwner") && why.contains("no leader"), "{why}");
        let r = super::fork_or_retry(unread).unwrap_err();
        assert_eq!(r.status, 503);
        assert!(r.headers.iter().any(|(k, v)| *k == "retry-after" && v == "5"), "{:?}", r.headers);
        let graftyard_wire::Body::Json(body) = &r.body else { panic!("{:?}", r.body) };
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.ends_with("retry") && message.contains("no leader"), "{message}");
        // A fresh read that proved no such repository is not a fork, as before: the task check on it decides.
        let absent = super::unread_unless_absent::<u8>(&format!("RepoId(DbId(9)) {}", crate::NO_REPO_OWNER));
        assert_eq!(super::fork_or_retry(absent).ok(), Some(None));
        assert_eq!(super::fork_or_retry(Ok(Some(7u8))).ok(), Some(Some(7)));
    }

    /// F305 after fh6: a workspace fork whose access rows hold no `fork` row yet is still forming, so its token is a
    /// 503 to retry, only while every guard holds: the fork is named its network root's workspace, the claimed task is
    /// a live Graftyard-run task of that base, and it was created under 90 s ago. The clock is the task's `created`:
    /// a fork's `RepoOwner` row carries no time. fh6's refused token came 31 s after its task was stored.
    #[test]
    fn a_fork_with_no_fork_row_is_forming_only_while_its_young_live_task_names_it() {
        use graftyard_git::task::{TaskApiState, TaskCore, TaskKind};
        use graftyard_identity::AuthzFold;
        use graftyard_identity::{AuthzEvent, InstallationId, InstallationRow, PermissionSet, RepoScope};
        use graftyard_raft::Fold as _;
        use graftyard_types::{AccountId, DbId, RepoId, Timestamp};
        let base = RepoId(DbId(65_665));
        let mut authz = AuthzFold::new(AccountId(DbId(100)));
        let installed = |a: &mut AuthzFold, on: bool| {
            let row = InstallationRow {
                app: graftyard_identity::AppId(DbId(3)),
                repos: RepoScope::All,
                permissions: PermissionSet::default(),
            };
            a.apply(&AuthzEvent::Installation {
                id: InstallationId(DbId(903)),
                row: on.then_some(row),
                not_before: Timestamp(0),
            });
        };
        installed(&mut authz, true);
        // Stored at 14:52:28Z as fh6's was; its state set after.
        let created = 1_796_395_948_000;
        let task = |kind, state| TaskCore {
            kind,
            state,
            prefix: None,
            requester: None,
            app: graftyard_identity::AppId(DbId(3)),
            installation: InstallationId(DbId(903)),
            created: Timestamp(created),
            updated: Timestamp(created),
        };
        let run = task(TaskKind::GraftyardRun, TaskApiState::Queued);
        let at = |ms: u64| Timestamp(created + ms);
        // fh6's refusal, 31 s in, and either side of the bound.
        assert!(super::forming(true, Some(&run), &authz, base, at(31_000)));
        assert!(super::forming(true, Some(&run), &authz, base, at(89_999)));
        assert!(!super::forming(true, Some(&run), &authz, base, at(90_000)));
        assert!(!super::forming(true, Some(&run), &authz, base, at(90_001)));
        // Each guard alone turns it back into no workspace fork, inside the bound.
        assert!(!super::forming(false, Some(&run), &authz, base, at(1_000)), "not named the base's workspace");
        assert!(!super::forming(true, None, &authz, base, at(1_000)), "no such task on the base");
        let external = task(TaskKind::External, TaskApiState::Queued);
        assert!(!super::forming(true, Some(&external), &authz, base, at(1_000)), "not a Graftyard-run task");
        let done = task(TaskKind::GraftyardRun, TaskApiState::Completed);
        assert!(!super::forming(true, Some(&done), &authz, base, at(1_000)), "a final task");
        let mut off = authz.clone();
        installed(&mut off, false);
        assert!(
            !super::forming(true, Some(&run), &off, base, at(1_000)),
            "its installation no longer reaches the base"
        );
        // A task stamped after the request's clock (another isolate's) counts as young, not as 2^64 ms old.
        assert!(super::forming(true, Some(&run), &authz, base, Timestamp(created - 500)));
        // The answer is the existing retry: 503, `retry-after: 5`, the reason named and "forming".
        let id = RepoId(DbId(5_832_708));
        let line = super::forming_line(&super::NoFork::MissingForkRow, id);
        assert_eq!(
            line,
            "workspace_base: repository 5832708 is no workspace fork: its access rows hold no fork row; forming, retry"
        );
        let r = super::forming_reply(&super::NoFork::MissingForkRow, id);
        assert_eq!(r.status, 503);
        assert!(r.headers.iter().any(|(k, v)| *k == "retry-after" && v == "5"), "{:?}", r.headers);
        let graftyard_wire::Body::Json(body) = &r.body else { panic!("{:?}", r.body) };
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.contains("still forming") && message.ends_with("retry"), "{message}");
    }

    /// Only access rows with no `fork` row probe for a forming fork; the five other reasons stay no workspace fork.
    #[test]
    fn only_a_missing_fork_row_probes_for_a_forming_fork() {
        use super::NoFork;
        let names = NoFork::Names { fork: "a-agents/x".into(), base: "a/y".into() };
        let all =
            [NoFork::FormatOff, NoFork::Absent, NoFork::Root, NoFork::MissingForkRow, NoFork::MissingForkOf, names];
        let probed: Vec<bool> = all.iter().map(super::probes_forming).collect();
        assert_eq!(probed, [false, false, false, true, false, false]);
    }

    /// F305's logging: each check that finds a repository no workspace fork logs its own line, naming the repository
    /// and the check, so the next refused token names the branch that sent it to the task check. fh5's two refused
    /// tokens logged nothing: the edge had answered `Ok(None)` on one of four silent branches.
    #[test]
    fn each_check_that_finds_no_workspace_fork_logs_its_own_reason() {
        use super::NoFork;
        let id = graftyard_types::RepoId(graftyard_types::DbId(5_832_706));
        let names = || NoFork::Names { fork: "m3org-agents/other".into(), base: "m3org/fork-fh5".into() };
        let all =
            [NoFork::FormatOff, NoFork::Absent, NoFork::Root, NoFork::MissingForkRow, NoFork::MissingForkOf, names()];
        let lines: Vec<String> = all.iter().map(|w| w.line(id)).collect();
        for l in &lines {
            assert!(l.starts_with("workspace_base: repository 5832706 is no workspace fork: "), "{l}");
        }
        let reasons: std::collections::BTreeSet<_> = lines.iter().map(|l| l.rsplit(": ").next().unwrap()).collect();
        assert_eq!(reasons.len(), all.len(), "two checks share a reason: {lines:#?}");
        assert!(lines[5].ends_with("m3org-agents/other is not the workspace of m3org/fork-fh5"), "{}", lines[5]);
        // The access-row check tells a missing `fork` row from one with no `fork_of`, and a fork's base from both.
        let row = |fork_of: Option<i64>| {
            let r = graftyard_git::tiers::ForkRow {
                network: graftyard_types::NetworkId(graftyard_types::DbId(77)),
                fork_of: fork_of.map(|b| (graftyard_types::RepoId(graftyard_types::DbId(b)), Default::default())),
            };
            let mut rows = graftyard_fold::MemStore::default();
            let cols = vec![graftyard_fold::Val::Blob(postcard::to_allocvec(&r).unwrap().into())];
            graftyard_fold::Store::put(
                &mut rows,
                "fork",
                vec![],
                graftyard_fold::Stored { written: Default::default(), cols },
            );
            rows
        };
        assert_eq!(super::base_of(&graftyard_fold::MemStore::default()), Err(NoFork::MissingForkRow));
        assert_eq!(super::base_of(&row(None)), Err(NoFork::MissingForkOf));
        assert_eq!(super::base_of(&row(Some(78))), Ok(graftyard_types::RepoId(graftyard_types::DbId(78))));
        // The names check: `<owner>-agents/<name>` of `<owner>/<name>`, case aside; any other pair names both.
        assert_eq!(super::names_match(("M3org-Agents", "Fork-FH5"), ("m3org", "fork-fh5")), Ok(()));
        assert_eq!(super::names_match(("m3org", "fork-fh5"), ("m3org", "fork-fh5")).map_err(|w| w.line(id)), Err(
            "workspace_base: repository 5832706 is no workspace fork: m3org/fork-fh5 is not the workspace of m3org/fork-fh5"
                .into()
        ));
        assert!(super::names_match(("m3org-agents", "fork-fh5x"), ("m3org", "fork-fh5")).is_err());
        assert!(super::names_match(("other-agents", "fork-fh5"), ("m3org", "fork-fh5")).is_err());
    }

    /// `write-identity`'s audit as the edge applies it: only the REST writes that commit one credential-checked
    /// command on the repository's chain, with nothing done first, take the token row from `rcache`; a merge (git
    /// cache plan first), a run's cancel (no credential in `decide`), a read, and every route `collab`, `repos`,
    /// `hooks`, `secrets`, and `activity` serve read fresh. A GraphQL mutation does, but not `mergePullRequest` or
    /// `createRepository`, alone or beside another field; a query is read-class, not decided.
    #[test]
    fn only_writes_whose_decide_binds_the_credential_take_the_cached_token() {
        use worker::Method::{Delete, Get, Patch, Post, Put};
        let rest = |m: worker::Method, path: &str| super::rest_decided(&m, &path.split('/').collect::<Vec<_>>());
        for (m, p) in [
            (Post, "labels"),
            (Post, "pulls/2/comments"),
            (Post, "check-runs"),
            (Post, "issues/1/labels"),
            (Put, "issues/1/labels"),
            (Delete, "issues/1/labels/bug"),
            (Post, "releases"),
            (Patch, "releases/4"),
            (Delete, "releases/4"),
            (Delete, "releases/assets/9"),
            (Post, "statuses/abc"),
            (Post, "issues"),
            (Post, "issues/1/comments"),
            (Put, "branches/main/protection"),
            (Delete, "branches/rel/v1/protection"),
            (Post, "git/refs"),
            (Patch, "git/refs/heads/main"),
            (Delete, "git/refs/heads/main"),
        ] {
            assert!(rest(m.clone(), p), "{m:?} {p}");
        }
        for (m, p) in [
            (Put, "pulls/2/merge"),
            (Post, "actions/runs/5/cancel"),
            (Get, "labels"),
            (Get, "branches/main/protection"),
            (Put, "collaborators/u"),
            (Delete, "invitations/3"),
            (Patch, ""),
            (Delete, ""),
            (Post, "hooks"),
            (Put, "actions/secrets/S"),
            (Put, "subscription"),
            (Post, "issues/1/comments/extra/x"),
        ] {
            assert!(!rest(m.clone(), p), "{m:?} {p}");
        }
        let gql = |q: &str| super::graphql_decided(&super::Gql::parse(q, None, None).expect("parses"));
        assert!(gql("mutation { addComment(input: {subjectId: \"I\", body: \"x\"}) { clientMutationId } }"));
        assert!(gql("mutation { enqueuePullRequest(input: {pullRequestId: \"P\"}) { clientMutationId } }"));
        assert!(!gql("mutation { mergePullRequest(input: {pullRequestId: \"P\"}) { clientMutationId } }"));
        assert!(!gql("mutation { createRepository(input: {name: \"r\"}) { clientMutationId } }"));
        assert!(!gql("mutation { addComment(input: {subjectId: \"I\", body: \"x\"}) { clientMutationId } \
             mergePullRequest(input: {pullRequestId: \"P\"}) { clientMutationId } }"));
        assert!(!gql("query { viewer { login } }"));
    }

    /// The whole-tier read asks for the packed answer, so the leader builds one string, not a `Value` tree of 18 times
    /// its size; a merge's narrow read asks for it too, which a member answers unpacked.
    #[test]
    fn the_tier_read_asks_for_packed_rows() {
        let q = super::tier_rows_query(None);
        assert_eq!(q, serde_json::json!({ "q": { "rows": true, "ranges": true, "packed": true } }));
        use graftyard_api::hosted::MergeOf;
        let q = super::tier_rows_query(Some(MergeOf::Id(graftyard_types::DbId(7))));
        assert_eq!(q["q"]["rows"], serde_json::json!({ "merge": 7 }));
        // REST's merge names the pull request by number, which the member reads apart from an id.
        let q = super::tier_rows_query(Some(MergeOf::Number(graftyard_git::issues::IssueNumber(3))));
        assert_eq!(q["q"]["rows"], serde_json::json!({ "mergeN": 3 }));
        assert_eq!(MergeOf::of_query(&q["q"]["rows"]), Some(MergeOf::Number(graftyard_git::issues::IssueNumber(3))));
    }

    /// F163: the gate an asset upload and an LFS upload pass before any bytes are placed lets an installation token
    /// through only when both its claims and its installation's current row hold `contents: write` and it reaches the
    /// repository, as `decide`'s `app_needs` asks of `PutAsset`; a user still needs `Write`. Before F163 every App was
    /// refused 403 here, so 32.38's App upload never reached `decide`.
    #[test]
    fn an_apps_contents_write_passes_the_upload_gate_and_nothing_less_does() {
        use graftyard_identity::stateless::InstallationClaims;
        use graftyard_identity::{
            Access, AccountKind, AppId, AuthzEvent, AuthzFold, Credential, InstallationId, InstallationRow, Jti, Kid,
            PermissionSet, Principal, RepoPermission, RepoScope, ScopeSet, UserId,
        };
        use graftyard_raft::Fold;
        use graftyard_types::{AccountId, DbId, PlacementName, PlacementRecord, RepoId, SiteId, Timestamp, Ulid};
        let (owner, repo, other) = (AccountId(DbId(70)), RepoId(DbId(9)), RepoId(DbId(10)));
        let perms = |p: &[(&str, Access)]| PermissionSet(p.iter().map(|(n, a)| (Box::from(*n), *a)).collect());
        let (w, r) = (Access::Write, Access::Read);
        let mut fold = AuthzFold::new(owner);
        fold.apply(&AuthzEvent::Opened { kind: AccountKind::Org, enterprise: None });
        fold.apply(&AuthzEvent::Grant {
            repo,
            grantee: UserId(AccountId(DbId(71))),
            permission: Some(RepoPermission::Write),
        });
        fold.apply(&AuthzEvent::Grant {
            repo,
            grantee: UserId(AccountId(DbId(72))),
            permission: Some(RepoPermission::Read),
        });
        // App 1's installation holds contents write on every repository; App 2's only contents read; App 3's contents
        // write on another repository only. App 4 is not installed.
        for (app, repos, p) in [
            (1, RepoScope::All, perms(&[("contents", w), ("metadata", r)])),
            (2, RepoScope::All, perms(&[("contents", r), ("issues", w)])),
            (3, RepoScope::Selected([other].into_iter().collect()), perms(&[("contents", w)])),
        ] {
            let row = InstallationRow { app: AppId(DbId(app)), repos, permissions: p };
            fold.apply(&AuthzEvent::Installation {
                id: InstallationId(DbId(app)),
                row: Some(row),
                not_before: Timestamp(0),
            });
        }
        let record = PlacementRecord {
            name: PlacementName::Tri,
            sites: [0, 1, 2].iter().map(|&s| SiteId(s)).collect(),
            home: SiteId(0),
            generation: 1,
            moving_from: None,
            at: Timestamp(1),
        };
        let at = super::RepoRef { id: repo, owner: "o".into(), owner_id: owner, name: "r".into() };
        let rd = super::Read {
            repo: crate::Repo::new(repo, owner, record),
            at: at.clone(),
            core: Default::default(),
            meta: Default::default(),
            dir: super::HostedDir { home: Some(at), authz: Some(fold), ..Default::default() },
            index: 1,
        };
        let user = |id: i64| Principal {
            actor: graftyard_identity::Actor::User(UserId(AccountId(DbId(id)))),
            scopes: ScopeSet(1),
            credential: Credential::Stored([0; 32]),
            sso_orgs: Default::default(),
        };
        let app = |id: i64, repos: RepoScope, p: PermissionSet| Principal {
            actor: graftyard_identity::Actor::App { app: AppId(DbId(id)), installation: InstallationId(DbId(id)) },
            scopes: ScopeSet(0),
            credential: Credential::Stateless(Box::new(InstallationClaims {
                app: AppId(DbId(id)),
                installation: InstallationId(DbId(id)),
                repos,
                permissions: p,
                jti: Jti(Ulid(1)),
                iat: Timestamp(5),
                exp: Timestamp(3605),
                kid: Kid(0),
                task: None,
            })),
            sso_orgs: Default::default(),
        };
        let gate = |p: &Principal| super::can_write(&rd, Some(p));
        assert!(gate(&user(71)), "a user with Write");
        assert!(!gate(&user(72)), "a user with Read");
        assert!(!gate(&user(73)), "a user with no grant");
        assert!(!super::can_write(&rd, None), "no caller");
        let all = || RepoScope::All;
        assert!(gate(&app(1, all(), perms(&[("contents", w)]))), "an App token with contents write (F163)");
        assert!(gate(&app(1, all(), perms(&[("contents", Access::Admin)]))), "contents admin is above write");
        assert!(
            gate(&app(1, RepoScope::Selected([repo].into_iter().collect()), perms(&[("contents", w)]))),
            "a token narrowed to this repository"
        );
        assert!(!gate(&app(1, all(), perms(&[("contents", r)]))), "a token narrowed to contents read");
        assert!(!gate(&app(1, all(), perms(&[("issues", w), ("metadata", r)]))), "a token without contents");
        assert!(
            !gate(&app(1, RepoScope::Selected([other].into_iter().collect()), perms(&[("contents", w)]))),
            "a token narrowed to another repository"
        );
        assert!(!gate(&app(2, all(), perms(&[("contents", w)]))), "claims above the installation's contents read");
        assert!(!gate(&app(3, all(), perms(&[("contents", w)]))), "an installation that does not reach the repository");
        assert!(!gate(&app(4, all(), perms(&[("contents", w)]))), "an App not installed on the owner");
        // A token minted before its installation's `not_before` (a permission change since) is refused.
        let mut stale = app(1, all(), perms(&[("contents", w)]));
        if let Credential::Stateless(c) = &mut stale.credential {
            c.iat = Timestamp(0);
        }
        let mut rd2 = rd;
        if let Some(f) = rd2.dir.authz.as_mut() {
            let row = InstallationRow {
                app: AppId(DbId(1)),
                repos: RepoScope::All,
                permissions: perms(&[("contents", w), ("metadata", r)]),
            };
            f.apply(&AuthzEvent::Installation {
                id: InstallationId(DbId(1)),
                row: Some(row),
                not_before: Timestamp(3),
            });
        }
        assert!(!super::can_write(&rd2, Some(&stale)), "a token minted before the installation's not_before");
    }

    /// A REST merge keeps the rows and `Authz` it read ahead for its cached guess only when its fresh `resolve` names
    /// the same repository under the same placement record: a moved placement, another repository under the name, a
    /// failed or empty resolve, or no guess reads again (`merge-p99`).
    #[test]
    fn a_write_keeps_its_ahead_reads_only_for_the_repository_it_resolved() {
        use graftyard_types::{AccountId, DbId, PlacementName, PlacementRecord, RepoId, SiteId, Timestamp};
        let record = |home: u8, generation: u32| PlacementRecord {
            name: PlacementName::Tri,
            sites: [0, 1, 2].iter().map(|&s| SiteId(s)).collect(),
            home: SiteId(home),
            generation,
            moving_from: None,
            at: Timestamp(1),
        };
        let repo = |id: i64, rec| crate::Repo::new(RepoId(DbId(id)), AccountId(DbId(9)), rec);
        let g = repo(7, record(0, 1));
        let ahead = || Some(("rows", Ok::<_, ()>(Some("authz"))));
        let found = |r: crate::Repo| Some(Ok(Some(r)));
        assert_eq!(super::kept_ahead(&found(g.clone()), Some(&g), ahead()), Some(("rows", Some("authz"))));
        let failed = Some(("rows", Err::<Option<&str>, _>(())));
        assert_eq!(super::kept_ahead(&found(g.clone()), Some(&g), failed), Some(("rows", None)), "Authz read again");
        for (why, f) in [
            ("another repository under the name", found(repo(8, record(0, 1)))),
            ("the placement moved", found(repo(7, record(1, 2)))),
            ("no such repository now", Some(Ok(None))),
            ("the resolve failed", Some(Err("x".into()))),
        ] {
            assert_eq!(super::kept_ahead(&f, Some(&g), ahead()), None, "{why}");
        }
        assert_eq!(super::kept_ahead(&found(g.clone()), None, ahead()), None, "no guess");
        assert_eq!(super::kept_ahead::<&str, &str, ()>(&found(g.clone()), Some(&g), None), None, "nothing read ahead");
    }

    /// Only `PUT pulls/{n}/merge` is a REST merge, whose `Authz` and rows are read on leaders: a `GET` of the same
    /// path, another pull request route, or a number that does not parse reads as any other request (`merge-p99`).
    #[test]
    fn only_a_rest_merge_reads_on_leaders() {
        use graftyard_api::hosted::MergeOf;
        use worker::Method;
        let n3 = Some(MergeOf::Number(graftyard_git::issues::IssueNumber(3)));
        assert_eq!(super::rest_merge(&Method::Put, &["pulls", "3", "merge"]), n3);
        for (m, tail) in [
            (Method::Get, &["pulls", "3", "merge"][..]),
            (Method::Post, &["pulls", "3", "merge"][..]),
            (Method::Put, &["pulls", "x", "merge"][..]),
            (Method::Put, &["pulls", "3"][..]),
            (Method::Put, &["issues", "3", "merge"][..]),
            (Method::Put, &["pulls", "3", "merge", "x"][..]),
        ] {
            assert_eq!(super::rest_merge(&m, tail), None, "{m:?} {tail:?}");
        }
    }

    /// A read every member shed is 503 with `Retry-After: 1`; any other failed read is 503 with `Retry-After: 5`;
    /// neither is a 5xx without one, which a client would not retry on its own.
    #[test]
    fn a_failed_read_is_503_with_retry_after() {
        let shed = format!("repo:9: every member asked shed the read: {}", graftyard_lookup::OVERLOADED);
        let r = super::read_failed("rows", &shed);
        assert_eq!((r.status, r.header("retry-after")), (503, Some("1")));
        // tier-off-leader's shed is a shed: 503 with `Retry-After: 1`, its reason in the body.
        let tier = format!(
            "repo:9: every member declined a read the leader never serves: {} ({})",
            graftyard_lookup::OVERLOADED,
            graftyard_lookup::TIER_OFF
        );
        let r = super::read_failed("rows", &tier);
        assert_eq!((r.status, r.header("retry-after")), (503, Some("1")));
        // ...and only it is logged apart, `{"shed": "tierOff"}`, which a row counts against its 503s.
        let line: serde_json::Value = serde_json::from_str(&super::tier_off_line("rows", &tier).unwrap()).unwrap();
        assert_eq!(line["shed"], "tierOff");
        assert_eq!(super::tier_off_line("rows", &shed), None, "a members' shed is not tierOff");
        // F128: a leaderless group's shed is 503 with `Retry-After: 1` too, and logged as `elect`, never `tierOff`.
        let elect = format!(
            "repo:9: every member declined a read the leader never serves, and no member named a leader: {} ({})",
            graftyard_lookup::OVERLOADED,
            graftyard_lookup::ELECT
        );
        let r = super::read_failed("rows", &elect);
        assert_eq!((r.status, r.header("retry-after")), (503, Some("1")));
        // F173: a read-class request whose members all said the leader never answered their read index waits one
        // LEADER_RESTART, `Retry-After: 3`; a write's second such pass, reported and shed, is a shed's 1.
        let un = |name: &str| {
            format!("repo:9: the leader answered no member's read index: {} ({name})", graftyard_lookup::OVERLOADED)
        };
        let r = super::read_failed("rows", &un(graftyard_lookup::UNANSWERED));
        assert_eq!((r.status, r.header("retry-after")), (503, Some("3")));
        let r = super::read_failed("rows", &un(graftyard_lookup::UNANSWERED_AGAIN));
        assert_eq!((r.status, r.header("retry-after")), (503, Some("1")));
        let line: serde_json::Value = serde_json::from_str(&super::tier_off_line("rows", &elect).unwrap()).unwrap();
        assert_eq!(line["shed"], "elect");
        let r = super::read_failed("rows", "repo:9: repo:9#1#f0: no answer");
        assert_eq!((r.status, r.header("retry-after")), (503, Some("5")));
    }

    /// edge-shed-429: an Agent-classed write whose row read every member shed answers GitHub's secondary rate limit,
    /// 429 `retry-after: 1`. A plain PAT's write (Human, `admission` gives no class), a Bot's or a MergeQueue's keeps
    /// `read_failed`'s 503 byte for byte, as does an Agent's read and an Agent write whose read failed some other way.
    #[test]
    fn an_agent_write_whose_rows_were_shed_is_429_and_a_plain_pat_write_stays_503() {
        use graftyard_git::group::ClassWire;
        let shed = || {
            super::read_failed(
                "the repository's tier rows did not answer; retry",
                &format!("repo:9: every member asked shed the read: {}", graftyard_lookup::OVERLOADED),
            )
        };
        let r = super::shed_for(shed(), true, Some(ClassWire::Agent));
        assert_eq!((r.status, r.header("retry-after")), (429, Some("1")));
        assert!(r.value()["message"].as_str().unwrap().contains("secondary rate limit"), "{:?}", r.body);
        for class in [None, Some(ClassWire::Human), Some(ClassWire::Bot), Some(ClassWire::MergeQueue)] {
            assert_eq!(super::shed_for(shed(), true, class), shed(), "{class:?} write keeps the 503");
        }
        assert_eq!(super::shed_for(shed(), false, Some(ClassWire::Agent)), shed(), "an Agent read keeps the 503");
        let late = || super::read_failed("rows", "repo:9: repo:9#1#f0: no answer");
        assert_eq!(super::shed_for(late(), true, Some(ClassWire::Agent)), late(), "not a shed: 503, Retry-After 5");
        let other = || super::unavailable("the repository's metadata tier is loading; retry");
        assert_eq!(super::shed_for(other(), true, Some(ClassWire::Agent)), other());
    }

    /// A member's `rows` answer that does not parse is a shed, not a site release: an Agent write gets 429
    /// `retry-after: 1` and a Human's or plain PAT's keeps 503 with `Retry-After: 1` (B0-33 lpB's five Agent 503s at
    /// 04:47:13Z). Only a member built before the `rows` read, which answers its `ranges` reply, stays "site release",
    /// 503 with `Retry-After: 5`, for every class.
    #[test]
    fn an_unparsed_rows_answer_is_shed_and_only_a_ranges_answer_is_a_site_release() {
        use graftyard_api::hosted::TierRows;
        use graftyard_git::group::ClassWire;
        use serde_json::{Value, json};
        let repo = graftyard_types::RepoId(graftyard_types::DbId(131410));
        let answer =
            |value: Value| json!({ "value": value, "index": 9, "member": { "site": 1, "do": "repo:131410#1#l195" } });
        let reply = |value: Value, class: Option<ClassWire>| {
            let r = match super::parsed_rows(repo, &answer(value)) {
                Ok(_) => panic!("parsed"),
                Err(e) if e.contains(graftyard_lookup::OVERLOADED) => super::read_failed(super::TIER_FAILED, &e),
                Err(e) => super::unavailable(&e),
            };
            super::shed_for(r, true, class)
        };
        let packed = TierRows::default().packed();
        let Value::String(whole) = &packed else { panic!("packed") };
        let unparsed = [json!(null), json!({}), json!(whole[..whole.len() / 2]), json!({ "error": "fold lost" })];
        for v in &unparsed {
            let r = reply(v.clone(), Some(ClassWire::Agent));
            assert_eq!((r.status, r.header("retry-after")), (429, Some("1")), "{v}: {:?}", r.body);
            for class in [None, Some(ClassWire::Human)] {
                let r = reply(v.clone(), class);
                assert_eq!((r.status, r.header("retry-after")), (503, Some("1")), "{v} {class:?}: {:?}", r.body);
            }
            // The push's read gate (`core_rows_at`'s error): an Agent push's `ng`, as a shed gate read is.
            let e = super::parsed_rows(repo, &answer(v.clone())).expect_err("unparsed");
            assert!(e.contains(graftyard_lookup::OVERLOADED), "{e}");
        }
        let line: Value = serde_json::from_str(&super::unparsed_line(
            repo,
            &answer(json!({})),
            &TierRows::from_value(&json!({})).expect_err("unparsed"),
        ))
        .unwrap();
        assert_eq!(line["rowsUnparsed"]["member"]["do"], "repo:131410#1#l195");
        assert_eq!(line["rowsUnparsed"]["head"], "{}");
        let long =
            super::unparsed_line(repo, &answer(json!("x".repeat(500))), &serde_json::from_str::<u8>("x").unwrap_err());
        let long: Value = serde_json::from_str(&long).unwrap();
        assert_eq!(long["rowsUnparsed"]["head"].as_str().map(str::len), Some(200));
        // The pre-`rows` member's `ranges` reply (`workers/site/src/family.rs`, `repo_read`).
        let ranges = json!({ "promoted": null, "compactions": [], "archived": null, "first": 1, "fanout": 0, "default_branch": "refs/heads/main" });
        for class in [Some(ClassWire::Agent), Some(ClassWire::Human), None] {
            let r = reply(ranges.clone(), class);
            assert_eq!((r.status, r.header("retry-after")), (503, Some("5")), "{class:?}");
            assert!(r.value()["message"].as_str().unwrap().contains("site release"), "{:?}", r.body);
        }
        assert!(super::parsed_rows(repo, &answer(packed.clone())).is_ok(), "a packed answer parses");
    }

    /// A leader's `full` for an issue or merge command is GitHub's secondary rate limit, 429 with the leader's own
    /// `retry-after`, never the 503 a reply it cannot read gets; a `done` with neither render nor `full` stays 503.
    #[test]
    fn a_leader_full_on_an_issue_or_merge_command_is_429_with_its_retry_after() {
        for (ok, refused) in
            [("/ok/out/issue/reply", "/refused/issue"), ("/ok/out/merge/reply", "/refused/merge/reply")]
        {
            let r = super::done_reply(&serde_json::json!({ "full": { "retry_after_s": 7 } }), ok, refused);
            assert_eq!((r.status, r.header("retry-after")), (429, Some("7")), "{ok}");
            let super::Body::Json(b) = &r.body else { panic!("json") };
            assert!(b["message"].as_str().unwrap().contains("secondary rate limit"), "{b}");
            let r = super::done_reply(&serde_json::json!({ "other": {} }), ok, refused);
            assert_eq!(r.status, 503, "{ok}: an unreadable done");
        }
    }

    /// `command-rows`: a task or lease write reads its one task and the read gate's rows, never the whole tiers, which
    /// main read for every one of them; a task GET and the list still read the tiers here. A create asks for its
    /// requester's login, a PATCH and a cancel name their task, and every task write needs the metadata tier loaded.
    #[test]
    fn task_and_lease_writes_read_their_command_rows() {
        use graftyard_api::tasks::Route;
        use graftyard_git::issues::AppId;
        use graftyard_types::{AccountId, DbId};
        use worker::Method::{Get, Patch, Post};
        let app = Some(AppId(DbId(3)));
        let tasks = Route::Tasks { owner: "o", repo: "r" };
        let task = Route::Task { owner: "o", repo: "r", id: "a" };
        let cancel = Route::Cancel { owner: "o", repo: "r", id: "a" };
        assert_eq!(super::task_command(&tasks, &Get, app, None), None);
        assert_eq!(super::task_command(&task, &Get, app, None), None);
        let created = super::task_command(&tasks, &Post, app, Some(AccountId(DbId(101)))).expect("a command read");
        assert_eq!((created.session, created.loaded, created.accounts), (None, true, vec![101]));
        let s = graftyard_api::tasks::path_id("a", app);
        assert!(s.is_some());
        for r in [&task, &cancel] {
            let spec = super::task_command(r, if matches!(r, Route::Task { .. }) { &Patch } else { &Post }, app, None);
            let spec = spec.expect("a command read");
            assert_eq!((spec.session.clone(), spec.loaded, spec.accounts.is_empty()), (s.clone(), true, true));
        }
        // The member answers the spec as JSON; a lease command's default asks for no session and no logins, and is
        // served while the metadata tier loads.
        let q = serde_json::json!({ "rows": { "access": true, "command": super::CommandSpec::default() } });
        assert_eq!(q["rows"]["command"], serde_json::json!({ "owner": 0 }));
    }

    /// Only a check run, a commit status, and a label create read command rows among REST writes: each plans from no
    /// row. An issue's labels, a review comment, a release, a merge, and every read keep their reads.
    #[test]
    fn only_row_free_rest_writes_read_command_rows() {
        use worker::Method::{Delete, Get, Patch, Post, Put};
        let rest = |m: worker::Method, p: &str| super::rest_command(&m, &p.split('/').collect::<Vec<_>>());
        for p in ["check-runs", "statuses/abc", "labels", "git/blobs", "git/trees", "git/commits", "git/tags"] {
            assert!(rest(Post, p), "{p}");
        }
        for (m, p) in [
            (Get, "labels"),
            (Get, "check-runs"),
            (Get, "git/trees/abc"),
            (Post, "git/refs"),
            (Patch, "git/refs/heads/x"),
            (Post, "issues/1/labels"),
            (Put, "issues/1/labels"),
            (Delete, "issues/1/labels/bug"),
            (Post, "pulls/2/comments"),
            (Post, "releases"),
            (Patch, "releases/4"),
            (Put, "pulls/2/merge"),
            (Post, "check-runs/5"),
            (Patch, "check-runs/5"),
            (Post, "statuses"),
        ] {
            assert!(!rest(m.clone(), p), "{m:?} {p}");
        }
    }

    /// F107: the REST writes BF-62's load sends plan over a write read (`Rows::Write`), as do an issue's labels and a
    /// pull request create; a merge, a review comment, a release edit, and every read keep their reads.
    #[test]
    fn plan_reading_rest_writes_read_their_write_rows() {
        use graftyard_api::narrow::rest_write_serves;
        let serves = |m: &str, p: &str| rest_write_serves(m, &p.split('/').collect::<Vec<_>>());
        for (m, p) in [
            ("POST", "issues/5/comments"),
            ("POST", "issues"),
            ("POST", "pulls"),
            ("POST", "releases"),
            ("POST", "git/refs"),
            ("PATCH", "git/refs/heads/main"),
            ("POST", "issues/1/labels"),
            ("PUT", "issues/1/labels"),
            ("DELETE", "issues/1/labels"),
            ("DELETE", "issues/1/labels/bug"),
        ] {
            assert!(serves(m, p), "{m} {p}");
        }
        for (m, p) in [
            ("GET", "issues/5/comments"),
            ("PUT", "pulls/2/merge"),
            ("POST", "pulls/2/comments"),
            ("PATCH", "releases/4"),
            ("POST", "git/trees"),
            ("DELETE", "git/refs/heads/main"),
            ("PATCH", "git/refs"),
            ("POST", "labels"),
            ("DELETE", "issues/1/labels/a/b"),
        ] {
            assert!(!serves(m, p), "{m} {p}");
        }
    }

    /// `leader-render`: the first send of an issue command leaves out only the render's owner `Authz`; the command,
    /// its request id, and the rest of the render cross as before. An answer that names no `Authz` source, from a
    /// member built before, is asked again; one that names either is not, and neither is a refusal or a merge.
    #[test]
    fn the_first_send_leaves_out_only_the_owner_authz() {
        use serde_json::json;
        let body = json!({ "rid": "01", "admit": { "class": 1 },
            "cmd": { "issue": { "op": { "Close": 1 }, "render": { "host": "h", "dir": { "home": 1, "authz": "abcd",
                "logins": { "5": "e" } }, "what": "Deleted" } } } });
        let first = super::without_authz(&body);
        assert_eq!(first["cmd"]["issue"]["render"]["dir"]["authz"], serde_json::Value::Null);
        let mut back = first.clone();
        back["cmd"]["issue"]["render"]["dir"]["authz"] = json!("abcd");
        assert_eq!(back, body, "nothing else changed");
        assert!(first.to_string().len() < body.to_string().len());
        let done = |issue: serde_json::Value| json!({ "ok": { "out": { "issue": issue } } });
        assert!(graftyard_api::hosted::rendered_without_authz(&done(json!({ "reply": {} }))));
        assert!(!graftyard_api::hosted::rendered_without_authz(&done(json!({ "reply": {}, "authz": "dep" }))));
        assert!(!graftyard_api::hosted::rendered_without_authz(&done(json!({ "reply": {}, "authz": "render" }))));
        assert!(!graftyard_api::hosted::rendered_without_authz(&json!({ "err": { "issue": {} } })));
        assert!(!graftyard_api::hosted::rendered_without_authz(&json!({ "ok": { "out": { "merge": {} } } })));
    }

    /// The authz-source counter's classes: a member's named source, a member that names none (the fallback the edge
    /// asks again), and nothing for a refusal or a merge, so those are not counted.
    #[test]
    fn a_committed_issue_reply_names_its_authz_source() {
        use serde_json::json;
        let done = |issue: serde_json::Value| json!({ "ok": { "out": { "issue": issue } } });
        assert_eq!(super::authz_source(&done(json!({ "reply": {}, "authz": "dep" }))), Some("dep"));
        assert_eq!(super::authz_source(&done(json!({ "reply": {}, "authz": "render" }))), Some("render"));
        assert_eq!(super::authz_source(&done(json!({ "reply": {} }))), Some("fallback"));
        assert_eq!(super::authz_source(&done(json!({ "reply": {}, "authz": "other" }))), None);
        assert_eq!(super::authz_source(&json!({ "refused": { "issue": {} } })), None);
        assert_eq!(super::authz_source(&json!({ "ok": { "out": { "merge": {} } } })), None);
    }
}
