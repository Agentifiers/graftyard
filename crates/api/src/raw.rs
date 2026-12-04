//! `raw-content` (`design/SHARED.md`, "Surfaces, tiers, and oracles"): `HOST/o/r/raw/{ref}/{path}`, or
//! `raw.HOST/o/r/{ref}/{path}` with isolation, served from the git cache. The ref resolves on the fold and the file's
//! bytes come from the shard's `/ui/raw`; the reply carries what `raw.githubusercontent.com` sends on every answer, a
//! 404 included: the sandbox CSP, `nosniff`, `x-frame-options: deny`, and `text/plain; charset=utf-8` for text, so an
//! HTML or SVG file is never rendered [measured, `curl -I` of raw.githubusercontent.com, 2026-12-03]. A file git calls
//! binary is `application/octet-stream` [inference: GitHub maps some extensions to image and archive types, which
//! nothing here needs].

use graftyard_git::refs::{ObjectId, RefName};
use graftyard_types::Digest;

use crate::view::Repo;
use crate::wire::Reply;

pub const CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

/// The file a raw request names: the commit its ref resolves to and the path under it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawAsk {
    pub commit: ObjectId,
    pub path: String,
}

/// `{ref}/{path}` resolved on the fold, the longest ref first, so a branch `a/b` wins over a branch `a` holding a
/// directory `b`. A ref is `HEAD` (the default branch), a full commit id, a full ref name, or a branch or tag name.
pub fn plan(r: &Repo<'_>, rest: &str) -> Option<RawAsk> {
    let segs: Vec<&str> = rest.split('/').collect();
    (1..segs.len()).rev().find_map(|i| {
        let path = segs[i..].join("/");
        let commit = commit_of(r, &segs[..i].join("/"))?;
        (!path.is_empty()).then_some(RawAsk { commit, path })
    })
}

fn commit_of(r: &Repo<'_>, reference: &str) -> Option<ObjectId> {
    if reference == "HEAD" {
        return r.ref_value(&r.settings()?.default_branch);
    }
    if let Some(o) = ObjectId::parse_hex(reference.as_bytes()) {
        return Some(o);
    }
    ["refs/heads/", "refs/tags/", ""]
        .iter()
        .filter_map(|p| RefName::parse(format!("{p}{reference}").as_bytes()).ok())
        .find_map(|n| r.ref_value(&n))
}

/// The headers every raw answer carries.
fn guarded(r: Reply) -> Reply {
    r.with("content-security-policy", CSP)
        .with("x-content-type-options", "nosniff")
        .with("x-frame-options", "deny")
        .with("x-xss-protection", "1; mode=block")
        .with("access-control-allow-origin", "*")
}

/// The file's bytes. Its blob id is the strong ETag, so a client's `If-None-Match` of an unchanged file answers 304.
pub fn file(bytes: Vec<u8>, oid: &str, binary: bool) -> Reply {
    let ty = if binary { "application/octet-stream" } else { "text/plain; charset=utf-8" };
    guarded(Reply::bytes(200, ty, bytes)).with("etag", format!("\"{oid}\"")).with("cache-control", "max-age=300")
}

/// The attachment `/<owner>/<repo>/files/<sha256>/<name>` names (F254), from `rest`, the path after the repository:
/// its SHA-256 and file name, or `None` while 32.59 is not in `enabled`, so the path answers as it did before it.
pub fn attachment_ask<'a>(enabled: &[graftyard_raft::Format], rest: &'a str) -> Option<(Digest, &'a str)> {
    if !enabled.contains(&graftyard_git::import::REPO_FORMAT_IMPORT_BLOBS) {
        return None;
    }
    let (oid, name) = rest.strip_prefix("files/")?.split_once('/')?;
    let oid = Digest::parse_hex(oid)?;
    (!name.is_empty() && !name.contains('/')).then_some((oid, name))
}

/// An imported attachment's bytes at `/<owner>/<repo>/files/<sha256>/<name>` (F254, `graftyard_git::migration::file_path`),
/// with its uploaded content type under the same sandbox as a raw file, so an HTML or SVG upload is never run on the
/// install's host. The SHA-256 is the strong ETag; the bytes never change under it.
pub fn attachment(bytes: Vec<u8>, content_type: &str, oid: &str) -> Reply {
    guarded(Reply::bytes(200, content_type, bytes))
        .with("etag", format!("\"{oid}\""))
        .with("cache-control", "max-age=300")
}

/// Every refusal: no repository, no ref, no file, or not the caller's to read, as raw.githubusercontent.com answers it.
pub fn not_found() -> Reply {
    guarded(Reply::bytes(404, "text/plain; charset=utf-8", b"404: Not Found".to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `/files/` is the attachment route only once 32.59 is enabled, and only for a 64-hex SHA-256 and one name.
    #[test]
    fn an_attachment_path_is_one_only_once_32_59_is_enabled() {
        let blobs = graftyard_git::import::REPO_FORMAT_IMPORT_BLOBS;
        let older = graftyard_git::import::REPO_FORMAT_IMPORT;
        let h = "ab".repeat(32);
        let path = format!("files/{h}/shot.png");
        assert_eq!(attachment_ask(&[older, blobs], &path), Some((Digest::parse_hex(&h).unwrap(), "shot.png")));
        assert_eq!(attachment_ask(&[older], &path), None, "32.56 alone serves no /files/");
        assert_eq!(attachment_ask(&[], &path), None);
        for bad in [format!("files/{h}/"), format!("files/{h}/a/b"), format!("files/{}/x", &h[1..]), "files/x".into()] {
            assert_eq!(attachment_ask(&[blobs], &bad), None, "{bad}");
        }
    }
}
