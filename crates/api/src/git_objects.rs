//! `rest:git` reads (`design/SHARED.md`, "Surfaces, tiers, and oracles"): `GET /git/blobs/{sha}`, `/git/trees/{sha}`,
//! `/git/commits/{sha}`, `/git/tags/{sha}`, `/git/ref/{ref}`, and `/git/matching-refs/{ref}`, rendered in GHES 3.22's
//! `blob`, `git-tree`, `git-commit`, `git-tag`, and `git-ref` shapes. Objects are the git cache's raw bytes, read by
//! id (`/ui/object`); refs come from the fold. Values follow what api.github.com answered for `octocat/Hello-World`
//! and `git/git` on 2026-12-03 [measured]: a blob's base64 broken at 60 characters with a trailing newline, a commit's
//! message as stored less its last newline, a tag's with it, and `verification` unsigned until the signature rule's
//! checks land. Key order is `serde_json`'s sorted order, as on every other route.

use graftyard_git::refs::{ObjectId, RefName};
use serde_json::{Value, json};

use crate::rest::{RawCommit, parse_commit};
use crate::view::Repo;
use crate::wire::Reply;

/// Entries a tree read answers before it says `truncated` [doc: GHES 3.22 REST, "Get a tree": "The limit for the
/// `tree` array is 100,000 entries with a maximum size of 7 MB when using the `recursive` parameter"].
pub const TREE_MAX: usize = 100_000;

fn legacy_id(kind: &str, r: &Repo<'_>, sha: &str) -> String {
    let raw = format!("{kind}{}:{sha}", r.at.id.0.0);
    graftyard_git::pack::b64::encode(format!("{:02}:{raw}", kind.len()).as_bytes())
}

fn api(r: &Repo<'_>) -> String {
    format!("{}/repos/{}/{}", r.host.api(), r.at.owner, r.at.name)
}

/// The object kind's REST path segment.
fn plural(kind: &str) -> &'static str {
    match kind {
        "blob" => "blobs",
        "tree" => "trees",
        "tag" => "tags",
        _ => "commits",
    }
}

/// GitHub's base64 of blob content: 60 characters a line, each line ended by `\n`.
fn base64_lines(bytes: &[u8]) -> String {
    let b = graftyard_git::pack::b64::encode(bytes);
    let mut out = String::with_capacity(b.len() + b.len() / 60 + 1);
    for chunk in b.as_bytes().chunks(60) {
        out.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
        out.push('\n');
    }
    out
}

/// What the git cache answered for one id: its type and raw bytes (`/ui/object`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub kind: String,
    pub bytes: Vec<u8>,
}

/// Each object route's page, which its refusals name [measured: api.github.com's 404s].
pub fn doc(kind: &str) -> &'static str {
    match kind {
        "blobs" => "rest/git/blobs#get-a-blob",
        "trees" => "rest/git/trees#get-a-tree",
        "tags" => "rest/git/tags#get-a-tag",
        "refs" => "rest/git/refs#get-a-reference",
        _ => "rest/git/commits#get-a-commit-object",
    }
}

/// A read of an id the cache does not hold, or of another kind than the route's: 404, as GitHub answers both.
pub fn not_found(kind: &str) -> Reply {
    Reply::error(404, "Not Found", doc(kind))
}

/// A blob read of an id that is not 40 hex characters [measured: `git/blobs/master`].
pub fn bad_sha() -> Reply {
    Reply::error(422, "The sha parameter must be exactly 40 characters and contain only [0-9a-f].", doc("blobs"))
}

/// A tree read of a blob or a tag [measured: `git/trees/{a blob}`].
pub fn not_a_tree() -> Reply {
    Reply::error(422, "Invalid object requested. SHA must identify a commit or a tree.", doc("trees"))
}

/// A blob over the cache's `objectMaxBytes` [doc: GHES 3.22 REST, "Get a blob": "This API supports blobs up to 100
/// megabytes in size"; the 403 and its text are an inference from the operation's documented 403].
pub fn too_large() -> Reply {
    Reply::error(403, "This API returns blobs up to 100 MB in size.", doc("blobs"))
}

/// The unsigned `verification` every commit and tag renders until signatures are checked.
pub fn unverified() -> Value {
    json!({ "verified": false, "reason": "unsigned", "signature": null, "payload": null, "verified_at": null })
}

