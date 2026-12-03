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
