//! `POST /api/graftyard/v1/lifeboat/tokens` (`design/DESIGN.md`, Shape, "Lifeboat feed"; `decisions/DECISIONS.md`,
//! "`lifeboat-revoke`"): `{"host": ...}` under the developer's own token mints a `lifeboat:read` token for a
//! registered lifeboat. The edge verifies the developer and commits `StoreLifeboat` as the operator on
//! `lifeboat_shard(account)`, one group write and no Cloudflare API call. The entry revokes every earlier lifeboat
//! token of the developer. Answers 503 until `FormatsEnable` (the test edge's `FORMATS_ENABLED`) enabled 0x11.5.

use graftyard_identity::{Actor, OpaqueToken, TOKENS_FORMAT_V5, TokenKind, lifeboat_shard};
use graftyard_types::ChainId;
use graftyard_wire::Reply;
use serde_json::{Value, json};
use worker::*;

use crate::Ctx;
use crate::ident::commit_system;

pub const TOKENS_PATH: &str = "/api/graftyard/v1/lifeboat/tokens";

/// Draws a `ghp_` whose hash lands on `lifeboat_shard(account)`: one shard in 3,072, about 3,072 draws.
fn draw(account: graftyard_types::AccountId) -> Option<OpaqueToken> {
    let rand = || u64::from_le_bytes(crate::rand10()[..8].try_into().expect("8"));
    let (s, _) = graftyard_identity::draw_secret_on(rand, lifeboat_shard(account), 200_000)?;
    OpaqueToken::new(TokenKind::Pat, s)
}

pub async fn mint(c: &Ctx<'_>, req: &mut Request) -> Result<Reply> {
    if req.method() != Method::Post {
        return Ok(Reply::error(405, "Method Not Allowed", "rest"));
    }
    if !c.cfg.enabled.contains(&TOKENS_FORMAT_V5) {
        return Ok(crate::api::unavailable(
            "lifeboat tokens need record format 17.5, which FormatsEnable has not enabled",
        ));
    }
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", "rest"));
    };
    let Actor::User(me) = who.actor else { return Ok(Reply::error(403, "Forbidden", "rest")) };
    let body: Value = req.json().await.unwrap_or(Value::Null);
    let Some(host) = body["host"].as_str() else { return Ok(Reply::error(422, "host is required", "rest")) };
    let Some(anchor) = c.anchor else { return Ok(crate::api::unavailable("no trust anchor")) };
    Box::pin(graftyard_lookup::view::ensure(&c.bindings(), &anchor, Some(c.ctx))).await;
    let registered = || graftyard_lookup::view::with(|r| r.fold.lifeboats.contains_key(host));
    // A host the cached view does not hold gets one more look after a refresh, as a signer does on the release
    // endpoint: its `LifeboatAdd` may have committed since.
    if !registered() {
        Box::pin(graftyard_lookup::view::refresh_now(&c.bindings(), &anchor)).await;
    }
    if !registered() {
        return Ok(Reply::error(422, &format!("no lifeboat {host} is registered"), "rest"));
    }
    let Some(tok) = draw(me.0) else { return Ok(crate::api::unavailable("no token landed on the lifeboat shard")) };
    let cmd = json!({ "cred": { "account": null, "key": null },
        "op": { "StoreLifeboat": { "hash": tok.hash(), "account": me.0 } } });
    let done = match commit_system(c, ChainId::Tokens(tok.shard()), cmd).await {
        Ok(d) => d,
        Err(x) => return Ok(x),
    };
    if let Some(e) = done.pointer("/refused/err") {
        return Ok(Reply::json(422, json!({ "message": format!("the token was refused: {e}") })));
    }
    Ok(Reply::json(201, json!({ "token": tok.text(), "host": host })))
}

// ---- the lifeboat's front (`decisions/DECISIONS.md`, "`lifeboat-bundle`") ----
//
// The same edge build, run in the lifeboat bundle with `GRAFTYARD_LIFEBOAT=1`: every member call reaches the chain's
// one local learner (`graftyard_lookup::set_lifeboat`), so the edge's own read routes answer from the copy. Writes
// answer 503, a token is a caller only through its `LifeboatRead` row, and every response carries the copy's lag.

/// Whether this edge is the lifeboat's front (`GRAFTYARD_LIFEBOAT=1`).
pub fn mode(env: &Env) -> bool {
    env.var("GRAFTYARD_LIFEBOAT").is_ok_and(|v| v.to_string() == "1")
}

/// Whether the lifeboat's front serves `method` on `path` with `query`: a read, a git fetch's POST, or a GraphQL query
/// (a mutation is refused once parsed, `refuses_graphql`). Never a write, the export endpoints, the release endpoint,
/// a token mint, or a test route: the lifeboat is read-only, and it is no export source. Neither leg of a push: the
/// POST, and the GET of its advertisement (`info/refs?service=git-receive-pack`), which would otherwise reach
/// `receive_pack_stream` and read the refs from the copy for a push the lifeboat could never take.
pub fn serves(method: &str, path: &str, query: &str) -> bool {
    let off = [
        graftyard_git::export::EXPORT_PREFIX,
        crate::release::ENTRIES_PATH,
        crate::release::ERRORS_PATH,
        TOKENS_PATH,
        "/_bed/",
    ];
    if off.iter().any(|p| path.starts_with(p)) {
        return false;
    }
    if path.ends_with("/info/refs") && query.split('&').any(|kv| kv == "service=git-receive-pack") {
        return false;
    }
    match method {
        "GET" | "HEAD" => true,
        "POST" => path.ends_with("/git-upload-pack") || path == "/api/graphql",
        _ => false,
    }
}

