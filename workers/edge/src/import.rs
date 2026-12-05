//! `POST /api/graftyard/v1/release/import` (`design/DESIGN.md`, "Install operations", Import; `decisions/DECISIONS.md`,
//! "`import-route`"): the operator's route for `graftyard import ghes`'s request files, with no token, because the
//! customer key's signature over the file is the credential, as the restore manifest is on the restore route.
//!
//! A request call's body is JSON, `{"file": hex, "from": k, "requests": [text]}`: the signed `ImportFile` and the
//! requests at positions `from`, `from + 1`, ..., each its JSON text as the file signed it (`{"kind", "chain", "cmd",
//! ..}`). The edge checks the whole call before it commits anything: the signature under its anchor's customer key,
//! the install, the signing time within `IMPORT_FRESH_MS`, each text's digest at its position, the page's bounds, each
//! command's JSON, and each unplaced file a step names among the file's signed files. Then it commits the requests in
//! order as the operator, through the normal write path (`commit_system_as`, `commit_owner_as`, or the repository's
//! record), each under the request id the file's digest and its position draw (`ImportFile::rid`), so a call sent
//! again joins every row it committed. A step's file with no site gets its sites from the repository's buckets
//! (`BlobStore::confirm`, two sites in two regions), never from the caller.
//!
//! A file call (`?repo=N`) carries a file's bytes behind the signed file: the body is the signed file's length (u32,
//! big-endian), the signed file, then the bytes. The edge places them (`BlobStore::place`) only when the file signed
//! (repository, SHA-256) for them, and answers the `BlobRef`. A rerun finds the objects in place.
//!
//! Answers 200 `{"from", "outcomes": [{"rid", "done"}]}` once every request has an outcome (`ok` or `refused`); 503
//! with the outcomes so far when one did not reach any (send the rest again: the committed ones join); 422 for a call
//! the check refuses, with nothing committed.

use graftyard_git::blob::{BLOB_MAX, BlobStore};
use graftyard_git::host::R2;
use graftyard_git::repo::RepoCmd;
use graftyard_git::{Copies, ObjectMeta};
use graftyard_release::import::{IMPORT_FILE_MAX, IMPORT_PAGE_BYTES, ImportFile};
use graftyard_types::{ChainId, RepoId, RequestId, SiteId, SiteSet};
use serde::Deserialize;
use serde_json::{Value, json};
use worker::*;

use crate::{Ctx, ident};

pub const IMPORT_PATH: &str = "/api/graftyard/v1/release/import";
/// The largest request call read: a page's text, escaped in JSON at worst twice its length, and the signed file in hex.
const CALL_MAX: usize = IMPORT_PAGE_BYTES * 2 + IMPORT_FILE_MAX * 2 * (32 + 40) + (64 << 10);

fn answer(status: u16, v: Value) -> Result<Response> {
    Ok(Response::from_json(&v)?.with_status(status))
}

#[derive(Deserialize)]
struct Body {
    file: String,
    from: usize,
    requests: Vec<String>,
}

/// One request as the CLI writes it; the rest of its fields (`kind`, `op`, `note`, `blob_files`) are the operator's.
#[derive(Deserialize)]
struct Request1 {
    chain: ChainId,
    cmd: Value,
    #[serde(default)]
    pack_file: Option<String>,
}