pub fn blob(r: &Repo<'_>, sha: &ObjectId, o: &Object) -> Reply {
    if o.kind != "blob" {
        return not_found("blobs");
    }
    let sha = sha.hex();
    Reply::json(
        200,
        json!({
            "sha": sha, "node_id": legacy_id("Blob", r, &sha), "size": o.bytes.len(),
            "url": format!("{}/git/blobs/{sha}", api(r)), "content": base64_lines(&o.bytes), "encoding": "base64",
        }),
    )
}

/// A tree mode as GitHub renders it: six digits, so git's `40000` is `040000`.
fn mode6(mode: &str) -> String {
    format!("{mode:0>6}")
}

fn kind_of(mode: &str) -> &'static str {
    match mode {
        "40000" | "040000" => "tree",
        "160000" => "commit",
        _ => "blob",
    }
}

fn entry_json(r: &Repo<'_>, path: &str, mode: &str, sha: &str, size: Option<u64>) -> Value {
    let kind = kind_of(mode);
    let mut e = json!({ "path": path, "mode": mode6(mode), "type": kind, "sha": sha });
    if let Some(s) = size {
        e["size"] = json!(s);
    }
    // A submodule's commit lives in another repository, so GitHub gives it no `url`.
    if kind != "commit" {
        e["url"] = json!(format!("{}/git/{}/{sha}", api(r), plural(kind)));
    }
    e
}

/// `GET /git/trees/{sha}`, from the cache's `ls-tree -l -z` of the tree (`-r -t` with `recursive`), so each blob has
/// its `size`. `sha` is the tree's own id, which a read of a commit or a branch name names too. Past `TREE_MAX`
/// entries the list stops and says `truncated`.
pub fn tree(r: &Repo<'_>, sha: &ObjectId, o: &Object) -> Reply {
    if o.kind != "tree" {
        return not_found("trees");
    }
    let all: Vec<Value> = o
        .bytes
        .split(|b| *b == 0)
        .filter(|rec| !rec.is_empty())
        .filter_map(|rec| {
            let rec = String::from_utf8_lossy(rec);
            let (meta, path) = rec.split_once('\t')?;
            let [mode, _, id, size] = meta.split_whitespace().collect::<Vec<_>>()[..] else { return None };
            Some(entry_json(r, path, mode, id, size.parse().ok()))
        })
        .collect();
    let truncated = all.len() > TREE_MAX;
    let entries: Vec<Value> = all.into_iter().take(TREE_MAX).collect();
    let sha = sha.hex();
    Reply::json(
        200,
        json!({ "sha": sha, "url": format!("{}/git/trees/{sha}", api(r)), "tree": entries, "truncated": truncated }),
    )
}

/// `GET /git/commits/{sha}`.
pub fn commit(r: &Repo<'_>, sha: &ObjectId, o: &Object) -> Reply {
    if o.kind != "commit" {
        return not_found("commits");
    }
    let Some(RawCommit { tree, parents, author, committer, message }) = parse_commit(&o.bytes) else {
        return Reply::error(500, "Internal Server Error", "rest");
    };
    Reply::json(200, commit_json(r, sha, tree, &parents, author, committer, message))
}

pub(crate) fn commit_json(
    r: &Repo<'_>,
    sha: &ObjectId,
    tree: ObjectId,
    parents: &[ObjectId],
    author: Value,
    committer: Value,
    message: String,
) -> Value {
    let (base, web) = (api(r), r.host.web());
    let (o, name) = (&r.at.owner, &r.at.name);
    let sha = sha.hex();
    let parents: Vec<Value> = parents
        .iter()
        .map(|p| {
            let p = p.hex();
            json!({ "sha": p, "url": format!("{base}/git/commits/{p}"), "html_url": format!("{web}/{o}/{name}/commit/{p}") })
        })
        .collect();
    json!({
        "sha": sha, "node_id": legacy_id("Commit", r, &sha), "url": format!("{base}/git/commits/{sha}"),
        "html_url": format!("{web}/{o}/{name}/commit/{sha}"), "author": author, "committer": committer,
        "tree": { "sha": tree.hex(), "url": format!("{base}/git/trees/{}", tree.hex()) },
        "message": message, "parents": parents, "verification": unverified(),
    })
}

/// A raw tag object's fields.
struct RawTag {
    object: ObjectId,
    kind: String,
    tag: String,
    tagger: Value,
    message: String,
}

