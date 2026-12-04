//! Managed cells at the edge (`design/DESIGN.md`, Shape, "Managed cells"; `decisions/DECISIONS.md`, "`front-cells`").
//!
//! **The front.** An edge whose `GRAFTYARD_CELLS` names cells is the front account's. A request that belongs to an
//! owner (`graftyard_wire::cell::cell_key`) goes to that owner's cell: by a `DbId`'s cell bits when it names one, else
//! by the owner's `Placement` row on the front's `Names`, whose home site the front's `GRAFTYARD_SITES` lists in the
//! cell's account. The front sends the client's request on to the cell's edge at `https://{host}{path}`, signed with
//! the front's ring seed (`graftyard_release::ring::sign_cell`), with the body streamed through unread, and passes the
//! answer back as it came. The rest (`/meta`, `/rate_limit`, OAuth, the front's own `Release` routes) it serves itself.
//! With rate limits on, the front counts every REST and GraphQL request, forwarded or not, in its own account's
//! `RateCounter` objects (`design/DESIGN.md`, "Deployment modes", derived stores), so a caller has one window whatever
//! cells it reaches; a cell's edge runs with them off.
//!
//! **The cell.** A cell's edge (`GRAFTYARD_CELL` set, no `GRAFTYARD_CELLS`) takes a request that carries the cell
//! headers only when its signature verifies under a key the `Release` view's `Keys.ring` lists (the front's sites'
//! keys, which the cell's table holds as `Https` sites) and it names the install's host (`HOST`, which a cell's edge
//! shares with the front), and serves it as if the client had sent it there: the URL's host becomes the signed
//! authority and the client's address the signed one. A request whose cell headers do not verify answers 401; one
//! without them (an in-cell caller over a binding) is served as before.

use graftyard_release::ring::{self, AUTHORITY_HEADER, CLIENT_HEADER, CellCall};
use graftyard_types::{AccountId, ChainId, DbId, Timestamp};
use graftyard_wire::Endpoint;
use graftyard_wire::cell::{Cell, CellKey, Cells};
use serde_json::json;
use worker::*;

use crate::{Ctx, now};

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

/// The client's request, sent on to `cell`'s edge, signed, with its body streamed through; the cell's answer as it
/// came, with the front's `x-ratelimit-*` headers (`limits`) in place of any the cell sent.
pub(crate) async fn forward(env: &Env, cell: &Cell, req: Request, limits: &[(&str, String)]) -> Result<Response> {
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
    for (k, v) in req.headers().entries().filter(|(k, _)| k != "host" && k != "content-length") {
        headers.set(&k, &v)?;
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
    // Only the install's host or one of its isolation subdomains, never this cell's own.
    let serves = authority == host
        || ["raw", "codeload", "uploads", "objects"].iter().any(|s| authority == format!("{s}.{host}"));
    Ok(match checked {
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