/// The answer to a request the lifeboat does not serve, as GitHub answers a write it cannot take: 503 with no
/// `Retry-After`, so git stops instead of retrying a push that cannot land here.
pub fn read_only(c: &Ctx<'_>, path: &str) -> Result<Response> {
    if path.ends_with("/git-receive-pack") || path.ends_with("/info/refs") {
        return crate::text(c.rid, 503, "the lifeboat is read-only\n");
    }
    crate::agents::respond(c, Reply::error(503, "the lifeboat is read-only", "rest"))
}

/// The caller of a lifeboat request: the account of the token's `LifeboatRead` row on its own `Tokens` shard
/// (`{"lifeboat": hash}`), and never a `Stored` row's, so a main-host token is no caller here (D1).
pub async fn principal(c: &Ctx<'_>, t: &str) -> Result<Option<graftyard_identity::Principal>> {
    let Ok(tok) = OpaqueToken::parse(t) else { return Ok(None) };
    let hash = tok.hash();
    let q = json!({ "lifeboat": graftyard_types::Digest(hash).hex() });
    let v = crate::system_read(c, ChainId::Tokens(tok.shard()), q).await.map_err(Error::RustError)?;
    Ok(v["lifeboat"].as_i64().map(|a| graftyard_identity::Principal {
        actor: Actor::User(graftyard_identity::UserId(graftyard_types::AccountId(graftyard_types::DbId(a)))),
        scopes: graftyard_identity::ScopeSet(1),
        credential: graftyard_identity::Credential::Stored(hash),
        sso_orgs: smallvec::SmallVec::new(),
    }))
}

/// The copy's status from the puller (`PULLER`, `crate::lifeboat` of the site build), or `None` if it did not answer.
pub async fn status(env: &Env) -> Option<graftyard_lifeboat::status::LifeboatStatus> {
    let stub = env.durable_object("PULLER").ok()?.get_by_name(graftyard_lifeboat::PULLER_OBJECT).ok()?;
    let mut r = stub.fetch_with_str("https://puller/status").await.ok()?;
    let v: Value = r.json().await.ok()?;
    let decoder = graftyard_types::Digest::parse_hex(v["decoder"].as_str()?)?;
    let at = v["current_at"].as_u64().unwrap_or(0);
    Some(graftyard_lifeboat::status::LifeboatStatus::at(graftyard_types::ReleaseId(decoder.0), at, crate::now().0))
}

/// A git read on the lifeboat (`decisions/DECISIONS.md`, "`lifeboat-clone`"): `upload-pack`, `ls-refs` included, or
/// with `advertise` the v0 advertisement, answered by `graft-git` on `GIT_URL` once the puller says the network serves
/// (`GET /git?net=`, with `&repo=` for a fork). Refs and pack both come from `graft-git`, whose refs move only after
/// their packs are in, so an answer is older than the copy at worst and never names an object it cannot send. A fork's
/// fetch reads its own namespace, and a root's beside forks hides theirs: the puller names the view
/// (`graftyard_lifeboat::git::view`) and the call to `graft-git` carries it. Not ready: 503 with `Retry-After` and
/// why; a halted copy: 503 with none; `graft-git` down or full: 503 with a short `Retry-After`. The lag header is the
/// git copy's (`stamp` keeps the larger).
pub async fn git(
    c: &Ctx<'_>,
    net: graftyard_types::NetworkId,
    repo: graftyard_types::RepoId,
    proto: &str,
    body: Option<Vec<u8>>,
    content_type: &str,
) -> Result<Response> {
    let busy = |why: &str, retry: Option<u32>| -> Result<Response> {
        let r = crate::text(c.rid, 503, &format!("lifeboat: {why}\n"))?;
        if let Some(s) = retry {
            r.headers().set("retry-after", &s.to_string())?;
        }
        Ok(r)
    };
    let stub = c.env.durable_object("PULLER")?.get_by_name(graftyard_lifeboat::PULLER_OBJECT)?;
    let fork = graftyard_git::shard::refns(repo, net).map(|f| format!("&repo={}", f.0.0)).unwrap_or_default();
    let ready = match stub.fetch_with_str(&format!("https://puller/git?net={}{fork}", net.0.0)).await {
        Ok(mut r) if r.status_code() == 200 => r.json::<graftyard_lifeboat::git::Ready>().await.ok(),
        _ => None,
    };
    let (lag_ms, view) = match ready {
        Some(graftyard_lifeboat::git::Ready::Ready { lag_ms, view, .. }) => (lag_ms, view),
        Some(graftyard_lifeboat::git::Ready::NotReady { why, retry_s }) => return busy(&why, Some(retry_s)),
        Some(graftyard_lifeboat::git::Ready::Halted) => return busy("this repository's copy halted", None),
        None => return busy("the puller does not answer", Some(graftyard_lifeboat::git::DOWN_RETRY_S)),
    };
    let base = c.env.var("GIT_URL")?.to_string();
    let path = if body.is_some() { "upload-pack" } else { "info-refs" };
    let h = Headers::new();
    h.set("git-protocol", proto)?;
    let mut init = RequestInit::new();
    init.with_method(if body.is_some() { Method::Post } else { Method::Get }).with_headers(h);
    if let Some(b) = &body {
        init.with_body(Some(js_sys::Uint8Array::from(b.as_slice()).into()));
    }
    let url = format!("{}/{path}?net={}{view}", base.trim_end_matches('/'), net.0.0);
    let mut r = match Fetch::Request(Request::new_with_init(&url, &init)?).send().await {
        Ok(r) => r,
        Err(_) => return busy("graft-git does not answer", Some(graftyard_lifeboat::git::DOWN_RETRY_S)),
    };
    match r.status_code() {
        200 => {}
        // Between the puller's answer and this call a rebuild began: no repository, for now.
        404 => {
            return busy(
                "the git copy is rebuilding this repository",
                Some(graftyard_lifeboat::git::NOT_READY_RETRY_S),
            );
        }
        429 => return busy("graft-git is serving its most fetches at once", Some(2)),
        s => {
            let why = r.text().await.unwrap_or_default();
            return busy(
                &format!("graft-git answered {s}: {}", why.trim()),
                Some(graftyard_lifeboat::git::DOWN_RETRY_S),
            );
        }
    }
    let out = crate::git_headers(c.rid, content_type)?;
    out.set(graftyard_lifeboat::status::LAG_HEADER, &lag_ms.div_ceil(1000).to_string())?;
    Ok(Response::from_body(r.body().clone())?.with_headers(out))
}