fn parse_tag(raw: &[u8]) -> Option<RawTag> {
    let split = raw.windows(2).position(|w| w == b"\n\n").unwrap_or(raw.len());
    let (headers, message) = (&raw[..split], raw.get(split + 2..).unwrap_or_default());
    let (mut object, mut kind, mut tag, mut tagger) = (None, None, None, None);
    for line in headers.split(|b| *b == b'\n') {
        let text = || String::from_utf8_lossy(line).into_owned();
        if let Some(hex) = line.strip_prefix(b"object ") {
            object = ObjectId::parse_hex(hex);
        } else if line.starts_with(b"type ") {
            kind = Some(text()[5..].to_owned());
        } else if line.starts_with(b"tag ") {
            tag = Some(text()[4..].to_owned());
        } else if let Some(who) = line.strip_prefix(b"tagger ") {
            tagger = crate::rest::raw_commit_user(who);
        }
    }
    let message = String::from_utf8_lossy(message).into_owned();
    Some(RawTag { object: object?, kind: kind?, tag: tag?, tagger: tagger?, message })
}

/// `GET /git/tags/{sha}`. GitHub keeps a tag message's last newline, unlike a commit's [measured, `git/git` v2.0.0].
pub fn tag(r: &Repo<'_>, sha: &ObjectId, o: &Object) -> Reply {
    if o.kind != "tag" {
        return not_found("tags");
    }
    let Some(t) = parse_tag(&o.bytes) else { return Reply::error(500, "Internal Server Error", "rest") };
    let base = api(r);
    let sha = sha.hex();
    let target = t.object.hex();
    Reply::json(
        200,
        json!({
            "node_id": legacy_id("Tag", r, &sha), "sha": sha, "url": format!("{base}/git/tags/{sha}"),
            "tagger": t.tagger,
            "object": { "sha": target, "type": t.kind, "url": format!("{base}/git/{}/{target}", plural(&t.kind)) },
            "tag": t.tag, "message": t.message, "verification": unverified(),
        }),
    )
}

/// `GET /git/ref/{ref}`: one ref by its name under `refs/`, 404 when there is none.
pub fn get_ref(r: &Repo<'_>, reference: &str) -> Reply {
    let Ok(name) = RefName::parse(format!("refs/{reference}").as_bytes()) else { return not_found("refs") };
    match r.ref_value(&name) {
        Some(sha) => Reply::json(200, crate::rest::ref_json(r, &name, &sha)),
        None => not_found("refs"),
    }
}

/// `GET /git/matching-refs/{ref}`: every ref whose name starts with `refs/{ref}`, in name order, `[]` when none does.
pub fn matching_refs(r: &Repo<'_>, prefix: &str) -> Reply {
    let want = format!("refs/{prefix}");
    let refs = crate::rest::refs_under(r, &want).into_iter().filter_map(|(short, sha)| {
        RefName::parse(format!("{want}{short}").as_bytes()).ok().map(|n| crate::rest::ref_json(r, &n, &sha))
    });
    Reply::json(200, Value::Array(refs.collect()))
}

// ---- writes (format 32.44) ----

/// Each write route's page, which its refusals name.
pub fn write_doc(kind: &str) -> &'static str {
    match kind {
        "blobs" => "rest/git/blobs#create-a-blob",
        "trees" => "rest/git/trees#create-a-tree",
        "tags" => "rest/git/tags#create-a-tag-object",
        _ => "rest/git/commits#create-a-commit",
    }
}

/// Who a commit names when the request names no author: the caller's login and `default_email`, at the edge's time,
/// as GitHub writes "the authenticated user and the current date" [doc: GHES 3.22 REST, "Create a commit"].
pub struct Writer<'a> {
    pub login: &'a str,
    pub email: &'a str,
    pub at: graftyard_types::Timestamp,
}

/// The email a commit with no `author` names (F266): the caller's verified address, as GitHub authors a web-based git
/// operation with the user's primary address unless they chose to keep it private [doc: GitHub, "Setting your commit
/// email address"]; else, for an App (`emails` is `None`) or a user with no verified address,
/// `{id}+{login}@users.noreply.{host}`. No account here can keep its addresses private yet, and none marks one
/// primary, so it is the first verified address in order, the one account mail goes to.
pub fn default_email(
    emails: Option<&graftyard_identity::email::EmailRows>,
    id: i64,
    login: &str,
    host: &str,
) -> String {
    match emails.and_then(|e| e.verified().next()) {
        Some(a) => a.as_str().to_owned(),
        None => format!("{id}+{login}@users.noreply.{host}"),
    }
}

