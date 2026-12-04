//! Managed cells at the edge (`design/DESIGN.md`, Shape, "Managed cells"; `decisions/DECISIONS.md`, "`front-cells`").
//!
//! **The front.** An edge whose `GRAFTYARD_CELLS` names cells is the front account's. A request that belongs to an
//! owner (`graftyard_wire::cell::cell_key`) goes to that owner's cell: by a `DbId`'s cell bits when it names one, else
//! by the owner's `Placement` row on the front's `Names`, whose home site the front's `GRAFTYARD_SITES` lists in the
//! cell's account. The front sends the client's request on to the cell's edge at `https://{host}{path}`, signed with
//! the front's ring seed (`graftyard_release::ring::sign_cell`), with the body streamed through unread, and passes the
//! answer back as it came. The rest (`/meta`, `/rate_limit`, OAuth, the front's own `Release` routes) it serves itself.
//! For a cell whose `GRAFTYARD_CELLS` entry names its anchor and edge script, the front holds a replica of the cell's
//! `Release` view (`VIEWS`, one per cell per isolate, `graftyard_release::view::Replica` and `Freshness` as its own
//! view's), read over the same signed call from the cell edge's `VIEW_PATH`, and sets the
//! `Cloudflare-Workers-Version-Overrides` header naming the cell's edge on the forwarded call while the cell's
//! `Pointers.edge` is `Some`, so an undo pins the cell's edge as `graft-front` pins its own.
//! With rate limits on, the front counts every REST and GraphQL request, forwarded or not, in its own account's
//! `RateCounter` objects (`design/DESIGN.md`, "Deployment modes", derived stores), so a caller has one window whatever
//! cells it reaches; a cell's edge runs with them off.
//!
//! **The cell.** A cell's edge (`GRAFTYARD_CELL` set, no `GRAFTYARD_CELLS`) takes a request that carries the cell
//! headers only when its signature verifies under a key the `Release` view's `Keys.ring` lists (the front's sites'
//! keys, which the cell's table holds as `Https` sites) and it names the install's host (`HOST`, which a cell's edge
//! shares with the front), and serves it as if the client had sent it there: the URL's host becomes the signed
//! authority and the client's address the signed one. A request whose cell headers do not verify answers 401; one
//! without them (an in-cell caller over a binding) is served as before. A verified call to `VIEW_PATH` answers one
//! page of the cell's own `Release` entries (`graftyard_lookup::view::page`), as a member's `/view` answers it.

use std::cell::RefCell;
use std::collections::BTreeMap;

use graftyard_release::ring::{self, AUTHORITY_HEADER, CLIENT_HEADER, CellCall};
use graftyard_release::view::{ABANDON_MS, Freshness, Need, Replica, VIEW_CALL_MS};
use graftyard_release::{Anchor, Script, VersionId};
use graftyard_types::{AccountId, ChainId, DbId, Timestamp};
use graftyard_wire::Endpoint;
use graftyard_wire::cell::{Cell, CellKey, Cells};
use serde_json::{Value, json};
use worker::*;

use crate::{Ctx, now};

/// The cell edge's route that answers the front one page of the cell's `Release` entries: `GET
/// {VIEW_PATH}?from=<position>`, signed as every front call is. No login starts with `_`, so no owner's path is it.
pub(crate) const VIEW_PATH: &str = "/_graftyard/cell/view";
/// The override header the front sets on a pinned cell call.
const OVERRIDE_HEADER: &str = "cloudflare-workers-version-overrides";
/// How many pages one refresh of a cell's view reads at most, as the front's own view does.
const PAGES: usize = 50;

/// A front isolate's view of one cell's `Release` group.
#[derive(Default)]
struct CellView {
    replica: Replica,
    fresh: Freshness,
    last_error: Option<String>,
}

thread_local! {
    /// The cells' views, by cell bits.
    static VIEWS: RefCell<BTreeMap<u8, CellView>> = const { RefCell::new(BTreeMap::new()) };
}

/// A cell's anchor and edge script, when its `GRAFTYARD_CELLS` entry names them: the front reads that cell's view.
fn anchored(cell: &Cell) -> Option<(Anchor, &str)> {
    let anchor = Anchor::from_vars(cell.install.as_deref()?, cell.customer_key.as_deref()?).ok()?;
    Some((anchor, cell.script.as_deref().filter(|s| !s.is_empty())?))
}

