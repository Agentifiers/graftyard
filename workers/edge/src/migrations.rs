//! GHES 3.22's `rest:migrations`, the 11 export routes (`build/BUILD-PLAN.md`, M7-WP6 piece 2b;
//! `graftyard_git::migrations` holds the rules, `graftyard_api::migrations` the replies):
//!
//! - `GET` and `POST /orgs/{org}/migrations`, `GET /orgs/{org}/migrations/{id}`, `GET` and `DELETE .../archive`,
//!   `DELETE .../repos/{repo}/lock`, `GET .../repositories`; and `GET` and `POST /user/migrations`,
//!   `GET /user/migrations/{id}/archive` and `.../repositories`.
//! - **Who.** An org's routes are its admins' (404 for anyone else, as GHES hides an org's migrations); `/user`'s are the
//!   token's user's own. A start names repositories the owner owns and the caller administers; any other is 404.
//! - **Store.** Each export is one status object and its archive under `migration/<owner>/<id>/` in the owner's home
//!   bucket, through the R2 binding (`home_bucket`). No chain holds a migration, and nothing here calls the
//!   Cloudflare API.
//! - **Run.** The start answers 201 `pending` and exports after the reply (`waitUntil`): `exporting`, each repository's
//!   tiers, its whole history from the git cache shard and its files from the blob store (`file_data`), the archive,
//!   then `exported`, or `failed` (any read after `DEAD_MS` fails a run that died).
//! - **Lock.** `lock_repositories: true` is 422, a feature this install lacks (F283); the unlock route answers 204,
//!   since no repository is ever locked.
//! - **Off** unless `GRAFTYARD_MIGRATIONS` is `1`: every route answers 404 then, as before, so no reply changes for an
//!   install that has not turned exports on.

use graftyard_api::migrations as wire;
use graftyard_git::host::R2;
use graftyard_git::migrations::{self as mig, ExportOwner, ExportRepo, ExportTeam, Refused, Status};
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_identity::{AccountKind, Actor, AuthzFold, AuthzRead, Principal, UserId};
use graftyard_types::{AccountId, Timestamp};
use graftyard_wire::{Host, Page, Reply};
use serde_json::Value;
use worker::*;

use crate::Ctx;

/// Whether this edge serves exports: only where its `GRAFTYARD_MIGRATIONS` is `1`.
pub fn served(env: &Env) -> bool {
    env.var("GRAFTYARD_MIGRATIONS").is_ok_and(|v| v.to_string() == "1")
}

/// The routes this module answers, by method and path segments.
pub fn ours(m: &Method, segs: &[&str]) -> bool {
    matches!(
        (m, segs),
        (Method::Get | Method::Post, ["orgs", _, "migrations"])
            | (Method::Get, ["orgs", _, "migrations", _])
            | (Method::Get | Method::Delete, ["orgs", _, "migrations", _, "archive"])
            | (Method::Delete, ["orgs", _, "migrations", _, "repos", _, "lock"])
            | (Method::Get, ["orgs", _, "migrations", _, "repositories"])
            | (Method::Get | Method::Post, ["user", "migrations"])
            | (Method::Get, ["user", "migrations", _, "archive" | "repositories"])
    )
}

/// The owner's home bucket: its `Placement` record's home site's `BUCKET_<n>`, as an Actions shard's
/// (`artifacts::home_bucket`), without an Actions chain. `Ok(None)` when the owner has no `Placement` row, an owner
/// that does not exist here, which every route answers 404 as GHES hides one; `Err` when the row could not be read.
async fn home_bucket(c: &Ctx<'_>, owner: AccountId) -> std::result::Result<Option<Bucket>, String> {
    #[cfg(feature = "test-faults")]
    if c.env.var("GRAFTYARD_BED_TWIRP").is_ok_and(|v| v.to_string() == "1") {
        return c.env.bucket("BED_ARTIFACTS").map(Some).map_err(|e| e.to_string());
    }
    let Some(record) = crate::placement(c, owner).await? else { return Ok(None) };
    c.env.bucket(&format!("BUCKET_{}", record.home.0)).map(Some).map_err(|e| e.to_string())
}

