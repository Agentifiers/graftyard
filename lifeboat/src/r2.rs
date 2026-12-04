//! `graft-blob`'s R2 store for an evaluation install on workerd (`design/DESIGN.md`, "Deployment modes"; F250): the
//! object model behind workerd's R2 binding protocol, which the bundle points each `BUCKET_<n>` at with `r2Bucket =`
//! an external service (`graftyard evaluation bundle`). The wire (`graft-blob`'s `r2` handler) carries JSON requests
//! and object metadata as workerd's `r2-rpc` sends and reads them; this module keeps the objects on the host's disk.
//!
//! Every write is durable before it answers, as `blob::put` is, over the same `Fs` calls, so `tests/r2.rs` crashes it
//! between any two:
//!
//! - **Put.** The bytes go to a new data file `d/<h>.<version>` by `blob::put` (temp, fsync, create-only link, fsync
//!   the directory), then the object's metadata `m/<h>` names it, replaced by temp, fsync, rename, fsync the
//!   directory. Only then the answer, and only then the old version's data file goes. `<h>` is the SHA-256 of the key,
//!   so any key is one file name.
//! - **Multipart.** `createMultipartUpload` writes `u/<id>` durably; each part is its own data file `u/<id>.<etag>`
//!   by `blob::put`; `completeMultipartUpload` joins the named parts and stores them as a put does, then removes the
//!   upload's files. A crash before the metadata leaves the upload whole, so the same complete again succeeds.
//! - **Delete.** The metadata goes first (remove, fsync the directory), then the data file.
//! - **Reads** check the bytes against the SHA-256 the metadata recorded and never serve other bytes (`Corrupt`).
//! - **Load**, the first time a bucket is named, rebuilds its index from the metadata files and removes the data files
//!   no metadata names; `blob::start` removes temp files.
//!
//! Conditionals are R2's: `etagMatches` and `etagDoesNotMatch` with a strong value or the `*` wildcard. A put's
//! precondition is checked against the object as it is, under the store's one lock.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::blob::{self, BlobError, Fs, FsError, sha256};

/// One object's metadata, as `m/<h>` holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub key: String,
    pub version: String,
    pub size: u64,
    /// Hex of the bytes' SHA-256, which every read checks.
    pub sha256: String,
    /// Whether the put named the SHA-256 itself, so the object reports it as R2 does.
    pub sha256_given: bool,
    pub uploaded: u64,
    pub custom: Vec<(String, String)>,
}

impl Meta {
    /// R2's etag: here the first 32 hex characters of the bytes' SHA-256, stable for the same bytes.
    pub fn etag(&self) -> &str {
        &self.sha256[..32]
    }

    /// The object as workerd's binding reads it (`R2HeadResponse`).
    pub fn wire(&self, range: Option<(u64, u64)>) -> Value {
        let (offset, length) = range.unwrap_or((0, self.size));
        let mut checksums = serde_json::Map::new();
        if self.sha256_given {
            checksums.insert("2".into(), json!(self.sha256));
        }
        json!({
            "name": self.key,
            "version": self.version,
            "size": self.size,
            "etag": self.etag(),
            "uploaded": self.uploaded,
            "httpFields": {},
            "customFields": self.custom.iter().map(|(k, v)| json!({ "k": k, "v": v })).collect::<Vec<_>>(),
            "range": { "offset": offset, "length": length },
            "checksums": checksums,
        })
    }
}

/// An R2 error as the binding reads it: its HTTP status and `v4code`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct R2Error {
    pub status: u16,
    pub code: u32,
    pub message: String,
    /// The object a failed precondition on a get carries, as R2 attaches it.
    pub object: Option<Box<Meta>>,
}

/// A get's object, the bytes it serves, and their (offset, length).
pub type Got = (Meta, Vec<u8>, (u64, u64));