/// The git cache's job for one write (`containers/git/server/ui.go`, `handleObjects`), as its JSON body.
pub fn plan_write(kind: &str, body: &Value, who: &Writer<'_>) -> Result<Value, Reply> {
    let doc = write_doc(kind);
    let bad = |m: &str| Reply::error(422, m, doc);
    let missing = |field: &str| bad(&format!("Invalid request.\n\n\"{field}\" wasn't supplied."));
    let b64 = |bytes: &[u8]| graftyard_git::pack::b64::encode(bytes);
    match kind {
        "blobs" => {
            let content = body["content"].as_str().ok_or_else(|| missing("content"))?;
            let bytes = match body["encoding"].as_str().unwrap_or("utf-8") {
                "utf-8" | "utf8" => content.as_bytes().to_vec(),
                // GitHub's base64 may carry line breaks, as its own blob reads do.
                "base64" => graftyard_git::pack::b64::decode(&content.replace(['\n', '\r'], ""))
                    .ok_or_else(|| bad("Problems parsing JSON"))?,
                other => return Err(bad(&format!("encoding must be utf-8 or base64, not {other}"))),
            };
            Ok(json!({ "kind": "blob", "content": b64(&bytes) }))
        }
        "trees" => {
            let entries = body["tree"].as_array().ok_or_else(|| missing("tree"))?;
            let mut out = Vec::with_capacity(entries.len());
            for e in entries {
                let mut x = json!({
                    "path": e["path"].as_str().unwrap_or_default(), "mode": e["mode"].as_str().unwrap_or_default(),
                    "type": e["type"].as_str().unwrap_or_default(),
                });
                // `sha: null` deletes; a missing `sha` with no `content` is an error GitHub names [measured: octokit
                // dotnet-sdk#120, "Content or Sha must be passed"; the text here is an inference].
                match (e.get("sha"), e.get("content")) {
                    (Some(Value::String(s)), None) => x["sha"] = json!(s),
                    (Some(Value::Null), None) => x["sha"] = Value::Null,
                    (None, Some(Value::String(c))) => x["content"] = json!(b64(c.as_bytes())),
                    (Some(_), Some(_)) => return Err(bad("Only tree.sha or tree.content may be given")),
                    _ => return Err(bad("Must supply tree.sha or tree.content")),
                }
                out.push(x);
            }
            let mut job = json!({ "kind": "tree", "entries": out });
            if let Some(base) = body["base_tree"].as_str() {
                job["base_tree"] = json!(base);
            }
            Ok(job)
        }
        "commits" => {
            let message = body["message"].as_str().ok_or_else(|| missing("message"))?;
            let tree = body["tree"].as_str().ok_or_else(|| missing("tree"))?;
            let tree = ObjectId::parse_hex(tree.as_bytes()).ok_or_else(|| bad("Tree SHA does not exist"))?;
            let mut raw = format!("tree {}\n", tree.hex());
            for p in body["parents"].as_array().map(Vec::as_slice).unwrap_or_default() {
                let p = p.as_str().and_then(|s| ObjectId::parse_hex(s.as_bytes()));
                let p = p.ok_or_else(|| bad("Parent SHA does not exist or is not a commit object"))?;
                raw.push_str(&format!("parent {}\n", p.hex()));
            }
            let author = signature(&body["author"], who, doc)?;
            // The committer defaults to the author [doc: "By default, committer will use the information set in
            // author"].
            let committer = match &body["committer"] {
                Value::Null => author.clone(),
                c => signature(c, who, doc)?,
            };
            raw.push_str(&format!("author {author}\ncommitter {committer}\n"));
            if let Some(sig) = body["signature"].as_str().filter(|s| !s.is_empty()) {
                raw.push_str("gpgsig");
                for line in sig.trim_end_matches('\n').split('\n') {
                    raw.push(' ');
                    raw.push_str(line);
                    raw.push('\n');
                }
            }
            raw.push('\n');
            raw.push_str(message);
            Ok(json!({ "kind": "commit", "raw": b64(raw.as_bytes()) }))
        }
        "tags" => {
            let field = |f: &str| body[f].as_str().ok_or_else(|| missing(f));
            let (tag, message, object, kind) = (field("tag")?, field("message")?, field("object")?, field("type")?);
            if !matches!(kind, "commit" | "tree" | "blob" | "tag") {
                return Err(bad("type must be one of commit, tree, or blob"));
            }
            let object = ObjectId::parse_hex(object.as_bytes()).ok_or_else(|| bad("Object does not exist"))?;
            if tag.is_empty() || tag.contains('\n') {
                return Err(bad("tag is not a valid tag name"));
            }
            let mut raw = format!("object {}\ntype {kind}\ntag {tag}\n", object.hex());
            if !body["tagger"].is_null() {
                raw.push_str(&format!("tagger {}\n", signature(&body["tagger"], who, doc)?));
            }
            raw.push('\n');
            raw.push_str(message);
            Ok(json!({ "kind": "tag", "raw": b64(raw.as_bytes()) }))
        }
        _ => Err(Reply::not_found()),
    }
}