/// The download's answer before the ticket: 404 for an owner with no `Placement` row, 503 for a read that failed.
fn bucket_status<B>(b: &std::result::Result<Option<B>, String>) -> Option<u16> {
    match b {
        Ok(Some(_)) => None,
        Ok(None) => Some(404),
        Err(_) => Some(503),
    }
}

/// The owner a route names, once the caller may act for it.
struct Owner {
    id: AccountId,
    login: String,
    /// `Some(login)` for an org's routes.
    org: Option<String>,
    authz: AuthzFold,
}

pub async fn route(c: &Ctx<'_>, req: &mut Request, segs: &[&str], query: &str) -> Result<Reply> {
    let Some(who) = crate::authenticate(c, req).await? else {
        return Ok(Reply::error(401, "Requires authentication", "rest"));
    };
    let Actor::User(me) = who.actor else {
        return Ok(Reply::error(403, "Resource not accessible by integration", "rest"));
    };
    let Ok(host) = Host::new(&c.cfg.host, false) else { return Ok(crate::api::unavailable("host")) };
    let owner = match segs {
        ["orgs", org, ..] => match org_owner(c, org, me).await {
            Ok(o) => o,
            Err(r) => return Ok(r),
        },
        _ => {
            let Some(login) = crate::ident::login(c, me.0).await else {
                return Ok(crate::api::unavailable("the user's login did not answer; retry"));
            };
            match crate::ident::authz_of(c, me.0).await {
                Ok(Some(authz)) => Owner { id: me.0, login, org: None, authz },
                Ok(None) => return Ok(Reply::not_found()),
                Err(e) => return Ok(crate::api::unavailable(&e)),
            }
        }
    };
    let bucket = match home_bucket(c, owner.id).await {
        Ok(Some(b)) => R2(b),
        Ok(None) => return Ok(Reply::not_found()),
        Err(e) => return Ok(crate::api::unavailable(&e)),
    };
    let now = crate::now();
    let exclude_repos = query.split('&').any(|kv| kv == "exclude=repositories" || kv == "exclude%5B%5D=repositories");
    let id = |s: &str| s.parse::<i64>().ok().filter(|i| *i > 0);
    let r = match (req.method(), segs) {
        (Method::Post, ["orgs", _, "migrations"] | ["user", "migrations"]) => {
            let body: Value = serde_json::from_slice(&req.bytes().await.unwrap_or_default()).unwrap_or(Value::Null);
            start(c, &host, &bucket, &owner, &who, me, &body, now).await
        }
        (Method::Get, ["orgs", _, "migrations"] | ["user", "migrations"]) => {
            let page = Page::parse(query);
            match mig::list(&bucket, owner.id, now).await {
                Ok(all) => {
                    let me_json = owner_json(c, &owner);
                    let got: Vec<Value> = all
                        .iter()
                        .skip(page.skip())
                        .take(page.per_page)
                        .map(|s| wire::migration(&host, s, owner.org.as_deref(), me_json.clone(), exclude_repos))
                        .collect();
                    Reply::json(200, Value::Array(got))
                }
                Err(e) => crate::api::unavailable(&e.0),
            }
        }
        (method, ["orgs", _, "migrations", n, tail @ ..] | ["user", "migrations", n, tail @ ..]) => {
            let Some(n) = id(n) else { return Ok(Reply::not_found()) };
            let s = match mig::read(&bucket, owner.id, n, now).await {
                Ok(Some(s)) => s,
                Ok(None) => return Ok(Reply::not_found()),
                Err(e) => return Ok(crate::api::unavailable(&e.0)),
            };
            one(c, &host, &bucket, &owner, s, method, tail, query, exclude_repos, now).await
        }
        _ => Reply::not_found(),
    };
    Ok(r)
}