impl R2Error {
    fn new(status: u16, code: u32, message: &str) -> R2Error {
        R2Error { status, code, message: message.into(), object: None }
    }
    pub fn no_such_key() -> R2Error {
        R2Error::new(404, 10007, "The specified key does not exist.")
    }
    fn precondition(object: Option<Meta>) -> R2Error {
        R2Error {
            object: object.map(Box::new),
            ..R2Error::new(412, 10031, "At least one of the pre-conditions you specified did not hold.")
        }
    }
    fn no_such_upload() -> R2Error {
        R2Error::new(404, 10024, "The specified multipart upload does not exist.")
    }
    fn invalid_part() -> R2Error {
        R2Error::new(400, 10025, "One or more of the specified parts could not be found.")
    }
    fn bad_digest() -> R2Error {
        R2Error::new(400, 10037, "The SHA-256 checksum you specified did not match what we received.")
    }
    pub fn invalid(m: &str) -> R2Error {
        R2Error::new(400, 10029, m)
    }
    fn internal(m: String) -> R2Error {
        R2Error::new(500, 10001, &m)
    }
}

impl From<BlobError> for R2Error {
    fn from(e: BlobError) -> R2Error {
        R2Error::internal(e.to_string())
    }
}

impl From<FsError> for R2Error {
    fn from(e: FsError) -> R2Error {
        R2Error::internal(e.to_string())
    }
}

/// R2's conditional: each list holds strong etags or the wildcard `*`.
#[derive(Clone, Debug, Default)]
pub struct OnlyIf {
    pub matches: Option<Vec<String>>,
    pub does_not_match: Option<Vec<String>>,
}

