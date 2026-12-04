//! `graftyard restore plan` (`design/DESIGN.md`, "Install operations", Whole-install restore, steps 1 to 3;
//! `decisions/DECISIONS.md`, "`restore-new-install`"): reads the vault bucket as the vault Worker wrote it and reports,
//! for a named cutoff, each chain's index at the cutoff, where its rows start, the packs they need, and the chains
//! that cannot be restored to it. The restore genesis itself is `graftyard genesis --restore-from --cutoff`.
//!
//! The bucket is read over R2's S3 API with a read-only token for the vault bucket, signed as the lifeboat signs its
//! feed reads (`graftyard_lifeboat::feed::S3`), or from a local copy of it (`--dir`), such as one `rclone sync` made.
//! The credentials come from the environment, never from the command line: `VAULT_S3_URL`, `VAULT_S3_KEY_ID`, and
//! `VAULT_S3_SECRET`.
//!
//! `restore apply` copies the packs the restored rows name into the new install's site buckets (step 3,
//! `decisions/DECISIONS.md`, "`restore-packs`") over the same API with a token that writes them: `SITE_S3_URL`,
//! `SITE_S3_KEY_ID`, and `SITE_S3_SECRET`. The CLI reads each pack from the vault, checks its bytes against the row's
//! `PackRef` checksum, and puts it create-only into every site bucket, then the `Committed` marker into each bucket
//! that took it. A chain with a pack that is missing, does not match, or did not reach two regions is held read-only by
//! the manifest and listed in the report.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use graftyard_git::store::{Copies, PutOutcome, durable_sites, marker_meta};
use graftyard_git::{Marker, R2Key};
use graftyard_lifeboat::feed::{S3, Signed, listed};
use graftyard_types::{Region, SiteId, Timestamp};
use graftyard_vault::restore::{PackNeed, Plan, plan};
use graftyard_vault::{STATE_KEY, VaultState};
use serde_json::{Value, json};

use graftyard_identity::NamesEvent;
use graftyard_raft::{EntryBody, LogEntry};
use graftyard_release::InstallId;
use graftyard_release::accept_genesis;
use graftyard_release::restore::RestoreManifest;
use graftyard_types::{AccountId, ChainId, Digest, Index, RepoId};
use sha2::{Digest as _, Sha256};

use crate::config::{InstallToml, Res, hex, now, read_private_key};

/// The edge's restore route (`workers/edge/src/restore.rs`).
pub const RESTORE_PATH: &str = "/api/graftyard/v1/release/restore";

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

/// The order chains are restored in: `Names` first, whose `RepoOwner` rows name each repository's owner, then every
/// chain but the repositories, then the repositories, whose members check their owner (`design/DESIGN.md`, Shape,
/// `bootstrap`).
fn restore_order(c: &ChainId) -> u8 {
    match c {
        ChainId::Names(_) => 0,
        ChainId::Repo(_) | ChainId::RepoMeta(_) | ChainId::Network(_) => 2,
        _ => 1,
    }
}

/// Each repository's owner, from the plan's `Names` rows (`RepoOwner` and `ForkOwner`).
pub fn owners(p: &Plan) -> BTreeMap<RepoId, AccountId> {
    let mut out = BTreeMap::new();
    for (c, cp) in &p.chains {
        if !matches!(c, ChainId::Names(_)) {
            continue;
        }
        for row in &cp.rows {
            let Ok(e) = graftyard_raft::codec::from_bytes::<LogEntry<NamesEvent>>(row) else { continue };
            let EntryBody::Events(evs) = e.body else { continue };
            for ev in evs {
                if let NamesEvent::RepoOwner { repo, owner } | NamesEvent::ForkOwner { repo, owner, .. } = ev {
                    out.insert(repo, owner);
                }
            }
        }
    }
    out
}

