//! `graftyard import send <file>` (`design/DESIGN.md`, "Install operations", Import; `decisions/DECISIONS.md`,
//! "`import-route`"): signs one of `graftyard import ghes`'s request files with the customer key and sends it to the
//! edge's `POST /api/graftyard/v1/release/import`, the files its steps name first, then the requests in pages of at
//! most `IMPORT_PAGE_MAX` and `IMPORT_PAGE_BYTES`, in file order. Each run signs anew; the edge draws every request's
//! id from the requests and their positions, so a rerun after a failure joins what the earlier run committed. Writes
//! each request's answer, in file order, to `--out`, with the requests' digest and, once every request has an answer,
//! when the send completed.
//!
//! A completed send is not sent again past `IMPORT_FRESH_MS`, nor are other requests under the same `--out`
//! (`decisions/DECISIONS.md`, "`import-route`"): past the `request` rows' retention a re-send commits again, and while
//! every step that writes rows refuses an archive id or number it holds, the import's `Begin`, its git step and its
//! `Finish` commit again, and the git step would set each ref back to the archive's tip.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use graftyard_release::import::{IMPORT_FRESH_MS, IMPORT_PAGE_BYTES, IMPORT_PAGE_MAX, ImportFile, request_digest};
use graftyard_types::{ChainId, Digest, RepoId};
use serde_json::{Value, json};
use sha2::Digest as _;

use crate::config::{InstallToml, Res, hex, now, read_private_key};

pub const IMPORT_PATH: &str = "/api/graftyard/v1/release/import";
/// One call's wait: up to `IMPORT_PAGE_MAX` commits in turn, each up to the lookup's two `LOOKUP_FOR` [guess].
const CALL_FOR: std::time::Duration = std::time::Duration::from_secs(600);

pub struct SendOpts<'a> {
    pub file: &'a Path,
    /// The customer's Ed25519 private key: a 64-hex-character seed or a PEM PRIVATE KEY.
    pub key: &'a Path,
    pub edge: Option<&'a str>,
    /// Send only the requests before this position.
    pub to: Option<usize>,
    pub out: Option<&'a Path>,
}

/// Each request's text as signed and sent: its compact JSON.
fn texts(reqs: &[Value]) -> Vec<String> {
    reqs.iter().map(|r| r.to_string()).collect()
}

/// The files the requests name (`blob_files`, beside the request file), each once: its repository, SHA-256 and path.
fn blobs(dir: &Path, reqs: &[Value]) -> Res<Vec<(RepoId, Digest, PathBuf)>> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for (k, r) in reqs.iter().enumerate() {
        let Some(files) = r.get("blob_files").and_then(Value::as_array) else { continue };
        let Ok(ChainId::Repo(repo)) = serde_json::from_value::<ChainId>(r["chain"].clone()) else {
            return Err(format!("request {k} names files but is not on a repository chain"));
        };
        for f in files {
            let path = dir.join(f.as_str().ok_or_else(|| format!("request {k}: a blob_files entry is not a path"))?);
            let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let oid = Digest(sha2::Sha256::digest(&bytes).into());
            if seen.insert((repo, oid)) {
                out.push((repo, oid, path));
            }
        }
    }
    Ok(out)
}

/// The requests from `from` that fit one call: at most `IMPORT_PAGE_MAX`, and `IMPORT_PAGE_BYTES` of text unless one
/// request alone is larger.
fn page_end(texts: &[String], from: usize, to: usize) -> usize {
    let (mut end, mut bytes) = (from, 0);
    while end < to && end - from < IMPORT_PAGE_MAX && (end == from || bytes + texts[end].len() <= IMPORT_PAGE_BYTES) {
        bytes += texts[end].len();
        end += 1;
    }
    end
}