impl OnlyIf {
    /// From the request's `onlyIf` (`[{type, value}]` lists).
    pub fn parse(v: &Value) -> OnlyIf {
        let list = |k: &str| {
            v.get(k).and_then(Value::as_array).map(|a| {
                a.iter()
                    .map(|e| match e["type"].as_str() {
                        Some("wildcard") => "*".to_owned(),
                        _ => e["value"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
        };
        OnlyIf { matches: list("etagMatches"), does_not_match: list("etagDoesNotMatch") }
    }

    fn holds(&self, have: Option<&Meta>) -> bool {
        let hit = |l: &Vec<String>| have.is_some_and(|m| l.iter().any(|e| e == "*" || e == m.etag()));
        self.matches.as_ref().is_none_or(hit) && !self.does_not_match.as_ref().is_some_and(hit)
    }
}

/// One page of a list.
#[derive(Debug, PartialEq, Eq)]
pub struct Listed {
    pub objects: Vec<Meta>,
    pub prefixes: Vec<String>,
    pub cursor: Option<String>,
}

/// The objects of every bucket under `r2/`, indexed in memory by bucket and key. `nonce` names new versions, upload ids,
/// and temp files.
#[derive(Default)]
pub struct Store {
    index: BTreeMap<String, BTreeMap<String, Meta>>,
    nonce: u64,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn h(key: &str) -> String {
    hex(&sha256(key.as_bytes()))
}

fn meta_path(bucket: &str, key: &str) -> String {
    format!("r2/{bucket}/m/{}", h(key))
}

fn data_path(bucket: &str, key: &str, version: &str) -> String {
    format!("r2/{bucket}/d/{}.{version}", h(key))
}

fn upload_path(bucket: &str, id: &str) -> String {
    format!("r2/{bucket}/u/{id}")
}

/// A bucket name is one segment of `[a-z0-9-]`, as R2 bucket names are.
pub fn bucket_ok(b: &str) -> bool {
    !b.is_empty() && b.len() <= 63 && b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// Replaces `path` with `bytes` atomically and durably: temp, fsync, rename, fsync the directory.
fn replace(fs: &mut impl Fs, path: &str, bytes: &[u8], nonce: u64) -> Result<(), FsError> {
    let tmp = format!("{}/{}.{nonce:016x}", blob::TMP, path.replace('/', "%"));
    fs.write(&tmp, bytes)?;
    fs.fsync(&tmp)?;
    fs.rename(&tmp, path)?;
    fs.fsync_dir(path.rsplit_once('/').map_or("", |(d, _)| d))
}

/// Removes `path` durably.
fn remove(fs: &mut impl Fs, path: &str) -> Result<(), FsError> {
    fs.remove(path)?;
    fs.fsync_dir(path.rsplit_once('/').map_or("", |(d, _)| d))
}

#[derive(Serialize, Deserialize)]
struct Upload {
    key: String,
    custom: Vec<(String, String)>,
}

impl Store {
    pub fn new(nonce: u64) -> Store {
        Store { index: BTreeMap::new(), nonce }
    }

    /// Loads `bucket`'s index from its metadata files the first time it is named, and removes the data files a crash
    /// left that no metadata names. `blob::start` removes the temp files when `graft-blob` starts.
    pub fn load(&mut self, fs: &mut impl Fs, bucket: &str) -> Result<(), R2Error> {
        if self.index.contains_key(bucket) {
            return Ok(());
        }
        let mut idx = BTreeMap::new();
        for f in fs.list(&format!("r2/{bucket}/m"))? {
            let Some(raw) = fs.read(&format!("r2/{bucket}/m/{f}"))? else { continue };
            let m: Meta =
                serde_json::from_slice(&raw).map_err(|e| R2Error::internal(format!("{bucket}/m/{f}: {e}")))?;
            idx.insert(m.key.clone(), m);
        }
        let named: std::collections::BTreeSet<String> =
            idx.values().map(|m| format!("{}.{}", h(&m.key), m.version)).collect();
        let orphans: Vec<String> =
            fs.list(&format!("r2/{bucket}/d"))?.into_iter().filter(|f| !named.contains(f)).collect();
        for f in &orphans {
            fs.remove(&format!("r2/{bucket}/d/{f}"))?;
        }
        if !orphans.is_empty() {
            fs.fsync_dir(&format!("r2/{bucket}/d"))?;
        }
        self.index.insert(bucket.to_owned(), idx);
        Ok(())
    }

    fn next(&mut self) -> u64 {
        self.nonce = self.nonce.wrapping_add(1);
        self.nonce
    }

    fn have(&self, bucket: &str, key: &str) -> Option<&Meta> {
        self.index.get(bucket).and_then(|b| b.get(key))
    }

    pub fn head(&self, bucket: &str, key: &str) -> Result<Meta, R2Error> {
        self.have(bucket, key).cloned().ok_or_else(R2Error::no_such_key)
    }

    /// The object and its bytes in `range` (offset, length), checked whole against the recorded SHA-256. A failed
    /// `only_if` is a 412 carrying the object, as R2 answers it.
    pub fn get(
        &self,
        fs: &impl Fs,
        bucket: &str,
        key: &str,
        range: Option<(Option<u64>, Option<u64>, Option<u64>)>,
        only_if: &OnlyIf,
    ) -> Result<Got, R2Error> {
        let m = self.head(bucket, key)?;
        if !only_if.holds(Some(&m)) {
            return Err(R2Error::precondition(Some(m)));
        }
        let want: [u8; 32] = (0..32)
            .map(|i| u8::from_str_radix(&m.sha256[2 * i..2 * i + 2], 16).unwrap_or(0))
            .collect::<Vec<_>>()
            .try_into()
            .expect("32 bytes");
        let bytes = match blob::get(fs, &data_path(bucket, key, &m.version), &want) {
            Ok(Some(b)) => b,
            Ok(None) => return Err(R2Error::internal(format!("{key}: its data file is missing"))),
            Err(BlobError::Corrupt) => return Err(R2Error::internal(format!("{key}: corrupt on disk, not served"))),
            Err(e) => return Err(e.into()),
        };
        let (off, len) = match range {
            None => (0, m.size),
            Some((_, _, Some(suffix))) => {
                let s = suffix.min(m.size);
                (m.size - s, s)
            }
            Some((off, len, None)) => {
                let off = off.unwrap_or(0);
                if off > m.size {
                    return Err(R2Error::new(416, 10039, "The requested range is not satisfiable."));
                }
                (off, len.unwrap_or(m.size - off).min(m.size - off))
            }
        };
        let body = bytes[off as usize..(off + len) as usize].to_vec();
        Ok((m, body, (off, len)))
    }

    /// Stores `bytes` under `key` unless `only_if` fails, a 412 the binding's put answers as null.
    #[allow(clippy::too_many_arguments)]
    pub fn put(
        &mut self,
        fs: &mut impl Fs,
        bucket: &str,
        key: &str,
        bytes: &[u8],
        custom: Vec<(String, String)>,
        sha256_given: Option<[u8; 32]>,
        only_if: &OnlyIf,
        now: u64,
    ) -> Result<Meta, R2Error> {
        if !only_if.holds(self.have(bucket, key)) {
            return Err(R2Error::precondition(None));
        }
        let sum = sha256(bytes);
        if sha256_given.is_some_and(|g| g != sum) {
            return Err(R2Error::bad_digest());
        }
        let n = self.next();
        let version = format!("{n:016x}");
        blob::put(fs, &data_path(bucket, key, &version), bytes, self.next())?;
        let m = Meta {
            key: key.into(),
            version,
            size: bytes.len() as u64,
            sha256: hex(&sum),
            sha256_given: sha256_given.is_some(),
            uploaded: now,
            custom,
        };
        let n = self.next();
        replace(fs, &meta_path(bucket, key), &serde_json::to_vec(&m).expect("json"), n)?;
        let old = self.index.entry(bucket.into()).or_default().insert(key.into(), m.clone());
        if let Some(o) = old {
            remove(fs, &data_path(bucket, key, &o.version))?;
        }
        Ok(m)
    }

    pub fn delete(&mut self, fs: &mut impl Fs, bucket: &str, keys: &[String]) -> Result<(), R2Error> {
        for k in keys {
            let Some(m) = self.index.get_mut(bucket).and_then(|b| b.remove(k)) else { continue };
            remove(fs, &meta_path(bucket, k))?;
            remove(fs, &data_path(bucket, k, &m.version))?;
        }
        Ok(())
    }

    /// One page of `prefix`'s keys after `start_after` (a cursor is the last key it returned, hex), at most `limit`,
    /// with keys under `delimiter` folded into their prefixes.
    pub fn list(
        &self,
        bucket: &str,
        prefix: &str,
        delimiter: Option<&str>,
        start_after: Option<&str>,
        limit: usize,
    ) -> Listed {
        let mut out = Listed { objects: Vec::new(), prefixes: Vec::new(), cursor: None };
        let Some(b) = self.index.get(bucket) else { return out };
        let mut last = None;
        for (k, m) in b.range(prefix.to_owned()..) {
            if !k.starts_with(prefix) {
                break;
            }
            if start_after.is_some_and(|s| k.as_str() <= s) {
                continue;
            }
            if out.objects.len() + out.prefixes.len() == limit {
                out.cursor = last.map(|l: &String| hex(l.as_bytes()));
                break;
            }
            match delimiter.filter(|d| !d.is_empty()).and_then(|d| k[prefix.len()..].find(d).map(|i| (i, d))) {
                Some((i, d)) => {
                    let p = k[..prefix.len() + i + d.len()].to_owned();
                    if start_after.is_some_and(|s| s.starts_with(&p)) {
                        continue;
                    }
                    if out.prefixes.last() != Some(&p) {
                        out.prefixes.push(p);
                    }
                }
                None => out.objects.push(m.clone()),
            }
            last = Some(k);
        }
        out
    }

    pub fn create_upload(
        &mut self,
        fs: &mut impl Fs,
        bucket: &str,
        key: &str,
        custom: Vec<(String, String)>,
    ) -> Result<String, R2Error> {
        let id = format!("{:016x}", self.next());
        let u = Upload { key: key.into(), custom };
        let n = self.next();
        replace(fs, &upload_path(bucket, &id), &serde_json::to_vec(&u).expect("json"), n)?;
        Ok(id)
    }

    fn upload(&self, fs: &impl Fs, bucket: &str, key: &str, id: &str) -> Result<Upload, R2Error> {
        if !id.bytes().all(|c| c.is_ascii_hexdigit()) || id.is_empty() {
            return Err(R2Error::no_such_upload());
        }
        let raw = fs.read(&upload_path(bucket, id))?.ok_or_else(R2Error::no_such_upload)?;
        let u: Upload = serde_json::from_slice(&raw).map_err(|e| R2Error::internal(e.to_string()))?;
        if u.key != key {
            return Err(R2Error::no_such_upload());
        }
        Ok(u)
    }

    /// Stores one part durably and answers its etag, which names its file.
    pub fn upload_part(
        &mut self,
        fs: &mut impl Fs,
        bucket: &str,
        key: &str,
        id: &str,
        part: u16,
        bytes: &[u8],
    ) -> Result<String, R2Error> {
        self.upload(fs, bucket, key, id)?;
        let etag = format!("{part}-{:016x}", self.next());
        blob::put(fs, &format!("{}.{etag}", upload_path(bucket, id)), bytes, self.next())?;
        Ok(etag)
    }

    /// Joins the named parts in order and stores them as one object, durably, then removes the upload.
    pub fn complete(
        &mut self,
        fs: &mut impl Fs,
        bucket: &str,
        key: &str,
        id: &str,
        parts: &[(u16, String)],
        now: u64,
    ) -> Result<Meta, R2Error> {
        let u = self.upload(fs, bucket, key, id)?;
        let mut body = Vec::new();
        let mut sorted = parts.to_vec();
        sorted.sort();
        for (n, etag) in &sorted {
            if !etag.starts_with(&format!("{n}-")) || !etag.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
                return Err(R2Error::invalid_part());
            }
            let b = fs.read(&format!("{}.{etag}", upload_path(bucket, id)))?.ok_or_else(R2Error::invalid_part)?;
            body.extend_from_slice(&b);
        }
        let m = self.put(fs, bucket, key, &body, u.custom, None, &OnlyIf::default(), now)?;
        self.drop_upload(fs, bucket, id)?;
        Ok(m)
    }

    pub fn abort(&mut self, fs: &mut impl Fs, bucket: &str, key: &str, id: &str) -> Result<(), R2Error> {
        self.upload(fs, bucket, key, id)?;
        self.drop_upload(fs, bucket, id)
    }

    /// The upload's parts, then its record, so a crash between leaves a record a retry finds.
    fn drop_upload(&mut self, fs: &mut impl Fs, bucket: &str, id: &str) -> Result<(), R2Error> {
        let dir = format!("r2/{bucket}/u");
        for f in fs.list(&dir)?.into_iter().filter(|f| f.starts_with(&format!("{id}."))) {
            fs.remove(&format!("{dir}/{f}"))?;
        }
        remove(fs, &upload_path(bucket, id))?;
        Ok(())
    }
}

/// One answer on the binding's wire: status, headers, body.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

fn error(e: R2Error) -> Reply {
    let mut headers =
        vec![("cf-r2-error", json!({ "message": e.message, "version": 1, "v4code": e.code }).to_string())];
    let body = match &e.object {
        Some(m) => {
            let b = m.wire(None).to_string().into_bytes();
            headers.push(("cf-r2-metadata-size", b.len().to_string()));
            b
        }
        None => Vec::new(),
    };
    Reply { status: e.status, headers, body }
}

/// Metadata JSON, then `value`, with the metadata's length in `cf-r2-metadata-size`.
fn ok(meta: &Value, value: &[u8]) -> Reply {
    let mut body = meta.to_string().into_bytes();
    let n = body.len();
    body.extend_from_slice(value);
    Reply { status: 200, headers: vec![("cf-r2-metadata-size", n.to_string())], body }
}

fn custom(v: &Value) -> Vec<(String, String)> {
    v["customFields"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| {
                    (f["k"].as_str().unwrap_or_default().to_owned(), f["v"].as_str().unwrap_or_default().to_owned())
                })
                .collect()
        })
        .unwrap_or_default()
}

fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    s.len()
        .is_multiple_of(2)
        .then(|| (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect())?
}

/// One binding request on `bucket`: a read carries its JSON in `cf-r2-request` (`header`); a write's body is the JSON
/// and then the value, split at `cf-r2-metadata-size`.
pub fn serve(
    store: &mut Store,
    fs: &mut impl Fs,
    bucket: &str,
    header: Option<&str>,
    metadata_size: Option<usize>,
    body: &[u8],
    now: u64,
) -> Reply {
    match serve_inner(store, fs, bucket, header, metadata_size, body, now) {
        Ok(r) => r,
        Err(e) => error(e),
    }
}

fn serve_inner(
    store: &mut Store,
    fs: &mut impl Fs,
    bucket: &str,
    header: Option<&str>,
    metadata_size: Option<usize>,
    body: &[u8],
    now: u64,
) -> Result<Reply, R2Error> {
    if !bucket_ok(bucket) {
        return Err(R2Error::invalid("x-graft-bucket names no bucket"));
    }
    store.load(fs, bucket)?;
    let (req, value): (Value, &[u8]) = match (header, metadata_size) {
        (Some(h), _) => (serde_json::from_str(h).map_err(|e| R2Error::invalid(&e.to_string()))?, &[][..]),
        (None, Some(n)) if n <= body.len() => {
            (serde_json::from_slice(&body[..n]).map_err(|e| R2Error::invalid(&e.to_string()))?, &body[n..])
        }
        _ => return Err(R2Error::invalid("Metadata missing or invalid")),
    };
    let key = req["object"].as_str().unwrap_or_default();
    let only_if = OnlyIf::parse(&req["onlyIf"]);
    match req["method"].as_str().unwrap_or_default() {
        "head" => Ok(ok(&store.head(bucket, key)?.wire(None), &[])),
        "get" => {
            let r = &req["range"];
            let range = r.is_object().then(|| (num(&r["offset"]), num(&r["length"]), num(&r["suffix"])));
            let (m, bytes, span) = store.get(fs, bucket, key, range, &only_if)?;
            Ok(ok(&m.wire(range.map(|_| span)), &bytes))
        }
        "list" => {
            let start = req["cursor"]
                .as_str()
                .and_then(unhex)
                .and_then(|b| String::from_utf8(b).ok())
                .or_else(|| req["startAfter"].as_str().map(str::to_owned));
            let limit = req["limit"].as_u64().unwrap_or(1000).clamp(1, 1000) as usize;
            let l = store.list(
                bucket,
                req["prefix"].as_str().unwrap_or_default(),
                req["delimiter"].as_str(),
                start.as_deref(),
                limit,
            );
            let mut v = json!({
                "objects": l.objects.iter().map(|m| m.wire(None)).collect::<Vec<_>>(),
                "truncated": l.cursor.is_some(),
                "delimitedPrefixes": l.prefixes,
            });
            if let Some(c) = l.cursor {
                v["cursor"] = json!(c);
            }
            Ok(ok(&v, &[]))
        }
        "put" => {
            let given = match req["sha256"].as_str() {
                Some(h) => Some(
                    unhex(h).and_then(|b| <[u8; 32]>::try_from(b).ok()).ok_or_else(|| R2Error::invalid("sha256"))?,
                ),
                None => None,
            };
            let m = store.put(fs, bucket, key, value, custom(&req), given, &only_if, now)?;
            Ok(ok(&m.wire(None), &[]))
        }
        "delete" => {
            let keys: Vec<String> = match req["objects"].as_array() {
                Some(a) => a.iter().filter_map(|k| k.as_str().map(str::to_owned)).collect(),
                None => vec![key.to_owned()],
            };
            store.delete(fs, bucket, &keys)?;
            Ok(Reply { status: 200, headers: Vec::new(), body: Vec::new() })
        }
        "createMultipartUpload" => {
            let id = store.create_upload(fs, bucket, key, custom(&req))?;
            Ok(ok(&json!({ "uploadId": id }), &[]))
        }
        "uploadPart" => {
            let id = req["uploadId"].as_str().unwrap_or_default();
            let part = req["partNumber"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0);
            let part = part.ok_or_else(|| R2Error::invalid("partNumber"))?;
            let etag = store.upload_part(fs, bucket, key, id, part, value)?;
            Ok(ok(&json!({ "etag": etag }), &[]))
        }
        "completeMultipartUpload" => {
            let id = req["uploadId"].as_str().unwrap_or_default();
            let parts: Vec<(u16, String)> = req["parts"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|p| {
                            Some((u16::try_from(p["part"].as_u64()?).ok()?, p["etag"].as_str()?.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let m = store.complete(fs, bucket, key, id, &parts, now)?;
            Ok(ok(&m.wire(None), &[]))
        }
        "abortMultipartUpload" => {
            store.abort(fs, bucket, key, req["uploadId"].as_str().unwrap_or_default())?;
            Ok(Reply { status: 200, headers: Vec::new(), body: Vec::new() })
        }
        m => Err(R2Error::invalid(&format!("method {m:?}"))),
    }
}