pub async fn import(c: &Ctx<'_>, req: &mut Request) -> Result<Response> {
    if req.method() != Method::Post {
        return answer(405, json!({ "message": "POST a signed import file and its requests" }));
    }
    let Some(anchor) = c.anchor else { return answer(422, json!({ "message": "this edge has no trust anchor" })) };
    let repo = req.url()?.query_pairs().find(|(k, _)| k == "repo").map(|(_, v)| v.into_owned());
    let bytes = req.bytes().await?;
    let verify = |signed: &[u8]| -> std::result::Result<ImportFile, String> {
        let f = ImportFile::verify(signed, &anchor.customer)?;
        f.check(anchor.install, crate::now())?;
        Ok(f)
    };
    if let Some(repo) = repo {
        let Ok(id) = repo.parse::<i64>() else { return answer(422, json!({ "message": "repo is not an id" })) };
        return place(c, RepoId(graftyard_types::DbId(id)), &bytes, verify).await;
    }
    if bytes.len() > CALL_MAX {
        return answer(422, json!({ "message": format!("a {}-byte call, over the page's bound", bytes.len()) }));
    }
    let body: Body = match serde_json::from_slice(&bytes) {
        Ok(b) => b,
        Err(e) => return answer(422, json!({ "message": format!("body: {e}") })),
    };
    let file = match graftyard_lookup::unhex(&body.file)
        .ok_or_else(|| "the file is not hex".to_string())
        .and_then(|b| verify(&b))
    {
        Ok(f) => f,
        Err(e) => return answer(422, json!({ "message": e })),
    };
    let texts: Vec<&[u8]> = body.requests.iter().map(|t| t.as_bytes()).collect();
    if let Err(e) = file.page(body.from, &texts) {
        return answer(422, json!({ "message": e }));
    }
    let mut reqs = Vec::with_capacity(texts.len());
    for (i, t) in texts.iter().enumerate() {
        let k = body.from + i;
        let r: Request1 = match serde_json::from_slice(t) {
            Ok(r) => r,
            Err(e) => return answer(422, json!({ "message": format!("request {k}: {e}") })),
        };
        if let Some(p) = &r.pack_file {
            return answer(
                422,
                json!({ "message": format!("request {k} names pack file {p}: no route places a pack yet") }),
            );
        }
        if !matches!(
            r.chain,
            ChainId::Names(_) | ChainId::Tokens(_) | ChainId::Authz(_) | ChainId::Identity(_) | ChainId::Repo(_)
        ) {
            return answer(422, json!({ "message": format!("request {k} is on {}, which no import writes", r.chain) }));
        }
        if let (ChainId::Repo(id), Some(missing)) = (r.chain, unsigned_blob(&file, &r)) {
            return answer(
                422,
                json!({ "message": format!("request {k} names file {missing} of repo:{}, which the file did not sign", id.0.0) }),
            );
        }
        reqs.push(r);
    }
    let mut outcomes = Vec::with_capacity(reqs.len());
    for (i, r) in reqs.into_iter().enumerate() {
        let k = body.from + i;
        let rid = RequestId(file.rid(k));
        let done = match commit(c, r, rid).await {
            Ok(done) if done.get("ok").is_some() || done.get("refused").is_some() => done,
            Ok(other) => json!({ "error": other }),
            Err(e) => json!({ "error": e }),
        };
        let reached = done.get("error").is_none();
        outcomes.push(json!({ "rid": rid.to_string(), "done": done }));
        if !reached {
            return answer(503, json!({ "from": body.from, "outcomes": outcomes }));
        }
    }
    answer(200, json!({ "from": body.from, "outcomes": outcomes }))
}

/// The SHA-256 of a step's first file with no site that the file did not sign for its repository, if any.
fn unsigned_blob(file: &ImportFile, r: &Request1) -> Option<String> {
    let ChainId::Repo(repo) = r.chain else { return None };
    let Ok(RepoCmd::Import(cmd)) = serde_json::from_value::<RepoCmd>(r.cmd.clone()) else { return None };
    cmd.batch
        .items
        .iter()
        .filter_map(|it| graftyard_git::import::blob_of(&it.event))
        .find(|b| b.sites == SiteSet::default() && !file.blobs.contains(&(repo, b.oid)))
        .map(|b| b.oid.hex())
}

