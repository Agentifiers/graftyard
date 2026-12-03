//! `graftyard restore plan` (`design/DESIGN.md`, "Install operations", Whole-install restore, steps 1 to 3;
//! `decisions/DECISIONS.md`, "`restore-new-install`"): reads the vault bucket as the vault Worker wrote it and reports,
//! for a named cutoff, each chain's index at the cutoff, where its rows start, the packs they need, and the chains
//! that cannot be restored to it. The restore genesis itself is `graftyard genesis --restore-from --cutoff`.
//!
//! The bucket is read over R2's S3 API with a read-only token for the vault bucket, signed as the lifeboat signs its
//! feed reads (`graftyard_lifeboat::feed::S3`), or from a local copy of it (`--dir`), such as one `rclone sync` made.
//! The credentials come from the environment, never from the command line: `VAULT_S3_URL`, `VAULT_S3_KEY_ID`, and
//! `VAULT_S3_SECRET`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use graftyard_lifeboat::feed::{S3, listed};
use graftyard_types::Timestamp;
use graftyard_vault::restore::{Plan, plan};
use graftyard_vault::{STATE_KEY, VaultState};
use serde_json::{Value, json};

use crate::config::{Res, now};

/// The prefixes the planner reads: the feed objects and entry pages hold the rows; only the snapshot keys are needed.
const READ: [&str; 2] = ["feed/", "entries/"];
const KEYS_ONLY: &str = "snapshot/";
const LIST_MAX: usize = 1000;

/// Where the vault bucket is read from.
pub enum Source {
    S3(S3),
    Dir(PathBuf),
}

impl Source {
    /// The S3 source from `VAULT_S3_URL`, `VAULT_S3_KEY_ID`, and `VAULT_S3_SECRET`.
    pub fn s3_from_env(bucket: &str) -> Res<Source> {
        let v = |k: &str| std::env::var(k).map_err(|_| format!("{k} is not set: the vault bucket's read token"));
        Ok(Source::S3(S3 {
            endpoint: v("VAULT_S3_URL")?,
            bucket: bucket.into(),
            key_id: v("VAULT_S3_KEY_ID")?,
            secret: v("VAULT_S3_SECRET")?,
            region: "auto".into(),
        }))
    }

    fn list(&self, prefix: &str) -> Res<Vec<String>> {
        match self {
            Source::Dir(d) => {
                let mut out = Vec::new();
                walk(d, d, &mut out)?;
                out.retain(|k| k.starts_with(prefix));
                out.sort();
                Ok(out)
            }
            Source::S3(s3) => {
                let mut out: Vec<String> = Vec::new();
                loop {
                    let max = LIST_MAX.to_string();
                    let mut q = vec![("list-type", "2"), ("prefix", prefix), ("max-keys", max.as_str())];
                    if let Some(after) = out.last() {
                        q.push(("start-after", after.as_str()));
                    }
                    let (keys, more) = listed(&String::from_utf8_lossy(&call(s3, None, &q)?.ok_or("no bucket")?));
                    let done = !more || keys.is_empty();
                    out.extend(keys);
                    if done {
                        return Ok(out);
                    }
                }
            }
        }
    }