/// The manifest the customer signs for `p` (`graftyard_release::restore`): every chain the plan restores, with its
/// index at the cutoff and the SHA-256 of that row, and the chains `held` read-only for a pack step 3 did not copy.
/// Refuses a plan with a stuck chain, and (step 2's rule) a chain whose rows do not start at entry 1: restoring one
/// from a snapshot is not built yet.
pub fn manifest(p: &Plan, install: InstallId, cutoff: Timestamp, held: Vec<ChainId>) -> Res<RestoreManifest> {
    let mut chains = Vec::new();
    for (c, cp) in &p.chains {
        if let Some(why) = &cp.stuck {
            return Err(format!("{c} cannot be restored to the cutoff: {why}"));
        }
        if cp.first != Index(1) {
            return Err(format!(
                "{c} starts from a snapshot at {}: a snapshot restore is not built yet",
                cp.first.0 - 1
            ));
        }
        let last = cp.rows.last().ok_or_else(|| format!("{c} has no rows"))?;
        chains.push((*c, cp.index(), Digest(Sha256::digest(last).into())));
    }
    Ok(RestoreManifest { install, cutoff, chains, held })
}

/// The new install's site buckets over R2's S3 API, each with its site and region, and a token that writes them.
pub struct Sites {
    pub s3: S3,
    pub buckets: Vec<(SiteId, Region, String)>,
}

impl Sites {
    /// install.toml's sites other than the spares, with `SITE_S3_URL`, `SITE_S3_KEY_ID`, and `SITE_S3_SECRET`.
    pub fn from_env(t: &InstallToml) -> Res<Sites> {
        let v = |k: &str| std::env::var(k).map_err(|_| format!("{k} is not set: a token that writes the site buckets"));
        let buckets: Vec<(SiteId, Region, String)> =
            t.sites.iter().filter(|s| !s.spare).map(|s| (s.id, s.region, s.bucket.clone())).collect();
        if buckets.is_empty() {
            return Err("install.toml names no site bucket".into());
        }
        let s3 = S3 {
            endpoint: v("SITE_S3_URL")?,
            bucket: String::new(),
            key_id: v("SITE_S3_KEY_ID")?,
            secret: v("SITE_S3_SECRET")?,
            region: "auto".into(),
        };
        Ok(Sites { s3, buckets })
    }

    fn of(&self, bucket: &str) -> S3 {
        S3 { bucket: bucket.into(), ..self.s3.clone() }
    }
}

fn send(signed: Signed, method: &str, body: Option<&[u8]>) -> Result<ureq::Response, Box<ureq::Error>> {
    let mut req = ureq::request(method, &signed.url);
    for (k, v) in &signed.headers {
        req = req.set(k, v);
    }
    match body {
        Some(b) => req.send_bytes(b),
        None => req.call(),
    }
    .map_err(Box::new)
}

/// A create-only put (`If-None-Match: *`) whose SHA-256 R2 checks against the bytes, with `meta` as custom metadata.
/// A key that exists counts as the same bytes only when its length is theirs: a pack id names one pack, so only an
/// earlier run of this restore put it.
fn put_new(s3: &S3, key: &str, body: &[u8], meta: &[(String, String)]) -> PutOutcome {
    use base64::Engine as _;
    let sum = Sha256::digest(body);
    let mut headers: Vec<(String, String)> = vec![
        ("if-none-match".into(), "*".into()),
        ("x-amz-checksum-sha256".into(), base64::engine::general_purpose::STANDARD.encode(sum)),
    ];
    headers.extend(meta.iter().map(|(k, v)| (format!("x-amz-meta-{k}"), v.clone())));
    let h: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    match send(s3.put(key, &hex(&sum), &h, now().0), "PUT", Some(body)) {
        Ok(_) => PutOutcome::Created,
        Err(e) if matches!(*e, ureq::Error::Status(412, _)) => match send(s3.head(key, now().0), "HEAD", None) {
            Ok(r) if r.header("content-length").and_then(|l| l.parse::<usize>().ok()) == Some(body.len()) => {
                PutOutcome::ExistedSame
            }
            Ok(_) => PutOutcome::ExistedOther,
            Err(e) => PutOutcome::Failed(format!("{}/{key}: {e}", s3.bucket)),
        },
        Err(e) => PutOutcome::Failed(format!("{}/{key}: {e}", s3.bucket)),
    }
}