/// Commits one request as the operator under `rid`, through the write path its chain takes.
async fn commit(c: &Ctx<'_>, r: Request1, rid: RequestId) -> std::result::Result<Value, String> {
    let reply = |x: graftyard_wire::Reply| format!("{}: {:?}", x.status, x.body);
    match r.chain {
        ChainId::Names(_) | ChainId::Tokens(_) => ident::commit_system_as(c, r.chain, rid, r.cmd).await.map_err(reply),
        ChainId::Authz(o) | ChainId::Identity(o) => {
            ident::commit_owner_as(c, r.chain, o, rid, r.cmd).await.map_err(reply)
        }
        ChainId::Repo(id) => {
            let repo = crate::repo_by_id(c, id).await?;
            let cmd = fill_blobs(c, &repo, r.cmd).await?;
            graftyard_lookup::commit_as(&c.bindings(), r.chain, &repo.record, rid, cmd).await
        }
        _ => Err(format!("{} takes no import", r.chain)),
    }
}

/// A step's files with no site, each given the sites whose buckets hold it now; the command as it came otherwise.
async fn fill_blobs(c: &Ctx<'_>, repo: &crate::Repo, cmd: Value) -> std::result::Result<Value, String> {
    let Ok(RepoCmd::Import(mut ic)) = serde_json::from_value::<RepoCmd>(cmd.clone()) else { return Ok(cmd) };
    let mut unplaced = ic
        .batch
        .items
        .iter_mut()
        .filter_map(|it| graftyard_git::import::blob_of_mut(&mut it.event))
        .filter(|b| b.sites == SiteSet::default())
        .peekable();
    if unplaced.peek().is_none() {
        return Ok(cmd);
    }
    let raw = crate::api::buckets(c, repo).map_err(|e| e.to_string())?;
    let refs: Vec<(SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = BlobStore { sites: c.sites, buckets: &refs, copies: Copies::of(&repo.record) };
    for b in unplaced {
        let held = store.confirm(repo.id, b.oid, b.bytes).await;
        b.sites =
            held.map_err(|e| format!("file {} is not placed: {e}; send its bytes first", b.oid.hex()))?.blob().sites;
    }
    serde_json::to_value(RepoCmd::Import(ic)).map_err(|e| e.to_string())
}

/// A file call: places the bytes in the repository's buckets once the file signed them.
async fn place(
    c: &Ctx<'_>,
    id: RepoId,
    bytes: &[u8],
    verify: impl Fn(&[u8]) -> std::result::Result<ImportFile, String>,
) -> Result<Response> {
    let split = bytes
        .split_at_checked(4)
        .and_then(|(n, rest)| rest.split_at_checked(u32::from_be_bytes(n.try_into().expect("4")) as usize));
    let Some((signed, blob)) = split else {
        return answer(422, json!({ "message": "a file call is length, file, bytes" }));
    };
    let file = match verify(signed) {
        Ok(f) => f,
        Err(e) => return answer(422, json!({ "message": e })),
    };
    if blob.len() as u64 > BLOB_MAX {
        return answer(422, json!({ "message": format!("{} bytes, over BLOB_MAX {BLOB_MAX}", blob.len()) }));
    }
    let oid = graftyard_types::Digest(<sha2::Sha256 as sha2::Digest>::digest(blob).into());
    if !file.blobs.contains(&(id, oid)) {
        return answer(422, json!({ "message": format!("the file did not sign {} for repo:{}", oid.hex(), id.0.0) }));
    }
    let repo = match crate::repo_by_id(c, id).await {
        Ok(r) => r,
        Err(e) => return answer(503, json!({ "message": e })),
    };
    let raw = crate::api::buckets(c, &repo)?;
    let refs: Vec<(SiteId, &R2)> = raw.iter().map(|(s, b)| (*s, b)).collect();
    let store = BlobStore { sites: c.sites, buckets: &refs, copies: Copies::of(&repo.record) };
    let meta = ObjectMeta { chain: ChainId::Repo(id), request: c.rid };
    match store.place(id, blob, Some((oid, blob.len() as u64)), meta).await {
        Ok(d) => answer(200, json!({ "blob": d.blob() })),
        Err(e) => answer(503, json!({ "message": format!("placing {}: {e}", oid.hex()) })),
    }
}