/// The version the front pins `cell`'s edge to, from the view it holds, with the cell's view brought up to
/// `Freshness::need` first: a refresh beside the request when one is due, and a wait of at most VIEW_CALL_MS only for
/// a cold or idle view whose last refresh did not fail, as the front's own view waits. `None` follows the cell's
/// deployment split.
async fn pin(env: &Env, ctx: &Context, cell: &Cell) -> Option<(String, VersionId)> {
    let (anchor, script) = anchored(cell)?;
    let start = graftyard_lookup::now_ms();
    let need = VIEWS.with(|v| v.borrow_mut().entry(cell.cell).or_default().fresh.need(start));
    let waits =
        need == Need::Wait && VIEWS.with(|v| v.borrow().get(&cell.cell).is_some_and(|c| c.fresh.running.is_none()));
    if need == Need::Refresh || waits {
        VIEWS.with(|v| v.borrow_mut().entry(cell.cell).or_default().fresh.start(start, waits));
        let (env2, cell2) = (env.clone(), cell.clone());
        let task = async move {
            let done =
                graftyard_lookup::within(std::time::Duration::from_millis(ABANDON_MS), refresh(&env2, &cell2, &anchor))
                    .await;
            VIEWS.with(|v| {
                let mut v = v.borrow_mut();
                let c = v.entry(cell2.cell).or_default();
                match done {
                    Some(Ok(())) => c.fresh.ok(start),
                    Some(Err(e)) => {
                        c.fresh.failed(graftyard_lookup::now_ms());
                        c.last_error = Some(e);
                    }
                    None => {
                        c.fresh.failed(graftyard_lookup::now_ms());
                        c.last_error = Some(format!("the cell's view did not answer within {ABANDON_MS} ms"));
                    }
                }
            });
        };
        ctx.wait_until(task);
    }
    // A request waits only while the refresh it started, or another waited one, runs, and VIEW_CALL_MS at most.
    while graftyard_lookup::now_ms() < start + VIEW_CALL_MS
        && VIEWS.with(|v| matches!(v.borrow().get(&cell.cell).and_then(|c| c.fresh.running), Some((_, true))))
    {
        Delay::from(std::time::Duration::from_millis(10)).await;
    }
    VIEWS.with(|v| {
        let mut v = v.borrow_mut();
        let c = v.entry(cell.cell).or_default();
        c.fresh.detach();
        c.replica.pin(Script::Edge).map(|p| (script.to_string(), p))
    })
}