/// Copies one pack from the vault into the site buckets and marks it committed where it landed: `Err` names why the
/// pack is not in two regions. A vault that does not answer fails the whole apply instead, so a rerun copies it.
fn copy_pack(src: &Source, dst: &Sites, chain: ChainId, n: &PackNeed) -> Res<Result<(), String>> {
    let key = R2Key::Pack { network: n.network, id: n.id }.to_string();
    let Some(body) = src.get(&key)? else { return Ok(Err(format!("{key} is not in the vault"))) };
    if body.len() as u64 != n.bytes || Digest(Sha256::digest(&body).into()) != n.checksum {
        return Ok(Err(format!("{key} in the vault is not the bytes the row's PackRef names")));
    }
    let results: Vec<(SiteId, Region, PutOutcome)> =
        dst.buckets.iter().map(|(s, r, b)| (*s, *r, put_new(&dst.of(b), &key, &body, &[]))).collect();
    let sites = match durable_sites(&results, Copies::TwoRegions) {
        Ok(sites) => sites,
        Err(e) => {
            let why: Vec<String> = results.iter().map(|(s, _, o)| format!("site {}: {o:?}", s.0)).collect();
            return Ok(Err(format!("{key}: {e} ({})", why.join("; "))));
        }
    };
    let m = Marker { chain, index: n.index, checksum: n.checksum, bytes: n.bytes };
    let mkey = R2Key::committed(R2Key::Pack { network: n.network, id: n.id }).expect("a pack marker").to_string();
    let mbody = serde_json::to_vec(&m).expect("marker encodes");
    let mut marked = Vec::new();
    for (s, r, b) in dst.buckets.iter().filter(|(s, ..)| sites.contains(*s)) {
        marked.push((*s, *r, put_new(&dst.of(b), &mkey, &mbody, &marker_meta(&m))));
    }
    // A pack counts only where its marker is too: the sweeper never fills or keeps an unmarked pack it cannot prove.
    if let Err(e) = durable_sites(&marked, Copies::TwoRegions) {
        return Ok(Err(format!("{mkey}: {e}")));
    }
    Ok(Ok(()))
}

/// Step 3: every pack the plan's chains name, copied from the vault into the site buckets. Answers, for each chain
/// with a pack that did not reach two regions, why, and the number of packs copied.
pub fn copy_packs(p: &Plan, src: &Source, dst: &Sites) -> Res<(BTreeMap<ChainId, Vec<String>>, usize)> {
    let (mut held, mut copied) = (BTreeMap::new(), 0);
    for (c, cp) in &p.chains {
        for n in &cp.packs {
            match copy_pack(src, dst, *c, n)? {
                Ok(()) => copied += 1,
                Err(why) => held.entry(*c).or_insert_with(Vec::new).push(why),
            }
        }
    }
    Ok((held, copied))
}