#[allow(clippy::too_many_arguments)]
async fn one(
    c: &Ctx<'_>,
    host: &Host,
    bucket: &R2,
    owner: &Owner,
    s: Status,
    method: Method,
    tail: &[&str],
    query: &str,
    exclude_repos: bool,
    now: Timestamp,
) -> Reply {
    match (method, tail) {
        (Method::Get, []) => {
            Reply::json(200, wire::migration(host, &s, owner.org.as_deref(), owner_json(c, owner), exclude_repos))
        }
        (Method::Get, ["repositories"]) => {
            let page = Page::parse(query);
            let got: Vec<Value> = s.repositories.iter().skip(page.skip()).take(page.per_page).cloned().collect();
            Reply::json(200, Value::Array(got))
        }
        // GHES answers 404 for an archive that is not ready or was deleted [inference: the description documents only
        // 302 and 404].
        (Method::Get, ["archive"]) if s.downloadable() => {
            let nonce = crate::artifacts::nonce();
            match mig::ticket(bucket, &s, &nonce, now).await {
                Ok(()) => wire::archive_redirect(format!(
                    "https://{}{}migration/{}/{}/{nonce}",
                    c.cfg.host,
                    crate::actions::SERVICES,
                    owner.id.0.0,
                    s.id
                )),
                Err(e) => crate::api::unavailable(&e.0),
            }
        }
        (Method::Delete, ["archive"]) => match mig::delete_archive(bucket, owner.id, s.id, now).await {
            Ok(Some(_)) => Reply::empty(204),
            Ok(None) => Reply::not_found(),
            Err(e) => crate::api::unavailable(&e.0),
        },
        // No repository is ever locked (F283): unlocking one the export names is done already.
        (Method::Delete, ["repos", name, "lock"]) => {
            let named = s.repositories.iter().any(|r| r["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)));
            if named { Reply::empty(204) } else { Reply::not_found() }
        }
        _ => Reply::not_found(),
    }
}

/// An org's routes: the org's admins only; 404 for anyone else and for a user account.
async fn org_owner(c: &Ctx<'_>, org: &str, me: UserId) -> std::result::Result<Owner, Reply> {
    let id = match crate::account_of(c, org).await {
        Ok(Some(a)) => a,
        Ok(None) => return Err(Reply::not_found()),
        Err(e) => return Err(crate::api::unavailable(&e)),
    };
    let authz = match crate::ident::authz_of(c, id).await {
        Ok(Some(a)) => a,
        Ok(None) => return Err(Reply::not_found()),
        Err(e) => return Err(crate::api::unavailable(&e)),
    };
    if authz.opened() != Some(AccountKind::Org) || !authz.is_admin(me) {
        return Err(Reply::not_found());
    }
    Ok(Owner { id, login: org.to_owned(), org: Some(org.to_owned()), authz })
}

/// The owner's `simple-user` (`nullable-simple-user`): `public-user` without the profile fields it lacks.
fn owner_json(c: &Ctx<'_>, o: &Owner) -> Value {
    let mut v = crate::ident::user_json(c, o.id, &o.login, o.org.is_some());
    if let Some(m) = v.as_object_mut() {
        let keep =
            graftyard_api::wire::account_json(&Host::new(&c.cfg.host, false).expect("host"), o.id, "", false, false);
        m.retain(|k, _| keep.get(k).is_some());
    }
    v
}

#[allow(clippy::too_many_arguments)]
/// `POST`: every named repository resolved and administered by the caller, the status written `pending`, 201, then the
/// export after the reply.
async fn start(
    c: &Ctx<'_>,
    host: &Host,
    bucket: &R2,
    owner: &Owner,
    who: &Principal,
    me: UserId,
    body: &Value,
    now: Timestamp,
) -> Reply {
    let org = owner.org.is_some();
    let options = match mig::options(body) {
        Ok(o) => o,
        Err(Refused::Lacks(field)) => return wire::lacks(field, org),
        Err(Refused::Invalid(m)) => return wire::invalid(&m, org),
    };
    let mut repos = Vec::new();
    for full in &options.repositories {
        // `owner/name` or a bare name under the owner [inference: GHES's example names `github/Hello-World`].
        let (o, n) = full.split_once('/').unwrap_or((&owner.login, full));
        if !o.eq_ignore_ascii_case(&owner.login) {
            return wire::invalid(&format!("{full} is not a repository of {}", owner.login), org);
        }
        let rd = match crate::api::read(c, o, n, Some(who)).await {
            Ok(Ok(rd)) => rd,
            Ok(Err(r)) if r.status == 404 => return wire::invalid(&format!("{full} was not found"), org),
            Ok(Err(r)) => return r,
            Err(e) => return crate::api::unavailable(&e.to_string()),
        };
        let admin = graftyard_api::view::Directory::permission(&rd.dir, me.0)
            >= Some(graftyard_identity::RepoPermission::Admin);
        if !admin {
            return wire::invalid(&format!("{full} needs admin access to export"), org);
        }
        repos.push(graftyard_api::activity::minimal_repository(&rd.view(host)));
    }
    let r = crate::rand10();
    let id = mig::new_id(now, u16::from_le_bytes([r[0], r[1]]));
    let mut g = [0u8; 16];
    g[..10].copy_from_slice(&r);
    g[10..].copy_from_slice(&crate::rand10()[..6]);
    let s = Status::new(id, mig::guid(g), owner.id, org, options, repos, now);
    if let Err(e) = mig::create(bucket, &s).await {
        return crate::api::unavailable(&e.0);
    }
    let reply = Reply::json(201, wire::migration(host, &s, owner.org.as_deref(), owner_json(c, owner), false));
    run_after(c, owner, who, id);
    reply
}

/// The export in the request's `waitUntil`, on a background context: it outlives the reply, and none of this
/// request's per-request state.
fn run_after(c: &Ctx<'_>, owner: &Owner, who: &Principal, id: i64) {
    let (env, js, cfg, sites, anchor) = (
        c.env.clone(),
        worker::wasm_bindgen::JsCast::unchecked_into::<worker::worker_sys::Context>(
            worker::wasm_bindgen::JsValue::from(c.ctx.as_ref()),
        ),
        c.cfg.clone(),
        c.sites.clone(),
        c.anchor,
    );
    let (owner_id, login, org, authz, who) =
        (owner.id, owner.login.clone(), owner.org.clone(), owner.authz.clone(), who.clone());
    let fields = c.token_fields.borrow().clone();
    c.ctx.wait_until(async move {
        let ctx = Context::new(js);
        let bg = Ctx::background(&env, &ctx, &cfg, &sites, anchor, 0, fields, false);
        let o = Owner { id: owner_id, login, org, authz };
        let bucket = match home_bucket(&bg, o.id).await {
            Ok(Some(b)) => R2(b),
            Ok(None) => return console_error!("migration {id}: the owner has no Placement row"),
            Err(e) => return console_error!("migration {id}: the bucket: {e}"),
        };
        let Ok(Some(s)) = mig::begin(&bucket, o.id, id, crate::now()).await else { return };
        let archive = Box::pin(export(&bg, &o, &who, &s)).await;
        let (ran_ms, why) = (crate::now().0 - s.created_at.0, archive.as_ref().err().cloned());
        match mig::finish(&bucket, o.id, id, archive, crate::now).await {
            // One line per run: how long it took and how it ended, F293's measured figure.
            Ok(Some(f)) => console_log!(
                "migration {id}: {} after {ran_ms} ms{}",
                f.state.name(),
                why.map(|w| format!(": {w}")).unwrap_or_default()
            ),
            Ok(None) => {}
            Err(e) => console_error!("migration {id}: {}", e.0),
        }
    });
}

/// The archive's bytes: each repository's tiers and git data, the owner's members and teams, and every login named.
async fn export(c: &Ctx<'_>, o: &Owner, who: &Principal, s: &Status) -> std::result::Result<Vec<u8>, String> {
    let mut reads = Vec::new();
    if !s.options.org_metadata_only {
        for r in &s.repositories {
            let name = r["name"].as_str().ok_or("a repository without a name")?;
            let rd = match crate::api::read(c, &o.login, name, Some(who)).await {
                Ok(Ok(rd)) => rd,
                Ok(Err(r)) => return Err(format!("{}/{name}: {}", o.login, r.status)),
                Err(e) => return Err(format!("{}/{name}: {e}", o.login)),
            };
            reads.push((name.to_owned(), rd));
        }
    }
    let mut logins = std::collections::BTreeMap::<i64, String>::new();
    for (_, rd) in &reads {
        logins.extend(rd.dir.logins.clone());
    }
    logins.insert(o.id.0.0, o.login.clone());
    let mut want: std::collections::BTreeSet<AccountId> = o.authz.members.keys().map(|u| u.0).collect();
    for (_, u) in o.authz.grants.keys() {
        want.insert(u.0);
    }
    for t in o.authz.org().teams.values() {
        want.extend(t.members.iter().map(|u| u.0));
    }
    want.retain(|a| !logins.contains_key(&a.0.0));
    logins.extend(crate::api::account_logins(c, &want, graftyard_api::narrow::LOGIN_SHARDS_MAX).await);
    let name_of = |a: AccountId| logins.get(&a.0.0).cloned();
    let mut repos = Vec::new();
    let mut gits = Vec::new();
    let mut files = Vec::new();
    for (name, rd) in &reads {
        let git = if s.options.exclude_git_data { None } else { Some(git_data(c, rd).await?) };
        gits.push(git);
        files.push(file_data(c, &format!("{}/{name}", o.login), rd, &s.options).await?);
    }
    for (((name, rd), git), files) in reads.iter().zip(gits).zip(files) {
        let collaborators = o
            .authz
            .grants
            .iter()
            .filter(|((r, _), _)| *r == rd.repo.id)
            .filter_map(|((_, u), p)| Some((name_of(u.0)?, *p)))
            .collect();
        repos.push(ExportRepo {
            source: format!("{}/{name}", o.login),
            core: &rd.core,
            meta: &rd.meta,
            collaborators,
            git,
            files,
        });
    }
    let by_repo: std::collections::BTreeMap<_, _> =
        reads.iter().map(|(n, rd)| (rd.repo.id, format!("{}/{n}", o.login))).collect();
    let owner = ExportOwner {
        login: o.login.clone(),
        org: o.org.is_some(),
        members: o.authz.members.iter().filter_map(|(u, r)| Some((name_of(u.0)?, *r))).collect(),
        teams: o
            .authz
            .org()
            .teams
            .iter()
            .map(|(id, t)| ExportTeam {
                name: t.name.to_string(),
                slug: crate::collab::slug(&t.name),
                members: t.members.iter().filter_map(|u| name_of(u.0)).collect(),
                grants: o
                    .authz
                    .org()
                    .team_grants
                    .iter()
                    .filter(|((_, team), _)| team == id)
                    .filter_map(|((r, _), p)| Some((by_repo.get(r)?.clone(), *p)))
                    .collect(),
            })
            .collect(),
    };
    // An org is its own record; a user export's owner is one of its users.
    let users: Vec<String> =
        logins.values().filter(|l| o.org.is_none() || !l.eq_ignore_ascii_case(&o.login)).cloned().collect();
    let who_map = Logins(logins.clone());
    mig::archive(&c.cfg.host, &owner, &repos, &users, &who_map, &s.options)
}

/// Accounts by the logins the export read.
struct Logins(std::collections::BTreeMap<i64, String>);

impl graftyard_git::migration::Accounts for Logins {
    fn account(&self, login: &str) -> Option<AccountId> {
        self.0.iter().find(|(_, l)| l.eq_ignore_ascii_case(login)).map(|(id, _)| AccountId(graftyard_types::DbId(*id)))
    }
    fn login(&self, id: AccountId) -> Option<String> {
        self.0.get(&id.0.0).cloned()
    }
}

/// The repository's branches and tags, and one pack of every object they reach, from the network's git cache shard
/// over protocol v2 (`graftyard_git::commit_fetch::all_request`).
async fn git_data(c: &Ctx<'_>, rd: &crate::api::Read) -> std::result::Result<mig::GitData, String> {
    let refs: Vec<(RefName, ObjectId)> = graftyard_git::migration::bundle_refs(&rd.core)
        .into_iter()
        .filter(|(n, _)| !n.as_bytes().starts_with(b"refs/pull/"))
        .collect();
    if refs.is_empty() {
        return Ok((refs, Vec::new()));
    }
    let tips: Vec<ObjectId> = refs.iter().map(|(_, o)| *o).collect();
    let body = graftyard_git::commit_fetch::all_request(&tips);
    let url = crate::shard_at_url("/upload-pack", &rd.repo);
    let err = |e: worker::Error| e.to_string();
    let mut r = crate::shard_read(c, &rd.repo, &url, Method::Post, "version=2", Some(&body)).await.map_err(err)?;
    if r.status_code() != 200 {
        return Err(format!("the git cache answered {}", r.status_code()));
    }
    if r.headers().get("content-length").ok().flatten().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0)
        > mig::EXPORT_PACK_MAX
    {
        return Err(format!("the repository's pack is over the export's {} bytes (F293)", mig::EXPORT_PACK_MAX));
    }
    let bytes = r.bytes().await.map_err(err)?;
    let pack = graftyard_git::commit_fetch::pack_of(&bytes)?;
    if pack.len() > mig::EXPORT_PACK_MAX {
        return Err(format!("the repository's pack is over the export's {} bytes (F293)", mig::EXPORT_PACK_MAX));
    }
    Ok((refs, pack))
}

/// The repository's files the export carries (`mig::export_files`, F254), each read from the blob store at its
/// `BlobRef` and checked against its SHA-256 there. A file no bucket holds fails the export, as a missing pack would, and
/// so do files over `EXPORT_PACK_MAX` in all, which the edge holds in memory beside the pack (F293).
async fn file_data(
    c: &Ctx<'_>,
    source: &str,
    rd: &crate::api::Read,
    o: &mig::Options,
) -> std::result::Result<Vec<(String, Vec<u8>)>, String> {
    let want = mig::export_files(source, &rd.meta, o);
    if want.values().map(|b| b.bytes).sum::<u64>() > mig::EXPORT_PACK_MAX as u64 {
        return Err(format!("{source}'s files are over the export's {} bytes (F293)", mig::EXPORT_PACK_MAX));
    }
    let raw = crate::api::buckets(c, &rd.repo).map_err(|e| e.to_string())?;
    let refs: Vec<(graftyard_types::SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = graftyard_git::blob::BlobStore {
        sites: c.sites,
        buckets: &refs,
        copies: graftyard_git::Copies::of(&rd.repo.record),
    };
    let mut out = Vec::with_capacity(want.len());
    for (path, blob) in want {
        match store.read(rd.repo.id, &blob).await {
            Ok(Some(f)) => out.push((path, f.bytes)),
            Ok(None) => return Err(format!("{source}: no bucket holds {path}")),
            Err(e) => return Err(format!("{source}: {path}: {}", e.0)),
        }
    }
    Ok(out)
}

/// `/_services/migration/<owner>/<id>/<ticket>`: the archive, streamed from the bucket, while the ticket the `archive`
/// route wrote admits it. No bearer token: the ticket, 128 random bits in the URL, is the capability.
pub async fn download(c: &Ctx<'_>, req: &Request, rest: &str) -> Result<Response> {
    let gone = || Response::error("Not Found", 404);
    if !served(c.env) || req.method() != Method::Get {
        return gone();
    }
    let parts: Vec<&str> = rest.split('/').collect();
    let [o, i, nonce] = parts.as_slice() else { return gone() };
    let (Ok(o), Ok(i)) = (o.parse::<i64>(), i.parse::<i64>()) else { return gone() };
    let owner = AccountId(graftyard_types::DbId(o));
    let bucket = home_bucket(c, owner).await;
    match bucket_status(&bucket) {
        Some(404) => return gone(),
        Some(_) => return Response::error("Service Unavailable", 503),
        None => {}
    }
    let Ok(Some(bucket)) = bucket else { return gone() };
    match mig::redeem(&R2(bucket.clone()), owner, i, nonce, crate::now()).await {
        Ok(true) => {}
        Ok(false) => return gone(),
        Err(_) => return Response::error("Service Unavailable", 503),
    }
    let Some(obj) = bucket.get(mig::archive_key(owner, i)).execute().await? else { return gone() };
    let Some(body) = obj.body() else { return gone() };
    let h = Headers::new();
    h.set("content-type", "application/gzip")?;
    h.set("content-length", &obj.size().to_string())?;
    Ok(Response::from_stream(body.stream()?)?.with_headers(h))
}

#[cfg(test)]
mod tests {
    use super::bucket_status;

    /// An owner with no `Placement` row does not exist here: 404, as GHES hides it. A failed read stays 503.
    #[test]
    fn the_download_is_404_for_no_owner_and_503_for_a_failed_read() {
        assert_eq!(bucket_status::<()>(&Ok(None)), Some(404));
        assert_eq!(bucket_status::<()>(&Err("names:7: not leader".into())), Some(503));
        assert_eq!(bucket_status(&Ok(Some(()))), None);
    }
}