/// A commit's or tag's `name <email> epoch +0000` from a request's `{name, email, date}`, or the writer's own.
fn signature(v: &Value, who: &Writer<'_>, doc: &str) -> Result<String, Reply> {
    let bad = |m: &str| Reply::error(422, m, doc);
    let (name, email, at, zone) = match v {
        Value::Null => (who.login, who.email, who.at, "+0000".to_owned()),
        v => {
            let name = v["name"].as_str().ok_or_else(|| bad("Invalid request.\n\n\"name\" wasn't supplied."))?;
            let email = v["email"].as_str().ok_or_else(|| bad("Invalid request.\n\n\"email\" wasn't supplied."))?;
            let (at, zone) = match v["date"].as_str() {
                Some(d) => {
                    let at = graftyard_wire::parse_iso(d).ok_or_else(|| bad(&format!("{d} is not a valid date")))?;
                    (at, zone_of(d))
                }
                None => (who.at, "+0000".to_owned()),
            };
            (name, email, at, zone)
        }
    };
    if [name, email].iter().any(|s| s.contains(['<', '>', '\n'])) {
        return Err(bad("Invalid name or email"));
    }
    Ok(format!("{name} <{email}> {} {zone}", at.0 / 1000))
}

/// The UTC offset of an ISO 8601 time as git writes it, `-0800` for `...-08:00` and `+0000` for `...Z`: a commit
/// keeps the zone its client sent, so the same fields give the same commit id [inference: git's own `--date` does].
fn zone_of(d: &str) -> String {
    match d.len().checked_sub(6).and_then(|i| d.get(i..)) {
        Some(z) if (z.starts_with('+') || z.starts_with('-')) && z.as_bytes()[3] == b':' => {
            format!("{}{}", &z[..3], &z[4..])
        }
        _ => "+0000".to_owned(),
    }
}

/// What the git cache answered for a write: the new object's id, its pack, and a tree's listing.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Written {
    pub oid: String,
    #[serde(with = "graftyard_git::pack::b64_opt", default)]
    pub pack: Option<Vec<u8>>,
    #[serde(with = "graftyard_git::pack::b64_opt", default)]
    pub listing: Option<Vec<u8>>,
}

/// The 201 of a committed write, with `Location`, from the job the edge sent and the cache's answer: `short-blob`,
/// `git-tree`, `git-commit`, or `git-tag`, in the read routes' shapes.
pub fn written(r: &Repo<'_>, kind: &str, job: &Value, w: &Written) -> Reply {
    let Some(sha) = ObjectId::parse_hex(w.oid.as_bytes()) else {
        return Reply::error(500, "Internal Server Error", "rest");
    };
    let raw = || job["raw"].as_str().and_then(graftyard_git::pack::b64::decode).unwrap_or_default();
    let mut reply = match kind {
        "blobs" => {
            let hex = sha.hex();
            Reply::json(201, json!({ "sha": hex, "url": format!("{}/git/blobs/{hex}", api(r)) }))
        }
        "trees" => tree(r, &sha, &Object { kind: "tree".into(), bytes: w.listing.clone().unwrap_or_default() }),
        "commits" => commit(r, &sha, &Object { kind: "commit".into(), bytes: raw() }),
        _ => tag(r, &sha, &Object { kind: "tag".into(), bytes: raw() }),
    };
    if reply.status == 200 {
        reply.status = 201;
    }
    // A tree's `Location` is GitHub's own form, without `git/` [doc: the GHES 3.22 example names
    // `.../Hello-World/trees/{sha}`].
    let path = if kind == "trees" { "trees".to_owned() } else { format!("git/{kind}") };
    reply.headers.push(("location", format!("{}/{path}/{}", api(r), sha.hex())));
    reply
}

/// A write the git cache refused 422, in GitHub's text: the cache answers it (`handleObjects`), or, for an object
/// still missing once the cache caught up, the route's own.
pub fn write_refused(kind: &str, status: u16, text: &str) -> Reply {
    let doc = write_doc(kind);
    let text = text.trim();
    match status {
        422 => Reply::error(422, text, doc),
        _ if text.starts_with("no commit ") => Reply::error(
            422,
            match kind {
                "trees" => "Invalid tree info",
                "commits" => "Tree SHA does not exist",
                _ => "Object does not exist",
            },
            doc,
        ),
        _ => Reply::error(500, "Internal Server Error", "rest"),
    }
}