/// Refuses a send the earlier one under `out` completed, unless it is the same requests within `IMPORT_FRESH_MS`.
fn check_earlier(out: &Path, digest: &str, now: u64) -> Res<()> {
    let Ok(text) = std::fs::read(out) else { return Ok(()) };
    let v: Value = serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", out.display()))?;
    let Some(done) = v["completed"].as_u64() else { return Ok(()) };
    if v["digest"].as_str() != Some(digest) {
        return Err(format!(
            "{} records a completed send of other requests: a regenerated stage would import again (its Begin, git \
             step and Finish commit anew); send the file that completed, or move {0} aside if this is a new import",
            out.display()
        ));
    }
    if now.saturating_sub(done) > IMPORT_FRESH_MS {
        return Err(format!(
            "{} records this file's completed send more than {} h ago: the edge no longer holds every request id, so a \
             re-send would commit its Begin, git step and Finish again and set the refs back to the archive's",
            out.display(),
            IMPORT_FRESH_MS / 3_600_000
        ));
    }
    Ok(())
}

pub fn send(config: &Path, o: &SendOpts) -> Res<()> {
    let t = InstallToml::load(config)?;
    let anchor = t.anchor()?;
    let seed = read_private_key(o.key)?;
    if graftyard_release::public_key(&seed) != anchor.customer {
        return Err(format!("{} is not the customer key {} names", o.key.display(), config.display()));
    }
    let text = std::fs::read(o.file).map_err(|e| format!("{}: {e}", o.file.display()))?;
    let reqs: Vec<Value> = serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", o.file.display()))?;
    let texts = texts(&reqs);
    let dir = o.file.parent().unwrap_or(Path::new("."));
    let files = blobs(dir, &reqs)?;
    let name = o.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let file = ImportFile {
        install: anchor.install,
        issued: now(),
        name: name.clone(),
        requests: texts.iter().map(|t| request_digest(t.as_bytes())).collect(),
        blobs: files.iter().map(|(r, d, _)| (*r, *d)).collect(),
    };
    let signed = file.sign(&seed);
    let digest = file.digest().hex();
    let edge = o.edge.map(String::from).unwrap_or_else(|| format!("https://{}", t.zone));
    let url = format!("{}{IMPORT_PATH}", edge.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(CALL_FOR).build();
    let out_path = o.out.map(Path::to_path_buf).unwrap_or_else(|| o.file.with_extension("sent.json"));
    check_earlier(&out_path, &digest, file.issued.0)?;
    let mut placed = serde_json::Map::new();
    let mut outcomes = vec![Value::Null; reqs.len()];
    let write = |placed: &serde_json::Map<String, Value>, outcomes: &[Value]| -> Res<()> {
        let completed = outcomes.iter().all(|d| !d.is_null()).then(|| now().0);
        let v = json!({ "file": name, "digest": digest, "requests": reqs.len(), "placed": placed, "outcomes": outcomes,
            "completed": completed });
        std::fs::write(&out_path, serde_json::to_string_pretty(&v).expect("json") + "\n")
            .map_err(|e| format!("{}: {e}", out_path.display()))
    };
    let to = o.to.unwrap_or(reqs.len()).min(reqs.len());
    // The files every step up to `to` names, before any step: the edge refuses a step whose file no bucket holds.
    let wanted: BTreeSet<(RepoId, Digest)> = blobs(dir, &reqs[..to])?.into_iter().map(|(r, d, _)| (r, d)).collect();
    for (repo, oid, path) in files.iter().filter(|(r, d, _)| wanted.contains(&(*r, *d))) {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut body = (signed.len() as u32).to_be_bytes().to_vec();
        body.extend_from_slice(&signed);
        body.extend_from_slice(&bytes);
        let (status, v) = post(&agent, &format!("{url}?repo={}", repo.0.0), Body::Bytes(&body))?;
        if status != 200 {
            write(&placed, &outcomes)?;
            return Err(format!("placing {}: {status} {v}", path.display()));
        }
        placed.insert(oid.hex(), v["blob"].clone());
    }
    let mut from = 0;
    while from < to {
        let end = page_end(&texts, from, to);
        let body = json!({ "file": hex(&signed), "from": from, "requests": texts[from..end] });
        let (status, v) = post(&agent, &url, Body::Json(&body))?;
        for (i, x) in v["outcomes"].as_array().into_iter().flatten().enumerate() {
            outcomes[from + i] = x["done"].clone();
        }
        if status != 200 {
            write(&placed, &outcomes)?;
            return Err(format!("requests {from} to {}: {status} {}", end - 1, v["message"].as_str().unwrap_or("")));
        }
        from = end;
    }
    write(&placed, &outcomes)?;
    let refused = outcomes[..to].iter().filter(|d| d.get("refused").is_some()).count();
    println!(
        "{}: {to} of {} requests sent, {refused} refused, {} files placed; answers in {}",
        o.file.display(),
        reqs.len(),
        placed.len(),
        out_path.display()
    );
    Ok(())
}

enum Body<'a> {
    Json(&'a Value),
    Bytes(&'a [u8]),
}

fn post(agent: &ureq::Agent, url: &str, body: Body) -> Res<(u16, Value)> {
    let r = agent.post(url).set("user-agent", "graftyard-cli");
    let r = match body {
        Body::Json(v) => r.send_json(v.clone()),
        Body::Bytes(b) => r.set("content-type", "application/octet-stream").send_bytes(b),
    };
    let (status, r) = match r {
        Ok(r) => (r.status(), r),
        Err(ureq::Error::Status(s, r)) => (s, r),
        Err(e) => return Err(format!("{url}: {e}")),
    };
    Ok((status, r.into_json().unwrap_or(Value::Null)))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use graftyard_types::DbId;

    use super::*;
    use crate::genesis::tests::{scratch, serve};

    const SEED: [u8; 32] = [5; 32];

    fn install(dir: &Path) -> PathBuf {
        let p = dir.join("install.toml");
        let key = graftyard_release::public_key(&SEED).hex();
        std::fs::write(
            &p,
            format!(
                "install = \"01JM7Y00000000000000001MP0\"\naccount = \"a\"\nzone = \"z\"\ncustomer_key = \"{key}\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("customer.key"), hex(&SEED)).unwrap();
        p
    }

    #[test]
    fn a_file_goes_signed_with_its_blobs_first_then_in_pages_at_their_positions() {
        let dir = scratch();
        let config = install(&dir);
        std::fs::create_dir_all(dir.join("blobs")).unwrap();
        let sum = Digest(sha2::Sha256::digest(b"apng!").into()).hex();
        std::fs::write(dir.join("blobs").join(&sum), b"apng!").unwrap();
        // 40 requests, the 3rd naming the file twice: two calls of 32 and 8 after the one file call.
        let reqs: Vec<Value> = (0..40)
            .map(|k| {
                let mut r =
                    json!({ "kind": "graftyard.repo.command", "chain": "repo:7", "op": "Import", "cmd": { "k": k } });
                if k == 2 {
                    r["blob_files"] = json!([format!("blobs/{sum}"), format!("blobs/{sum}")]);
                }
                r
            })
            .collect();
        let file = dir.join("requests.json");
        std::fs::write(&file, serde_json::to_string_pretty(&reqs).unwrap()).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let (url, _rx) = serve(3, move |s| {
            log.lock().unwrap().push((s.line.clone(), s.body.clone()));
            if s.line.contains("?repo=") {
                return (200, json!({ "blob": { "oid": vec![0; 32], "bytes": 5, "sites": 3 } }).to_string());
            }
            let b: Value = serde_json::from_slice(&s.body).unwrap();
            let n = b["requests"].as_array().unwrap().len();
            let outs: Vec<Value> = (0..n).map(|_| json!({ "done": { "ok": { "index": 1 } } })).collect();
            (200, json!({ "outcomes": outs }).to_string())
        });
        let opts = SendOpts { file: &file, key: &dir.join("customer.key"), edge: Some(&url), to: None, out: None };
        send(&config, &opts).unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[0].0.starts_with(&format!("POST {IMPORT_PATH}?repo=7 ")), "{}", seen[0].0);
        // The file call: the signed file's length, the signed file, the bytes.
        let b = &seen[0].1;
        let n = u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
        assert_eq!(&b[4 + n..], b"apng!");
        let f = ImportFile::verify(&b[4..4 + n], &graftyard_release::public_key(&SEED)).unwrap();
        assert_eq!(f.blobs, vec![(RepoId(DbId(7)), Digest(sha2::Sha256::digest(b"apng!").into()))]);
        assert_eq!(f.name, "requests.json");
        let pages: Vec<Value> = seen[1..].iter().map(|(_, b)| serde_json::from_slice(b).unwrap()).collect();
        assert_eq!((pages[0]["from"].as_u64(), pages[1]["from"].as_u64()), (Some(0), Some(32)));
        let all: Vec<&str> =
            pages.iter().flat_map(|p| p["requests"].as_array().unwrap()).map(|t| t.as_str().unwrap()).collect();
        assert_eq!(all.len(), 40);
        // Each page is the text the file signed at its position, and both calls carry the same signed file.
        let signed = crate::config::unhex(pages[1]["file"].as_str().unwrap()).unwrap();
        assert_eq!(&signed[..], &b[4..4 + n]);
        let texts: Vec<&[u8]> = all.iter().map(|t| t.as_bytes()).collect();
        assert_eq!(f.page(0, &texts[..32]), Ok(()));
        assert_eq!(f.page(32, &texts[32..]), Ok(()));
        let out: Value = serde_json::from_slice(&std::fs::read(dir.join("requests.sent.json")).unwrap()).unwrap();
        assert_eq!(out["outcomes"].as_array().unwrap().len(), 40);
        assert_eq!((out["digest"].as_str(), out["completed"].is_u64()), (Some(f.digest().hex().as_str()), true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_completed_send_goes_again_only_as_the_same_requests_within_the_window() {
        let dir = scratch();
        let out = dir.join("r.sent.json");
        let now = 1_800_000_000_000;
        assert_eq!(check_earlier(&out, "aa", now), Ok(()), "no earlier send");
        let write = |digest: &str, completed: Option<u64>| {
            std::fs::write(&out, json!({ "digest": digest, "completed": completed }).to_string()).unwrap()
        };
        write("aa", None);
        assert_eq!(check_earlier(&out, "bb", now), Ok(()), "an unfinished send of other requests (--to) goes on");
        write("aa", Some(now - IMPORT_FRESH_MS));
        assert_eq!(check_earlier(&out, "aa", now), Ok(()), "the same requests at the window's end join");
        assert!(check_earlier(&out, "aa", now + 1).unwrap_err().contains("more than 24 h ago"));
        write("aa", Some(now));
        assert!(check_earlier(&out, "bb", now).unwrap_err().contains("other requests"), "a regenerated stage");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_page_holds_one_request_over_the_bytes_alone() {
        let big = "x".repeat(IMPORT_PAGE_BYTES);
        let t: Vec<String> = vec!["a".into(), big.clone(), "b".into(), big, "c".into()];
        assert_eq!(page_end(&t, 0, 5), 1, "a then the big one does not fit");
        assert_eq!(page_end(&t, 1, 5), 2, "the big one alone");
        assert_eq!(page_end(&t, 2, 5), 3);
        assert_eq!(page_end(&t, 4, 5), 5);
        assert_eq!(page_end(&t, 0, 0), 0);
    }

    #[test]
    fn a_key_that_is_not_the_installs_is_refused_before_anything_is_sent() {
        let dir = scratch();
        let config = install(&dir);
        std::fs::write(dir.join("other.key"), hex(&[6; 32])).unwrap();
        std::fs::write(dir.join("r.json"), "[]").unwrap();
        let opts = SendOpts {
            file: &dir.join("r.json"),
            key: &dir.join("other.key"),
            edge: Some("http://127.0.0.1:9"),
            to: None,
            out: None,
        };
        assert!(send(&config, &opts).unwrap_err().contains("is not the customer key"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