/// One refresh of `cell`'s view: pages from the cell edge's `VIEW_PATH`, each signed as a front call and replayed
/// through the group's own `check` against the cell's anchor (`Replica::extend`), until a page adds nothing or the
/// replica holds the count the cell named.
async fn refresh(env: &Env, cell: &Cell, anchor: &Anchor) -> std::result::Result<(), String> {
    let seed = graftyard_lookup::ring::seed(env).await.map_err(|e| e.to_string())?;
    for _ in 0..PAGES {
        let from = VIEWS.with(|v| v.borrow().get(&cell.cell).map_or(0, |c| c.replica.count()));
        let path = format!("{VIEW_PATH}?from={from}");
        let call = CellCall { method: "GET", authority: &cell.host, path_and_query: &path, client: "" };
        let signed = ring::sign_cell(&seed, &cell.host, now(), &call);
        let headers = Headers::new();
        headers.set(ring::KEY_HEADER, &signed.key.hex()).map_err(|e| e.to_string())?;
        headers.set(ring::AT_HEADER, &signed.at.0.to_string()).map_err(|e| e.to_string())?;
        headers.set(ring::SIG_HEADER, &signed.sig).map_err(|e| e.to_string())?;
        headers.set(AUTHORITY_HEADER, &cell.host).map_err(|e| e.to_string())?;
        headers.set(CLIENT_HEADER, "").map_err(|e| e.to_string())?;
        let mut init = RequestInit::new();
        init.with_method(Method::Get).with_headers(headers);
        let to = format!("{}{path}", graftyard_lookup::ring::origin(&cell.host));
        let req = Request::new_with_init(&to, &init).map_err(|e| e.to_string())?;
        let mut res = Fetch::Request(req).send().await.map_err(|e| e.to_string())?;
        if res.status_code() != 200 {
            let body = res.text().await.unwrap_or_default();
            return Err(format!(
                "cell {}: {} {}",
                cell.cell,
                res.status_code(),
                body.chars().take(200).collect::<String>()
            ));
        }
        let v: Value = res.json().await.map_err(|e| e.to_string())?;
        let count = v["count"].as_u64().ok_or("the cell's page has no count")?;
        let page: Vec<(Vec<u8>, Timestamp)> = v["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| Some((graftyard_lookup::unhex(e[0].as_str()?)?, Timestamp(e[1].as_u64()?))))
            .collect();
        let applied = VIEWS.with(|w| {
            let mut w = w.borrow_mut();
            w.entry(cell.cell).or_default().replica.extend(anchor, from, &page)
        });
        let held = VIEWS.with(|v| v.borrow().get(&cell.cell).map_or(0, |c| c.replica.count()));
        match applied {
            Err(e) => return Err(format!("cell {}: refused its page at {from}: {}: {e}", cell.cell, e.variant())),
            Ok(0) => return Ok(()),
            Ok(_) if held >= count => return Ok(()),
            Ok(_) => {}
        }
    }
    Ok(())
}

/// A cell edge's answer to the front's verified `VIEW_PATH` call: one page of the cell's `Release` entries from
/// `?from=`, as a member's `/view` answers it (`graftyard_lookup::view::page`), or 503 when no member answered. The
/// edge's own view is brought up first (`view::ensure`), so a warm isolate asks its genesis record's members and reads
/// no registry row.
pub(crate) async fn view(
    env: &Env,
    ctx: &Context,
    sites: &graftyard_types::SiteTable,
    anchor: Option<&Anchor>,
    url: &Url,
) -> Result<Response> {
    let Some(anchor) = anchor else { return Response::error("cell view: this edge has no trust anchor", 503) };
    let b = graftyard_lookup::Bindings { env, sites };
    graftyard_lookup::view::ensure(&b, anchor, Some(ctx)).await;
    let from = url.query_pairs().find(|(k, _)| k == "from").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    match graftyard_lookup::view::page(&b, from).await {
        Ok(v) => Response::from_json(&v),
        Err(e) => Response::error(format!("cell view: {e}"), 503),
    }
}

/// The cells of a front edge, from `GRAFTYARD_CELL` (its own cell bits) and `GRAFTYARD_CELLS`. `None` for every other
/// edge.
pub(crate) fn front(env: &Env) -> Option<Cells> {
    let cells: Vec<Cell> = serde_json::from_str(&env.var("GRAFTYARD_CELLS").ok()?.to_string()).ok()?;
    let own = env.var("GRAFTYARD_CELL").ok().and_then(|v| v.to_string().parse().ok()).unwrap_or(0);
    (!cells.is_empty()).then_some(Cells { own, cells })
}

/// The cell a front request belongs to, or `None` for one the front serves itself. `Err` is a read that did not
/// answer, which the front answers 503.
pub(crate) async fn route(
    c: &Ctx<'_>,
    cells: &Cells,
    req: &Request,
    endpoint: Option<Endpoint<'_>>,
    path: &str,
) -> std::result::Result<Option<Cell>, String> {
    let Some(key) = graftyard_wire::cell::cell_key(endpoint, path) else { return Ok(None) };
    let by_owner = |owner: AccountId| async move {
        let record = crate::placement(c, owner).await?;
        Ok::<_, String>(record.and_then(|r| cells.by_record(c.sites, &r).cloned()))
    };
    match key {
        CellKey::Login(login) => match crate::account_of(c, login).await? {
            Some(owner) => by_owner(owner).await,
            None => Ok(None),
        },
        CellKey::Repo(id) => Ok(cells.by_id(id).cloned()),
        CellKey::Account(id) if cells.front_id(id) => by_owner(AccountId(DbId(id))).await,
        CellKey::Account(id) => Ok(cells.by_id(id).cloned()),
        CellKey::Installation(id) if cells.front_id(id) => {
            let row = installation_owner(c, id).await?;
            match row {
                Some(owner) => by_owner(owner).await,
                None => Ok(None),
            }
        }
        CellKey::Installation(id) => Ok(cells.by_id(id).cloned()),
        CellKey::Caller => match crate::authenticate_only(c, req).await.map_err(|e| e.to_string())? {
            Some(who) => match who.actor {
                graftyard_identity::Actor::User(u) | graftyard_identity::Actor::SiteAdmin(u) => by_owner(u.0).await,
                graftyard_identity::Actor::App { installation, .. } if cells.front_id(installation.0.0) => {
                    match installation_owner(c, installation.0.0).await? {
                        Some(owner) => by_owner(owner).await,
                        None => Ok(None),
                    }
                }
                graftyard_identity::Actor::App { installation, .. } => Ok(cells.by_id(installation.0.0).cloned()),
                graftyard_identity::Actor::Anonymous => Ok(None),
            },
            None => Ok(None),
        },
    }
}

/// The installation's owner, from its row on the front's `Names` (`RegisterInstallation`).
async fn installation_owner(c: &Ctx<'_>, id: i64) -> std::result::Result<Option<AccountId>, String> {
    let i = graftyard_identity::InstallationId(DbId(id));
    let chain = ChainId::Names(graftyard_identity::name_shard(&graftyard_identity::NameKey::Installation(i)));
    let v = crate::system_read(c, chain, json!({ "installation": id })).await?;
    let row: Option<(graftyard_identity::AppId, AccountId)> =
        serde_json::from_value(v["installation"].clone()).map_err(|e| e.to_string())?;
    Ok(row.map(|(_, owner)| owner))
}

/// The client's request, sent on to `cell`'s edge, signed, with its body streamed through and the cell's edge pinned
/// while the cell's view holds an `EdgePointer` (`pin`); a client's own override header is never passed on. The
/// cell's answer as it came, with the front's `x-ratelimit-*` headers (`limits`) in place of any the cell sent.
pub(crate) async fn forward(
    env: &Env,
    ctx: &Context,
    cell: &Cell,
    req: Request,
    limits: &[(&str, String)],
) -> Result<Response> {
    let pinned = pin(env, ctx, cell).await;
    let url = req.url()?;
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let authority = url.host_str().unwrap_or_default().to_owned();
    let client = req.headers().get("cf-connecting-ip")?.unwrap_or_default();
    let method = req.method();
    let call = CellCall { method: method.as_ref(), authority: &authority, path_and_query: &path, client: &client };
    let signed = ring::sign_cell(&graftyard_lookup::ring::seed(env).await?, &cell.host, now(), &call);
    let headers = Headers::new();
    for (k, v) in req.headers().entries().filter(|(k, _)| k != "host" && k != "content-length" && k != OVERRIDE_HEADER)
    {
        headers.set(&k, &v)?;
    }
    if let Some((script, v)) = &pinned {
        headers.set(OVERRIDE_HEADER, &graftyard_release::view::version_override(script, *v))?;
    }
    headers.set(ring::KEY_HEADER, &signed.key.hex())?;
    headers.set(ring::AT_HEADER, &signed.at.0.to_string())?;
    headers.set(ring::SIG_HEADER, &signed.sig)?;
    headers.set(AUTHORITY_HEADER, &authority)?;
    headers.set(CLIENT_HEADER, &client)?;
    let mut init = RequestInit::new();
    init.with_method(method.clone()).with_headers(headers).with_redirect(RequestRedirect::Manual);
    if !matches!(method, Method::Get | Method::Head) {
        init.with_body(req.inner().body().map(Into::into));
    }
    let to = format!("{}{path}", graftyard_lookup::ring::origin(&cell.host));
    let res = Fetch::Request(Request::new_with_init(&to, &init)?).send().await?;
    // The answer's headers are immutable; a copy passes it on with its body unread.
    let status = res.status_code();
    let h = Headers::new();
    for (k, v) in res.headers().entries().filter(|(k, _)| !k.starts_with("x-ratelimit-")) {
        h.set(&k, &v)?;
    }
    for (k, v) in limits {
        h.set(k, v)?;
    }
    Ok(Response::from_body(res.body().clone())?.with_status(status).with_headers(h))
}

/// What a cell's edge does with a request: serve it as sent, serve it as the front's signed call for the client, or
/// refuse it.
pub(crate) enum Arrival {
    Plain,
    /// The client's authority and address, verified.
    Front {
        authority: String,
        client: String,
    },
    /// The front's verified read of this cell's `Release` view (`VIEW_PATH`), signed for this cell's own host.
    View,
    Refused(String),
}

/// Checks a request's cell headers on a cell's edge, whose install host is `host`. A request without them, or on any
/// other edge, is `Plain`.
pub(crate) fn arrival(
    env: &Env,
    ctx: &Context,
    sites: &graftyard_types::SiteTable,
    anchor: Option<&graftyard_release::Anchor>,
    host: &str,
    req: &Request,
    url: &Url,
) -> Result<Arrival> {
    if env.var("GRAFTYARD_CELL").is_err() || env.var("GRAFTYARD_CELLS").is_ok() {
        return Ok(Arrival::Plain);
    }
    let h = |n: &str| req.headers().get(n).ok().flatten();
    if h(ring::SIG_HEADER).is_none() && h(AUTHORITY_HEADER).is_none() {
        return Ok(Arrival::Plain);
    }
    let me = match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    };
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let (authority, client) = (h(AUTHORITY_HEADER).unwrap_or_default(), h(CLIENT_HEADER).unwrap_or_default());
    let method = req.method();
    let call = CellCall { method: method.as_ref(), authority: &authority, path_and_query: &path, client: &client };
    let keys = graftyard_lookup::ring::listed(env, sites, anchor, Some(ctx));
    let checked = ring::verify_cell(
        h(ring::KEY_HEADER).as_deref(),
        h(ring::AT_HEADER).as_deref(),
        h(ring::SIG_HEADER).as_deref(),
        &me,
        &call,
        Timestamp(now().0),
        |k| keys.contains(k),
    );
    // Only the install's host or one of its isolation subdomains, never this cell's own, except the view read, which
    // is the front's own call to this cell and no client's.
    let serves = authority == host
        || ["raw", "codeload", "uploads", "objects"].iter().any(|s| authority == format!("{s}.{host}"));
    let view = authority == me && url.path() == VIEW_PATH && method == Method::Get;
    // Test installs only: the version override each verified call carried, which cellbed reads from the log.
    #[cfg(feature = "test-faults")]
    if checked.is_ok() {
        console_log!("cellcall path={} override={}", url.path(), h(OVERRIDE_HEADER).unwrap_or_else(|| "none".into()));
    }
    Ok(match checked {
        Ok(_) if view => Arrival::View,
        Ok(_) if serves => Arrival::Front { authority, client },
        Ok(_) => Arrival::Refused(format!("cell: {authority} is not the install's host")),
        Err(e) => Arrival::Refused(format!("cell: {e}")),
    })
}

/// The front's signed call as the client sent it: on the install's host, with the client's address, and none of the
/// cell headers.
pub(crate) fn as_client(req: &Request, url: &Url, authority: &str, client: &str) -> Result<(Request, Url)> {
    let mut u = url.clone();
    u.set_host(Some(authority)).map_err(|e| Error::RustError(e.to_string()))?;
    let _ = u.set_port(None);
    let _ = u.set_scheme("https");
    let headers = Headers::new();
    for (k, v) in req.headers().entries() {
        if ![ring::KEY_HEADER, ring::AT_HEADER, ring::SIG_HEADER, AUTHORITY_HEADER, CLIENT_HEADER, "cf-connecting-ip"]
            .contains(&k.as_str())
        {
            headers.set(&k, &v)?;
        }
    }
    if !client.is_empty() {
        headers.set("cf-connecting-ip", client)?;
    }
    let method = req.method();
    let mut init = RequestInit::new();
    init.with_method(method.clone()).with_headers(headers);
    if !matches!(method, Method::Get | Method::Head) {
        init.with_body(req.inner().body().map(Into::into));
    }
    Ok((Request::new_with_init(u.as_str(), &init)?, u))
}