    fn get(&self, key: &str) -> Res<Option<Vec<u8>>> {
        match self {
            Source::Dir(d) => match fs::read(d.join(key)) {
                Ok(b) => Ok(Some(b)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(format!("{key}: {e}")),
            },
            Source::S3(s3) => call(s3, Some(key), &[]),
        }
    }
}

/// Every file under `dir`, as a key relative to `root`.
fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Res<()> {
    for e in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_dir() {
            walk(root, &p, out)?;
        } else if let Ok(k) = p.strip_prefix(root) {
            out.push(k.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

/// A signed GET; `None` for a 404.
fn call(s3: &S3, key: Option<&str>, query: &[(&str, &str)]) -> Res<Option<Vec<u8>>> {
    let signed = s3.get(key, query, now().0);
    let mut req = ureq::get(&signed.url);
    for (k, v) in &signed.headers {
        req = req.set(k, v);
    }
    let what = key.unwrap_or("the bucket list");
    match req.call() {
        Ok(r) => {
            let mut b = Vec::new();
            std::io::Read::read_to_end(&mut r.into_reader(), &mut b).map_err(|e| format!("{what}: {e}"))?;
            Ok(Some(b))
        }
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

/// A cutoff as ms since the epoch, or an RFC 3339 UTC time such as `2026-12-03T09:00:00Z`.
pub fn parse_cutoff(s: &str) -> Res<Timestamp> {
    if let Ok(ms) = s.parse::<u64>() {
        return Ok(Timestamp(ms));
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let shape = s.len() >= 20 && s.ends_with('Z') && s.get(10..11) == Some("T");
    let parts = (n(0..4), n(5..7), n(8..10), n(11..13), n(14..16), n(17..19));
    let (Some(y), Some(m), Some(d), Some(hh), Some(mm), Some(ss)) = parts else {
        return Err(format!("cutoff {s:?}: ms since the epoch or YYYY-MM-DDTHH:MM:SSZ"));
    };
    if !shape || !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 59 {
        return Err(format!("cutoff {s:?}: ms since the epoch or YYYY-MM-DDTHH:MM:SSZ"));
    }
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d - 719_469;
    let secs = u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).map_err(|_| format!("cutoff {s:?}"))?;
    Ok(Timestamp(secs * 1000))
}

/// Reads what the planner needs from the vault bucket and plans the restore to `cutoff`.
pub fn read_plan(src: &Source, cutoff: Timestamp) -> Res<(Plan, usize)> {
    let mut objects = BTreeMap::new();
    for prefix in READ {
        for k in src.list(prefix)? {
            let body = src.get(&k)?.ok_or_else(|| format!("{k}: listed, then not found"))?;
            objects.insert(k, body);
        }
    }
    for k in src.list(KEYS_ONLY)? {
        objects.insert(k, Vec::new());
    }
    let state = match src.get(STATE_KEY)? {
        Some(b) => VaultState::decode(&b)?,
        None => return Err(format!("the bucket has no {STATE_KEY}: is it a vault bucket?")),
    };
    Ok((plan(&objects, &state.networks, cutoff)?, objects.len()))
}

/// The report `restore plan` writes: every chain's index at the cutoff and what it needs, and the chains that cannot
/// be restored to it.
pub fn report(p: &Plan, cutoff: Timestamp) -> Value {
    let chains: serde_json::Map<String, Value> = p
        .chains
        .iter()
        .map(|(c, cp)| {
            let snapshot: Vec<String> = cp.snapshot.iter().map(ToString::to_string).collect();
            let packs: Vec<Value> = cp
                .packs
                .iter()
                .map(|n| json!({ "network": n.network.0.0, "id": n.id.to_string(), "bytes": n.bytes, "sha256": n.checksum.hex() }))
                .collect();
            let v = json!({
                "index": cp.index().0,
                "first": cp.first.0,
                "rows": cp.rows.len(),
                "snapshot": snapshot,
                "packs": packs,
                "stuck": cp.stuck,
            });
            (c.to_string(), v)
        })
        .collect();
    let stuck: Vec<&String> = chains.iter().filter(|(_, v)| !v["stuck"].is_null()).map(|(k, _)| k).collect();
    json!({
        "cutoff": cutoff.0,
        "newest": p.newest.map(|t| t.0),
        // The restore's point: the newest row it takes. The RPO is the time from here to the loss.
        "behind_cutoff_ms": p.newest.map(|t| cutoff.0.saturating_sub(t.0)),
        "chains": chains,
        "stuck": stuck,
    })
}

/// `graftyard restore plan`: writes the report to `out` and prints its summary. Fails when any chain is stuck, after
/// writing the report, so the operator sees which.
pub fn plan_cmd(src: &Source, cutoff: Timestamp, out: &Path) -> Res<()> {
    let (p, read) = read_plan(src, cutoff)?;
    let r = report(&p, cutoff);
    fs::write(out, serde_json::to_vec_pretty(&r).expect("json")).map_err(|e| format!("{}: {e}", out.display()))?;
    let packs: usize = p.chains.values().map(|c| c.packs.len()).sum();
    let rows: usize = p.chains.values().map(|c| c.rows.len()).sum();
    println!(
        "read {read} objects; {} chains to cutoff {} ms: {rows} rows, {packs} packs; newest row at {:?}; wrote {}",
        p.chains.len(),
        cutoff.0,
        p.newest.map(|t| t.0),
        out.display()
    );
    let stuck = r["stuck"].as_array().map_or(0, Vec::len);
    if stuck > 0 {
        return Err(format!("{stuck} chains cannot be restored to the cutoff; {} lists them", out.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use graftyard_git::export::{self, ChangeBatch, ExportObject};
    use graftyard_raft::{EntryBody, Format, LogEntry, Term, TierSet, codec};
    use graftyard_types::{ChainId, Digest, Index, TokenShard};

    use super::*;
    use crate::genesis::tests::{scratch, serve};

    fn row(i: u64, at: u64) -> Vec<u8> {
        codec::to_bytes(&LogEntry::<()> {
            term: Term(1),
            index: Index(i),
            prev: Digest([0; 32]),
            format: Format { family: 0x11, version: 1 },
            tiers: TierSet::CORE,
            at: Timestamp(at),
            requests: Default::default(),
            extend: None,
            body: EntryBody::Noop,
        })
    }

    /// A vault bucket on disk as the vault Worker writes it: `tokens:3`'s rows 1 to 3 in one feed object, written a
    /// minute apart, and `tokens:4`'s rows 1 and 3 with 2 in neither the feed nor an entries page.
    fn bucket(dir: &Path) {
        let put = |k: &str, b: &[u8]| {
            let p = dir.join(k);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        let (a, b) = (ChainId::Tokens(TokenShard(3)), ChainId::Tokens(TokenShard(4)));
        let o = ExportObject {
            batch: ChangeBatch { minute: 1, seq: 0, chains: vec![(a, Index(3)), (b, Index(1))] },
            entries: vec![
                (a, Index(1), vec![row(1, 60_000), row(2, 120_000), row(3, 180_000)]),
                (b, Index(1), vec![row(1, 60_000)]),
            ],
        };
        put("feed/000000000001/0000000000", &export::encode_object(&o));
        let mut page = Vec::new();
        export::frame(&mut page, &row(3, 61_000));
        put(&graftyard_vault::entries_key(b, Index(3), Index(3)), &page);
        put(STATE_KEY, &VaultState::default().encode());
    }

    /// `restore plan` over a copy of the vault bucket: each chain's index at the cutoff (an entry written exactly at
    /// it counts), the restore's newest row, and a chain with a gap below the cutoff named stuck, which fails the
    /// command after the report is written.
    #[test]
    fn restore_plan_reports_each_chains_index_at_the_cutoff_and_fails_on_a_stuck_one() {
        let dir = scratch();
        bucket(&dir.join("bucket"));
        let out = dir.join("plan.json");
        let err = plan_cmd(&Source::Dir(dir.join("bucket")), Timestamp(120_000), &out).unwrap_err();
        assert!(err.contains("1 chains cannot be restored"), "{err}");
        let r: Value = serde_json::from_slice(&fs::read(&out).unwrap()).unwrap();
        assert_eq!(r["chains"]["tokens:3"]["index"], json!(2));
        assert_eq!(r["chains"]["tokens:3"]["stuck"], Value::Null);
        assert_eq!(r["chains"]["tokens:4"]["stuck"], json!("entry 2 is not in the vault"));
        assert_eq!(r["stuck"], json!(["tokens:4"]));
        assert_eq!((r["newest"].clone(), r["behind_cutoff_ms"].clone()), (json!(120_000), json!(0)));
        // A bucket with no vault state is no vault bucket.
        fs::remove_file(dir.join("bucket").join(STATE_KEY)).unwrap();
        assert!(read_plan(&Source::Dir(dir.join("bucket")), Timestamp(1)).is_err_and(|e| e.contains("no state/vault")));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Over R2's S3 API, a list that R2 truncates is read page after page, each from the last key of the one before,
    /// every request SigV4-signed with the read token.
    #[test]
    fn an_s3_list_reads_every_page() {
        let page = |keys: &[&str], more: bool| {
            let c: String = keys.iter().map(|k| format!("<Contents><Key>{k}</Key></Contents>")).collect();
            format!("<ListBucketResult><IsTruncated>{more}</IsTruncated>{c}</ListBucketResult>")
        };
        let (a, b) = (page(&["feed/1", "feed/2"], true), page(&["feed/3"], false));
        let (url, seen) = serve(2, move |s| (200, if s.line.contains("start-after") { b.clone() } else { a.clone() }));
        let src = Source::S3(S3 {
            endpoint: url,
            bucket: "graft-vault".into(),
            key_id: "k".into(),
            secret: "s".into(),
            region: "auto".into(),
        });
        assert_eq!(src.list("feed/").unwrap(), ["feed/1", "feed/2", "feed/3"]);
        let (first, second) = (seen.recv().unwrap(), seen.recv().unwrap());
        assert!(first.line.starts_with("GET /graft-vault?list-type=2&max-keys=1000&prefix=feed%2F "), "{}", first.line);
        assert!(second.line.contains("start-after=feed%2F2"), "{}", second.line);
        assert!(
            first.headers.iter().any(|(k, v)| k == "authorization" && v.starts_with("AWS4-HMAC-SHA256 Credential=k/"))
        );
    }

    #[test]
    fn a_cutoff_is_ms_or_an_rfc3339_utc_time() {
        assert_eq!(parse_cutoff("1800000000123"), Ok(Timestamp(1_800_000_000_123)));
        assert_eq!(parse_cutoff("1970-01-01T00:00:00Z"), Ok(Timestamp(0)));
        assert_eq!(parse_cutoff("2024-03-01T00:00:00Z"), Ok(Timestamp(1_709_251_200_000)));
        assert_eq!(parse_cutoff("2026-12-03T09:30:15Z"), Ok(Timestamp(1_796_290_215_000)));
        for bad in ["2026-12-03 09:30:15", "2026-13-03T09:30:15Z", "2026-12-03T09:30:15+01:00", "yesterday"] {
            assert!(parse_cutoff(bad).is_err(), "{bad}");
        }
    }
}