/// `res` with the lag header, and for `/api/v3/meta` the status beside GitHub's own fields. A copy whose puller does
/// not answer reads as never current (`LifeboatStatus::at` from 0), so no reader takes it for fresh.
pub async fn stamp(env: &Env, res: Response, path: &str) -> Result<Response> {
    let st = status(env).await.unwrap_or_else(|| {
        graftyard_lifeboat::status::LifeboatStatus::at(graftyard_types::ReleaseId([0; 32]), 0, crate::now().0)
    });
    let headers = res.headers().clone();
    // A git answer carries its git copy's lag (`git`), which the copy's own may not exceed.
    let had = headers.get(graftyard_lifeboat::status::LAG_HEADER)?.and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let lag = st.header().parse::<u64>().unwrap_or(0).max(had);
    headers.set(graftyard_lifeboat::status::LAG_HEADER, &lag.to_string())?;
    let status = res.status_code();
    if path == "/api/v3/meta" && status == 200 {
        let mut res = res;
        let mut v: Value = res.json().await?;
        if let (Some(o), Value::Object(m)) = (v.as_object_mut(), st.meta()) {
            o.extend(m);
        }
        return Ok(Response::from_json(&v)?.with_status(status).with_headers(headers));
    }
    Ok(Response::from_body(res.body().clone())?.with_status(status).with_headers(headers))
}

#[cfg(test)]
mod tests {
    use super::serves;

    #[test]
    fn the_lifeboat_front_serves_reads_and_fetches_and_nothing_else() {
        for (m, p) in [
            ("GET", "/api/v3/repos/o/r/pulls"),
            ("HEAD", "/api/v3/meta"),
            ("GET", "/o/r.git/info/refs?service=git-upload-pack"),
            ("POST", "/o/r.git/git-upload-pack"),
            ("POST", "/api/graphql"),
        ] {
            let (p, q) = p.split_once('?').unwrap_or((p, ""));
            assert!(serves(m, p, q), "{m} {p}?{q}");
        }
        for (m, p) in [
            ("POST", "/api/v3/repos/o/r/issues"),
            ("PATCH", "/api/v3/repos/o/r/pulls/1"),
            ("DELETE", "/api/v3/repos/o/r"),
            ("PUT", "/api/v3/repos/o/r/pulls/1/merge"),
            ("POST", "/o/r.git/git-receive-pack"),
            ("GET", "/o/r.git/info/refs?service=git-receive-pack"),
            ("HEAD", "/o/r/info/refs?x=1&service=git-receive-pack"),
            ("GET", "/api/graftyard/v1/export/batches"),
            ("GET", "/api/graftyard/v1/export/chains/ids/entries?from=1"),
            ("POST", "/api/graftyard/v1/release/entries"),
            ("POST", "/api/graftyard/v1/lifeboat/tokens"),
            ("GET", "/_bed/status"),
        ] {
            let (p, q) = p.split_once('?').unwrap_or((p, ""));
            assert!(!serves(m, p, q), "{m} {p}?{q}");
        }
    }
}