/// `graftyard restore apply`: plans the restore from the vault to the cutoff the held restore genesis names, signs the
/// manifest with the customer key, and posts each chain's rows to the edge, `Names` first and repositories last. Writes
/// each chain's answer to `out` as it goes. A chain already restored answers again from what its members hold, so a
/// failed run is run again.
pub fn apply(
    config: &Path,
    src: &Source,
    genesis: &Path,
    key: &Path,
    edge: Option<&str>,
    out: &Path,
    tokens: bool,
) -> Res<()> {
    let t = InstallToml::load(config)?;
    let anchor = t.anchor()?;
    let g = accept_genesis(&anchor, &fs::read(genesis).map_err(|e| format!("{}: {e}", genesis.display()))?)
        .map_err(|e| format!("{}: {e}", genesis.display()))?;
    let cutoff = g.restore.as_ref().map(|r| r.cutoff).ok_or("the genesis is no restore genesis")?;
    let seed = read_private_key(key)?;
    if graftyard_release::public_key(&seed) != anchor.customer {
        return Err(format!("{} is not install.toml's customer key", key.display()));
    }
    let (p, _) = read_plan(src, cutoff)?;
    // Step 3 before the rows: the manifest names the chains whose packs did not all land.
    let (held, copied) = if p.chains.values().any(|c| !c.packs.is_empty()) {
        copy_packs(&p, src, &Sites::from_env(&t)?)?
    } else {
        (BTreeMap::new(), 0)
    };
    println!("copied {copied} packs into the site buckets; {} chains held read-only", held.len());
    let m = manifest(&p, anchor.install, cutoff, held.keys().copied().collect())?;
    let signed = hex(&m.sign(&seed));
    let owners = owners(&p);
    let edge = edge.map(String::from).unwrap_or_else(|| format!("https://{}", t.zone));
    let mut order: Vec<(&ChainId, &graftyard_vault::restore::ChainPlan)> = p.chains.iter().collect();
    order.sort_by_key(|(c, _)| (restore_order(c), **c));
    // The signed manifest heads the report, so the operator keeps what the customer key signed, then the chains held
    // read-only with each missing pack.
    let held_json: serde_json::Map<String, Value> = held.iter().map(|(c, w)| (c.to_string(), json!(w))).collect();
    let mut report = serde_json::Map::from_iter([
        ("manifest".to_string(), json!(signed)),
        ("packs".to_string(), json!({ "copied": copied, "held": held_json })),
    ]);
    let mut failed = 0;
    for (c, cp) in order {
        let owner = match c {
            ChainId::Repo(r) | ChainId::RepoMeta(r) => owners.get(r).copied(),
            ChainId::Network(n) => owners.get(&n.root()).copied(),
            _ => None,
        };
        let body = json!({
            "chain": c,
            "manifest": signed,
            "rows": cp.rows.iter().map(|r| hex(r)).collect::<Vec<_>>(),
            "owner": owner,
        });
        let (status, v) = post(&format!("{}{RESTORE_PATH}", edge.trim_end_matches('/')), &body)?;
        if status != 200 {
            failed += 1;
        }
        println!("{c}: {status} index {} leader {}", cp.index().0, v["leader"]);
        report.insert(c.to_string(), json!({ "status": status, "answer": v }));
        fs::write(out, serde_json::to_vec_pretty(&report).expect("json"))
            .map_err(|e| format!("{}: {e}", out.display()))?;
    }
    if failed > 0 {
        return Err(format!(
            "{failed} of {} chains are not restored yet; {} lists them, run apply again",
            p.chains.len(),
            out.display()
        ));
    }
    println!("restored {} chains to cutoff {} ms", p.chains.len(), cutoff.0);
    // Every `Tokens` and `Names` shard the source lacked: a restored shard's group answers the create's probe and is
    // left as is.
    if tokens {
        crate::genesis::precreate_all(&edge, &fs::read(genesis).map_err(|e| format!("{}: {e}", genesis.display()))?)?;
    } else {
        println!("--no-tokens: the shards the source lacked are not created; run apply again without it");
    }
    if !held.is_empty() {
        return Err(format!(
            "{} chains are read-only for a missing pack; {} lists them under packs.held. Put each pack back in the \
             vault and run apply again",
            held.len(),
            out.display()
        ));
    }
    Ok(())
}

fn post(url: &str, body: &Value) -> Res<(u16, Value)> {
    let r = ureq::post(url).set("user-agent", "graftyard-cli").send_json(body.clone());
    let (status, r) = match r {
        Ok(r) => (r.status(), r),
        Err(ureq::Error::Status(s, r)) => (s, r),
        Err(e) => return Err(format!("{url}: {e}")),
    };
    Ok((status, r.into_json().unwrap_or(Value::Null)))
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

    /// The manifest names each chain's index at the cutoff and its last row's SHA-256, under the customer key; a stuck
    /// chain or one that starts from a snapshot is refused. `owners` reads each repository's owner from `Names` rows,
    /// a fork's from its `ForkOwner` row.
    #[test]
    fn the_manifest_names_each_chains_last_row_and_owners_come_from_names_rows() {
        use graftyard_identity::NamesEvent;
        use graftyard_types::{AccountId, DbId, NetworkId, RepoId};
        use graftyard_vault::restore::{ChainPlan, Plan};
        let id = |b: u32| DbId::pack(0, b, 1).unwrap();
        let (root, fork) = (RepoId(id(10)), RepoId(id(11)));
        let (alice, bob) = (AccountId(id(20)), AccountId(id(21)));
        let names_row = codec::to_bytes(&LogEntry::<NamesEvent> {
            term: Term(1),
            index: Index(1),
            prev: Digest([0; 32]),
            format: Format { family: 0x10, version: 4 },
            tiers: TierSet::CORE,
            at: Timestamp(60_000),
            requests: Default::default(),
            extend: None,
            body: EntryBody::Events(
                [
                    NamesEvent::RepoOwner { repo: root, owner: alice },
                    NamesEvent::ForkOwner { repo: fork, owner: bob, network: NetworkId(root.0) },
                ]
                .into_iter()
                .collect(),
            ),
        });
        let cp = |first: u64, rows: Vec<Vec<u8>>| ChainPlan {
            snapshot: vec![],
            first: Index(first),
            rows,
            packs: vec![],
            stuck: None,
        };
        let names = ChainId::Names(graftyard_types::NameShard(7));
        let tokens = ChainId::Tokens(TokenShard(3));
        let mut p = Plan::default();
        p.chains.insert(names, cp(1, vec![names_row.clone()]));
        p.chains.insert(tokens, cp(1, vec![row(1, 1), row(2, 2), row(3, 3)]));
        assert_eq!(owners(&p), BTreeMap::from([(root, alice), (fork, bob)]));

        let seed = [7u8; 32];
        let install = InstallId(graftyard_types::Ulid(42));
        let m = manifest(&p, install, Timestamp(120_000), vec![]).unwrap();
        let signed = m.sign(&seed);
        let back = RestoreManifest::verify(&signed, &graftyard_release::public_key(&seed)).unwrap();
        assert_eq!(back.chain(tokens), Some((Index(3), Digest(Sha256::digest(row(3, 3)).into()))));
        assert_eq!(back.chain(names), Some((Index(1), Digest(Sha256::digest(&names_row).into()))));
        assert!(RestoreManifest::verify(&signed, &graftyard_release::public_key(&[8; 32])).is_err());

        let mut snap = p.clone();
        snap.chains.insert(tokens, cp(3, vec![row(3, 3)]));
        assert!(
            manifest(&snap, install, Timestamp(1), vec![]).is_err_and(|e| e.contains("starts from a snapshot at 2"))
        );
        let mut stuck = p.clone();
        stuck.chains.get_mut(&tokens).unwrap().stuck = Some("entry 2 is not in the vault".into());
        assert!(
            manifest(&stuck, install, Timestamp(1), vec![]).is_err_and(|e| e.contains("entry 2 is not in the vault"))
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

    /// Step 3's copy: a pack whose vault bytes match the row's `PackRef` is put create-only into every site bucket,
    /// SigV4-signed with its SHA-256, then its `Committed` marker with the restored chain and the index of the row that
    /// names it; a pack missing from the vault, or whose vault bytes are not the ones named, is put nowhere and holds
    /// its chain; a pack only one region took holds it too.
    #[test]
    fn packs_are_copied_checked_and_marked_and_a_chain_with_a_missing_one_is_held() {
        use graftyard_git::pack::PackId;
        use graftyard_types::{DbId, NetworkId, RepoId, Ulid};
        use graftyard_vault::restore::ChainPlan;
        let dir = scratch();
        let vault = dir.join("vault");
        let net = NetworkId(DbId(77));
        let (good, wrong, gone) = (b"PACK good".to_vec(), b"PACK the vaults!".to_vec(), b"PACK never".to_vec());
        let need = |id: u128, b: &[u8], index: u64| PackNeed {
            network: net,
            id: PackId(Ulid(id)),
            checksum: Digest(Sha256::digest(b).into()),
            bytes: b.len() as u64,
            index: Index(index),
        };
        let put = |n: &PackNeed, b: &[u8]| {
            let p = vault.join(R2Key::Pack { network: n.network, id: n.id }.to_string());
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b).unwrap();
        };
        let (a, b, c) = (need(1, &good, 3), need(2, b"PACK of the row!", 4), need(3, &gone, 5));
        put(&a, &good);
        put(&b, &wrong);
        let (ok, bad) = (ChainId::Repo(RepoId(DbId(77))), ChainId::Repo(RepoId(DbId(78))));
        let cp = |packs| ChainPlan { snapshot: vec![], first: Index(1), rows: vec![], packs, stuck: None };
        let mut p = Plan::default();
        p.chains.insert(ok, cp(vec![a.clone()]));
        p.chains.insert(bad, cp(vec![b.clone(), c.clone()]));
        // Three buckets: the good pack and its marker, one each, then nothing else.
        let (url, seen) = serve(6, |_| (200, String::new()));
        let sites = |url: &str| Sites {
            s3: S3 {
                endpoint: url.into(),
                bucket: String::new(),
                key_id: "k".into(),
                secret: "s".into(),
                region: "auto".into(),
            },
            buckets: vec![
                (SiteId(0), Region::Enam, "b0".into()),
                (SiteId(1), Region::Weur, "b1".into()),
                (SiteId(2), Region::Apac, "b2".into()),
            ],
        };
        let (held, copied) = copy_packs(&p, &Source::Dir(vault.clone()), &sites(&url)).unwrap();
        assert_eq!(copied, 1);
        assert_eq!(held.keys().copied().collect::<Vec<_>>(), vec![bad]);
        assert!(held[&bad][0].contains("not the bytes the row's PackRef names"), "{:?}", held[&bad]);
        assert!(held[&bad][1].contains("is not in the vault"), "{:?}", held[&bad]);
        let reqs: Vec<_> = (0..6).map(|_| seen.recv().unwrap()).collect();
        let key = R2Key::Pack { network: net, id: a.id }.to_string();
        for (i, r) in reqs[..3].iter().enumerate() {
            assert_eq!(r.line, format!("PUT /b{i}/{key} HTTP/1.1"));
            assert_eq!(r.body, good);
            let h = |k: &str| r.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
            assert_eq!(h("if-none-match"), Some("*"));
            assert_eq!(h("x-amz-content-sha256"), Some(a.checksum.hex().as_str()));
            assert!(h("authorization").is_some_and(|v| v.contains("if-none-match;x-amz-checksum-sha256")));
        }
        for (i, r) in reqs[3..].iter().enumerate() {
            assert_eq!(r.line, format!("PUT /b{i}/committed/pack/77/{} HTTP/1.1", a.id));
            let m: Marker = serde_json::from_slice(&r.body).unwrap();
            assert_eq!(m, Marker { chain: ok, index: Index(3), checksum: a.checksum, bytes: a.bytes });
            let h = |k: &str| r.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            assert_eq!(h("x-amz-meta-chain"), Some("repo:77".into()));
            assert_eq!(h("x-amz-meta-index"), Some("3".into()));
        }
        // Only enam's two buckets take it: one region, so the chain is held and no marker is written.
        let mut p1 = Plan::default();
        p1.chains.insert(ok, cp(vec![a.clone()]));
        let (url, seen) = serve(3, |s| (if s.line.contains("/b2/") { 500 } else { 200 }, String::new()));
        let mut one = sites(&url);
        one.buckets[1].1 = Region::Enam;
        let (held, copied) = copy_packs(&p1, &Source::Dir(vault), &one).unwrap();
        assert_eq!((copied, held[&ok].len()), (0, 1));
        assert!(held[&ok][0].contains("in 1 regions"), "{:?}", held[&ok]);
        assert_eq!((0..3).filter_map(|_| seen.recv().ok()).filter(|r| r.line.contains("committed/")).count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }
}
