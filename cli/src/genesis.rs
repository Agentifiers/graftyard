//! `graftyard genesis`, `graftyard sign`, and `graftyard install --genesis` (`design/DESIGN.md`, "Install
//! operations", Genesis steps 3 to 5; Shape, "Release group").

use std::fs;
use std::io::Read as _;
use std::path::Path;

use graftyard_identity::validate_record;
use graftyard_release::{
    Bound, Genesis, KeyId, Keys, ReleaseEntry, RestoreFrom, RestoreSource, SignedEntry, accept_genesis, check_genesis,
    public_key,
};
use graftyard_types::{ChainId, MemberKind, PlacementChecks, PlacementName, PlacementRecord, SiteId, SystemChain};
use serde_json::Value;
use smallvec::SmallVec;

use crate::cf::Cf;
use crate::config::{InstallToml, Mode, Res, hex, now, random, read_private_key, read_public_key};
use crate::placement::install_account;

/// The path the edge takes signed `Release` entries on.
pub const ENTRIES_PATH: &str = "/api/graftyard/v1/release/entries";
/// The body is the entry's stored bytes.
pub const ENTRY_CONTENT_TYPE: &str = "application/octet-stream";
/// The paths the edge creates `Tokens` and `Names` shard groups on, a range at a time, with the signed genesis as the
/// body.
pub const TOKENS_PATH: &str = "/api/graftyard/v1/release/tokens";
pub const NAMES_PATH: &str = "/api/graftyard/v1/release/names";
/// Shards per request (the edge's `RANGE_MAX`) and requests at once.
const TOKENS_RANGE: u16 = 16;
const TOKENS_AT_ONCE: usize = 8;
/// What install creates every group of: `Tokens` (R20) and `Names` (`decisions/DECISIONS.md`, "`signup-groups`").
const PRECREATE: [(&str, &str, u16); 2] =
    [("Tokens", TOKENS_PATH, graftyard_identity::TOKEN_SHARDS), ("Names", NAMES_PATH, graftyard_identity::NAME_SHARDS)];

const SYSTEM: [SystemChain; 4] = [SystemChain::Release, SystemChain::Names, SystemChain::Tokens, SystemChain::Ids];

/// Where the system chains go: `Solo` on the first active site under `evaluation`, otherwise the named sites (the
/// first three active sites by default) as `Tri`, or as `Na3` when they are not enam, weur, and apac. Checked with
/// `Placement::new`'s rules against the recorded `Rtt` rows. `leave-evaluation` asks for the multi-site record.
pub(crate) fn system_record(t: &InstallToml, sites: Option<&[SiteId]>, evaluation: bool) -> Res<PlacementRecord> {
    let active: Vec<SiteId> = t.sites.iter().filter(|s| !s.spare).map(|s| s.id).collect();
    let (name, sites): (PlacementName, SmallVec<[SiteId; 3]>) = if evaluation {
        let s = sites.and_then(|s| s.first().copied()).or(active.first().copied());
        (PlacementName::Solo, s.into_iter().collect())
    } else {
        let s: SmallVec<[SiteId; 3]> = match sites {
            Some(s) => s.iter().copied().collect(),
            None => active.iter().take(3).copied().collect(),
        };
        let regions: Vec<_> = s.iter().filter_map(|id| t.table().get(*id).map(|x| x.region.hint())).collect();
        let name = if regions == ["enam", "weur", "apac"] { PlacementName::Tri } else { PlacementName::Na3 };
        (name, s)
    };
    let record = PlacementRecord {
        name,
        home: sites.first().copied().unwrap_or(SiteId(0)),
        sites,
        generation: 1,
        moving_from: None,
        at: now(),
    };
    let rtt = t.rtt_rows();
    let table = t.table();
    let checks = PlacementChecks { sites: &table, separate_accounts: t.separate_accounts(), rtt: &rtt, near: &[] };
    validate_record(install_account(), &record, evaluation, &checks)
        .map_err(|e| format!("system-chain placement {:?} on {:?}: {e}", record.name, record.sites))?;
    debug_assert!(name != PlacementName::Na3 || name.kinds().iter().all(|k| *k == MemberKind::Full));
    Ok(record)
}

/// A drain or executor key pair, made on this machine. The private half goes to `graft-ops`'s Secrets Store and is
/// not kept.
fn make_key(cf: Option<(&Cf, &str)>, name: &str) -> Res<KeyId> {
    let seed: [u8; 32] = random();
    let key = public_key(&seed);
    match cf {
        Some((cf, store)) => {
            cf.put_secret(store, name, &hex(&seed), "graftyard genesis: Ed25519 seed, hex")?;
            println!("  {name}: public {} written to Secrets Store {store}; no copy kept", key.hex());
        }
        None => println!("  {name}: public {}; --offline-keys: the private half is discarded", key.hex()),
    }
    Ok(key)
}

pub struct GenesisArgs<'a> {
    pub out: &'a Path,
    pub release_key: &'a Path,
    pub vendor_key: Option<&'a Path>,
    pub sites: Option<Vec<SiteId>>,
    pub offline_keys: bool,
    /// A restore genesis's source and cutoff (`graftyard genesis --restore-from`): the new install restores into its
    /// own `InstallId`, which `init` minted (`decisions/DECISIONS.md`, "`restore-new-install`").
    pub restore: Option<RestoreFrom>,
}

pub fn genesis(config: &Path, a: GenesisArgs) -> Res<()> {
    let t = InstallToml::load(config)?;
    if t.genesis.is_some() {
        return Err("this install already has a genesis".into());
    }
    let record = system_record(&t, a.sites.as_deref(), t.evaluation)?;
    let release = read_public_key(a.release_key)?;
    let vendor = a.vendor_key.map(read_public_key).transpose()?;
    // A mode install's keys follow its mode: self-hosted names no vendor key, so no vendor-signed intent ever
    // verifies, and BYOC names the vendor's intent key ("Deployment modes").
    match (t.mode.as_ref().map(|m| m.kind), vendor) {
        (Some(Mode::SelfHosted), Some(_)) => {
            return Err("a self-hosted install names no vendor key (Keys { vendor: None }); drop --vendor-key".into());
        }
        (Some(Mode::Byoc), None) => {
            return Err("a BYOC install names the vendor's intent key: pass --vendor-key".into());
        }
        _ => {}
    }
    let anchor = t.anchor()?;
    let cf = if a.offline_keys { None } else { Some(Cf::from_env(&t.account)?) };
    let store_name = format!("graft-ops-{}", t.install.to_ascii_lowercase());
    let store = match &cf {
        Some(cf) => Some(cf.store(&store_name)?),
        None => None,
    };
    let target = cf.as_ref().zip(store.as_deref());
    // Slot 0 of each rotatable key ("Install operations", Rotation runbook): both slots are bound at install.
    let drain = make_key(target, "graftyard-drain-0")?;
    let executor = make_key(target, "graftyard-executor-0")?;
    let g = Genesis {
        install: anchor.install,
        account: install_account(),
        keys: Keys {
            generation: 0,
            customer: anchor.customer,
            vendor,
            release,
            drain,
            executor,
            agents_executor: None,
            // Each `Https` site's key, so the first table already meets the key-before-switch rule.
            ring: t
                .sites
                .iter()
                .filter_map(|s| match &s.link {
                    graftyard_types::SiteLink::Https { key, .. } => Some((s.id, KeyId(*key))),
                    graftyard_types::SiteLink::Binding { .. } => None,
                })
                .collect(),
        },
        sites: t.sites.iter().cloned().collect(),
        placements: SYSTEM.iter().map(|c| (*c, record.clone())).collect(),
        evaluation: t.evaluation,
        restore: a.restore,
    };
    let entry = SignedEntry::unsigned(
        Bound { install: anchor.install, group: ChainId::Release, prev: None, parent: None },
        ReleaseEntry::Genesis(Box::new(g)),
    );
    // Everything but the signature must already pass, so the customer signs nothing the group would refuse.
    let mut probe = entry.clone();
    probe.sigs.push((anchor.customer, graftyard_release::Signature([0; 64])));
    match check_genesis(&anchor, &probe) {
        Err(graftyard_release::Refusal::BadSignature) => {}
        Err(e) => return Err(format!("the genesis would be refused: {e}")),
        Ok(()) => unreachable!("a zero signature verified"),
    }
    let bytes = entry.encode();
    fs::write(a.out, &bytes).map_err(|e| format!("{}: {e}", a.out.display()))?;
    println!(
        "wrote unsigned genesis {} ({} bytes): install {}, {} sites, system chains {:?} on {:?}",
        a.out.display(),
        bytes.len(),
        t.install,
        t.sites.len(),
        record.name,
        record.sites.iter().map(|s| s.0).collect::<Vec<_>>()
    );
    println!(
        "not created: graft-front, the edge, graft-ops, and the Workflows script (no M1 bundle exists for them); \
         each must bind every site when it is built"
    );
    Ok(())
}

/// What the customer is about to sign, in words.
fn describe(g: &Genesis) -> String {
    let mut s = format!(
        "install {}\naccount {}\nevaluation {}\ncustomer key {}\nvendor key {}\nrelease key {}\ndrain key {}\nexecutor key {}\n",
        g.install,
        g.account.0.0,
        g.evaluation,
        g.keys.customer.hex(),
        g.keys.vendor.map(|k| k.hex()).unwrap_or_else(|| "none (self-hosted)".into()),
        g.keys.release.hex(),
        g.keys.drain.hex(),
        g.keys.executor.hex(),
    );
    for site in &g.sites {
        s += &format!(
            "site {} {} {}{} bucket {}\n",
            site.id.0,
            site.script,
            site.region.hint(),
            if site.spare { " spare" } else { "" },
            site.bucket
        );
    }
    for (c, r) in &g.placements {
        s += &format!(
            "{c:?}: {:?} on {:?}, home {}\n",
            r.name,
            r.sites.iter().map(|x| x.0).collect::<Vec<_>>(),
            r.home.0
        );
    }
    if let Some(r) = &g.restore {
        let from = match &r.source {
            RestoreSource::Vault { account } => format!("the vault in account {account}"),
            RestoreSource::Lifeboat { host } => format!("the lifeboat at {host}"),
        };
        s += &format!(
            "restore from {from} to cutoff {} ms, restore generation {}\n",
            r.cutoff.0,
            g.restore_generation()
        );
    }
    s
}

/// `--restore-from`'s value: `vault:<account>` or `lifeboat:<host>`.
pub fn parse_restore_source(s: &str) -> Res<RestoreSource> {
    match s.split_once(':') {
        Some(("vault", a)) if !a.is_empty() => Ok(RestoreSource::Vault { account: a.into() }),
        Some(("lifeboat", h)) if !h.is_empty() => Ok(RestoreSource::Lifeboat { host: h.into() }),
        _ => Err(format!("--restore-from {s:?}: vault:<account> or lifeboat:<host>")),
    }
}

/// Offline: no network, no install.toml. A genesis: refuses a key that is not the genesis's own customer key, then
/// checks the signed result against the anchor the genesis names. Any other entry: adds this key's signature, after
/// rebinding it to `prev` (the digest a 409 named), which drops every earlier signature, since each covered the old
/// bound.
pub fn sign(input: &Path, out: &Path, key: &Path, prev: Option<&str>) -> Res<()> {
    let bytes = fs::read(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let mut entry = SignedEntry::decode(&bytes).map_err(|e| format!("{}: {e}", input.display()))?;
    let seed = read_private_key(key)?;
    let ReleaseEntry::Genesis(g) = &entry.body else {
        if let Some(p) = prev {
            let d =
                graftyard_types::Digest::parse_hex(p).ok_or_else(|| format!("--prev {p:?} is not 64 hex digits"))?;
            if entry.bound.parent.is_some() {
                return Err("a pre-signed undo binds its intent, not prev".into());
            }
            entry.bound.prev = Some(d);
            entry.sigs.clear();
        }
        let k = entry.sign(&seed);
        let signed = entry.encode();
        fs::write(out, &signed).map_err(|e| format!("{}: {e}", out.display()))?;
        println!(
            "signed {} with {}: wrote {} ({} bytes), prev {}, digest {}",
            entry.body.kind(),
            k.hex(),
            out.display(),
            signed.len(),
            entry.bound.prev.map(|d| d.hex()).unwrap_or_else(|| "none".into()),
            entry.digest().hex()
        );
        return Ok(());
    };
    if prev.is_some() {
        return Err("a genesis binds no prev".into());
    }
    if public_key(&seed) != g.keys.customer {
        return Err(format!(
            "{} is key {}, but the genesis names customer key {}",
            key.display(),
            public_key(&seed).hex(),
            g.keys.customer.hex()
        ));
    }
    print!("{}", describe(g));
    let anchor = graftyard_release::Anchor { install: g.install, customer: g.keys.customer };
    entry.sigs.clear();
    entry.sign(&seed);
    let signed = entry.encode();
    accept_genesis(&anchor, &signed).map_err(|e| format!("the signed genesis does not verify: {e}"))?;
    fs::write(out, &signed).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("signed: wrote {} ({} bytes), digest {}", out.display(), signed.len(), entry.digest().hex());
    Ok(())
}

/// The edge's answer, as `graftyard install` reads it.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Created {
        index: u64,
        digest: String,
    },
    /// 409: `prev` is not the group's current digest. For a genesis, `prev` is the digest of the genesis the group holds.
    Stale {
        prev: String,
        index: u64,
    },
    Refused {
        status: u16,
        message: String,
        refusal: String,
    },
}

/// `POST {edge}/api/graftyard/v1/release/entries` with the entry's stored bytes and no token.
pub fn post_entry(edge: &str, bytes: &[u8]) -> Res<Answer> {
    let url = format!("{}{ENTRIES_PATH}", edge.trim_end_matches('/'));
    let r =
        ureq::post(&url).set("content-type", ENTRY_CONTENT_TYPE).set("accept", "application/json").send_bytes(bytes);
    let (status, text) = match r {
        Ok(r) => (r.status(), r.into_string().map_err(|e| e.to_string())?),
        Err(ureq::Error::Status(code, r)) => (code, r.into_string().unwrap_or_default()),
        Err(e) => return Err(format!("POST {url}: {e}")),
    };
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Ok(match status {
        201 => Answer::Created { index: v["index"].as_u64().unwrap_or(0), digest: s("digest") },
        409 => Answer::Stale { prev: s("prev"), index: v["index"].as_u64().unwrap_or(0) },
        _ => Answer::Refused {
            status,
            message: if v.is_null() { text.chars().take(300).collect() } else { s("message") },
            refusal: s("refusal"),
        },
    })
}

/// Creates every shard's group of one sharded system chain after the genesis commits: `shards` through `path` in ranges
/// of `TOKENS_RANGE`, `TOKENS_AT_ONCE` ranges at a time. The edge's create is idempotent, so a failed range is retried
/// by running `install` again. Returns the ranges that failed, with the edge's answer.
pub fn precreate(edge: &str, path: &str, shards: u16, bytes: &[u8]) -> Vec<(u16, String)> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU16, Ordering};
    let next = AtomicU16::new(0);
    let failed = Mutex::new(Vec::new());
    let base = edge.trim_end_matches('/');
    std::thread::scope(|s| {
        for _ in 0..TOKENS_AT_ONCE {
            s.spawn(|| {
                loop {
                    let from = next.fetch_add(TOKENS_RANGE, Ordering::Relaxed);
                    if from >= shards {
                        return;
                    }
                    let url = format!("{base}{path}?from={from}&count={TOKENS_RANGE}");
                    let r = ureq::post(&url)
                        .timeout(std::time::Duration::from_secs(600))
                        .set("content-type", ENTRY_CONTENT_TYPE)
                        .send_bytes(bytes);
                    let err = match r {
                        Ok(_) => continue,
                        Err(ureq::Error::Status(code, r)) => {
                            format!("HTTP {code} {}", r.into_string().unwrap_or_default())
                        }
                        Err(e) => e.to_string(),
                    };
                    failed.lock().expect("no thread panics holding it").push((from, err));
                }
            });
        }
    });
    let mut f = failed.into_inner().expect("no thread panicked");
    f.sort();
    f
}

pub fn install(config: &Path, genesis: &Path, edge: Option<&str>) -> Res<()> {
    let mut t = InstallToml::load(config)?;
    let mut bytes = Vec::new();
    fs::File::open(genesis)
        .and_then(|mut f| f.read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", genesis.display()))?;
    // The same acceptance the Release group runs, against this install's anchor, before anything is sent.
    accept_genesis(&t.anchor()?, &bytes).map_err(|e| format!("refused locally ({}): {e}", e.variant()))?;
    let ours = SignedEntry::decode(&bytes).expect("accepted").digest().hex();
    let edge = edge.map(String::from).unwrap_or_else(|| format!("https://{}", t.zone));
    match post_entry(&edge, &bytes)? {
        Answer::Created { index, digest } if digest == ours => {
            println!("installed: the Release group committed genesis {digest} at index {index}");
        }
        Answer::Created { digest, .. } => {
            return Err(format!("the edge answered 201 with digest {digest}, but this genesis is {ours}"));
        }
        // A retry after a lost 201: the group holds this very genesis.
        Answer::Stale { prev, index } if prev == ours => {
            println!("already installed: the Release group holds this genesis ({ours}) and is at index {index}");
        }
        Answer::Stale { prev, .. } => {
            return Err(format!("refused: the Release group already holds another genesis ({prev})"));
        }
        Answer::Refused { status, message, refusal } => {
            return Err(format!("refused by the edge: HTTP {status} {refusal}: {message}"));
        }
    }
    t.genesis = Some(ours);
    t.save(config)?;
    // A restore's `Tokens` and `Names` shards come from the source's rows first; `restore apply` creates the rest after
    // them.
    if SignedEntry::decode(&bytes).is_ok_and(|e| matches!(&e.body, ReleaseEntry::Genesis(g) if g.restore.is_some())) {
        println!("a restore genesis: run `graftyard restore apply`, which creates the shards the source lacks");
        return Ok(());
    }
    precreate_all(&edge, &bytes)
}

/// Creates every `Tokens` and every `Names` shard's group (`precreate`) and reports each family's ranges that did not
/// start. Every family is tried before any failure is reported, so one rerun retries them all.
pub fn precreate_all(edge: &str, bytes: &[u8]) -> Res<()> {
    let mut errors = Vec::new();
    for (name, path, shards) in PRECREATE {
        let failed = precreate(edge, path, shards, bytes);
        if failed.is_empty() {
            println!("created all {shards} {name} shard groups");
            continue;
        }
        let first: Vec<String> = failed.iter().take(5).map(|(f, e)| format!("from {f}: {e}")).collect();
        errors.push(format!(
            "{} of {} {name} shard ranges did not start ({})",
            failed.len(),
            shards.div_ceil(TOKENS_RANGE),
            first.join("; ")
        ));
    }
    if !errors.is_empty() {
        return Err(format!("installed, but {}; run install again", errors.join("; ")));
    }
    Ok(())
}

/// `graftyard seal`: ends a mode install's Wrangler phase. Wrangler created every script once; from here only
/// `graft-ops` creates versions, each through a signed intent, and the deploy tools refuse a sealed install
/// (`workers/site/installguard.mjs`). Refuses before the genesis committed, and unless `graft-ops`' executor file
/// names every site's script and the edge, front, ops and workflows scripts, so no script is left that only Wrangler
/// could ever change.
pub fn seal(config: &Path, executor: &Path) -> Res<()> {
    let mut t = InstallToml::load(config)?;
    if t.mode.is_none() {
        return Err("a test install has no mode to seal: `graftyard init --mode` writes one".into());
    }
    if t.genesis.is_none() {
        return Err("no committed genesis yet: run `graftyard install --genesis` first".into());
    }
    let text = fs::read_to_string(executor).map_err(|e| format!("{}: {e}", executor.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", executor.display()))?;
    let scripts = v["scripts"].as_object().ok_or_else(|| format!("{}: no \"scripts\" map", executor.display()))?;
    let want = t
        .sites
        .iter()
        .map(|s| (format!("site/{}", s.id.0), Some(s.script.as_str())))
        .chain(["edge", "front", "ops", "workflows"].map(|k| (k.to_string(), None)));
    for (key, name) in want {
        match (scripts.get(&key).and_then(Value::as_str), name) {
            (None, _) => return Err(format!("the executor file names no {key} script")),
            (Some(got), Some(n)) if got != n => {
                return Err(format!("the executor file names {got} for {key}, but install.toml has {n}"));
            }
            _ => {}
        }
    }
    t.mode.as_mut().expect("checked above").sealed = true;
    t.save(config)?;
    println!("sealed: the deploy tools now refuse this install, and only graft-ops creates versions");
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    use super::*;

    /// One request as the stub saw it.
    pub struct Seen {
        pub line: String,
        pub headers: Vec<(String, String)>,
        pub body: Vec<u8>,
    }

    /// An HTTP stub on localhost that serves `n` requests: records each and answers what `answer` returns.
    pub fn serve(
        n: usize,
        mut answer: impl FnMut(&Seen) -> (u16, String) + Send + 'static,
    ) -> (String, mpsc::Receiver<Seen>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for _ in 0..n {
                let (mut s, _) = l.accept().unwrap();
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let mut headers = Vec::new();
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let h = h.trim_end();
                    if h.is_empty() {
                        break;
                    }
                    let (k, v) = h.split_once(':').unwrap();
                    headers.push((k.to_ascii_lowercase(), v.trim().to_string()));
                }
                let len = headers.iter().find(|(k, _)| k == "content-length").map_or(0, |(_, v)| v.parse().unwrap());
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let seen = Seen { line: line.trim_end().into(), headers, body };
                let (status, text) = answer(&seen);
                write!(
                    s,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
                tx.send(seen).unwrap();
            }
        });
        (url, rx)
    }

    pub fn stub(status: u16, answer: String) -> (String, mpsc::Receiver<Seen>) {
        serve(1, move |_| (status, answer.clone()))
    }

    #[test]
    fn the_entry_is_posted_as_its_stored_bytes_with_no_token() {
        let bytes = b"graftyard/release/1 example".to_vec();
        let (url, seen) = stub(201, r#"{"index": 2, "digest": "ab"}"#.into());
        assert_eq!(post_entry(&url, &bytes).unwrap(), Answer::Created { index: 2, digest: "ab".into() });
        let s = seen.recv().unwrap();
        assert_eq!(s.line, format!("POST {ENTRIES_PATH} HTTP/1.1"));
        assert_eq!(s.body, bytes);
        let h = |k: &str| s.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(h("content-type"), Some(ENTRY_CONTENT_TYPE));
        assert_eq!(h("content-length"), Some(bytes.len().to_string().as_str()));
        assert_eq!(h("authorization"), None, "the signatures are the credential");
    }

    /// The edge as the design specifies it, over `ReleaseFold`: 201 with the index and digest after the commit, 409
    /// with the current digest for a stale `prev` (a genesis into a group that holds one), and 422 with the refusal.
    fn edge(anchor: graftyard_release::Anchor, n: usize) -> (String, mpsc::Receiver<Seen>) {
        let mut fold = graftyard_release::ReleaseFold::default();
        let mut index = 1; // the bootstrap Config entry
        serve(n, move |seen| match fold.decide(&anchor, graftyard_types::Timestamp(0), &seen.body) {
            _ if seen.line.starts_with(&format!("POST {TOKENS_PATH}"))
                || seen.line.starts_with(&format!("POST {NAMES_PATH}")) =>
            {
                (200, "{}".into())
            }
            Ok(ev) => {
                fold.apply(&ev, graftyard_types::Timestamp(0));
                index += 2; // the leader's term Noop, then the entry
                (201, format!(r#"{{"index": {index}, "digest": "{}"}}"#, ev.digest().hex()))
            }
            Err(graftyard_release::Refusal::AlreadyInstalled(d)) => {
                (409, format!(r#"{{"message": "stale prev", "prev": "{}", "index": {index}}}"#, d.hex()))
            }
            Err(e) => (422, serde_json::json!({ "message": e.to_string(), "refusal": e.variant() }).to_string()),
        })
    }

    pub(crate) fn scratch() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("graftyard-cli-test-{}", hex(&random::<6>())));
        fs::create_dir_all(&d).unwrap();
        d
    }

    pub(crate) fn install_toml(dir: &Path, customer: &[u8; 32]) -> std::path::PathBuf {
        use graftyard_types::{Region, Site, SiteLink, Timestamp};
        let site = |id: u8, region: Region, spare: bool| Site {
            id: SiteId(id),
            script: format!("graft-site-{id}"),
            account: "acct".into(),
            region,
            jurisdiction: None,
            bucket: format!("graft-site-{id}-packs"),
            release: None,
            link: SiteLink::Binding { member_class: "Member".into() },
            spare,
        };
        let row = |from: u8, peer: u8, ms| crate::config::RttRow {
            from: SiteId(from),
            peer: SiteId(peer),
            median_ms: ms,
            at: Timestamp(1),
        };
        let t = InstallToml {
            install: crate::config::mint_install().to_string(),
            account: "acct".into(),
            zone: "git.acme.example".into(),
            customer_key: public_key(customer).hex(),
            evaluation: false,
            mode: None,
            genesis: None,
            sites: vec![
                site(0, Region::Enam, false),
                site(1, Region::Weur, false),
                site(2, Region::Apac, false),
                site(3, Region::Eeur, true),
            ],
            rtt: vec![row(0, 1, 98), row(0, 2, 194), row(1, 2, 187)],
            default_placement: None,
        };
        let p = dir.join("install.toml");
        t.save(&p).unwrap();
        p
    }

    pub(crate) fn key_file(dir: &Path, name: &str, seed: &[u8; 32], public: bool) -> std::path::PathBuf {
        let p = dir.join(name);
        let text = if public { public_key(seed).hex() } else { hex(seed) };
        fs::write(&p, text + "\n").unwrap();
        p
    }

    pub(crate) fn make_genesis(dir: &Path, config: &Path, out: &str) -> std::path::PathBuf {
        let release = key_file(dir, "release.pub", &[3; 32], true);
        let out = dir.join(out);
        let args = GenesisArgs {
            out: &out,
            release_key: &release,
            vendor_key: None,
            sites: None,
            offline_keys: true,
            restore: None,
        };
        genesis(config, args).unwrap();
        out
    }

    #[test]
    fn genesis_sign_install_then_replay_and_a_second_genesis() {
        let dir = scratch();
        let customer = [7; 32];
        let config = install_toml(&dir, &customer);
        let t = InstallToml::load(&config).unwrap();
        let unsigned = make_genesis(&dir, &config, "genesis.unsigned");
        let key = key_file(&dir, "customer.key", &customer, false);
        let signed = dir.join("genesis.signed");
        sign(&unsigned, &signed, &key, None).unwrap();
        // The unsigned file is refused by the edge's own rule before anything is sent.
        assert!(install(&config, &unsigned, Some("http://127.0.0.1:9")).is_err_and(|e| e.contains("WrongKey")));

        // The entry three times, and after each of the two that install accepts, every Tokens and Names range.
        let ranges = PRECREATE.iter().map(|(_, _, n)| usize::from(n.div_ceil(TOKENS_RANGE))).sum::<usize>();
        let (url, seen) = edge(t.anchor().unwrap(), 3 + 2 * ranges);
        install(&config, &signed, Some(&url)).unwrap();
        let first = seen.recv().unwrap();
        assert_eq!(first.body, fs::read(&signed).unwrap());
        let digest = InstallToml::load(&config).unwrap().genesis.unwrap();
        assert_eq!(digest, SignedEntry::decode(&first.body).unwrap().digest().hex());

        // A replay of the same genesis (a retry after a lost 201) is recognised and changes nothing.
        install(&config, &signed, Some(&url)).unwrap();
        // A second, valid genesis for this install is refused: the group holds another.
        let mut t2 = InstallToml::load(&config).unwrap();
        t2.genesis = None;
        t2.save(&config).unwrap();
        let unsigned2 = make_genesis(&dir, &config, "genesis2.unsigned");
        let signed2 = dir.join("genesis2.signed");
        sign(&unsigned2, &signed2, &key, None).unwrap();
        let r = install(&config, &signed2, Some(&url));
        assert!(r.as_ref().is_err_and(|e| e.contains("already holds another genesis")), "{r:?}");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// M7-WP7: `genesis --restore-from --cutoff` writes a restore genesis for the new install's own id, which signs
    /// and is accepted by that install's anchor and names a restore generation other than 1; a malformed source is
    /// refused before anything is written.
    #[test]
    fn a_restore_genesis_is_the_new_installs_and_names_its_source_and_cutoff() {
        use graftyard_types::Timestamp;
        let dir = scratch();
        let customer = [7; 32];
        let config = install_toml(&dir, &customer);
        let t = InstallToml::load(&config).unwrap();
        let release = key_file(&dir, "release.pub", &[3; 32], true);
        let out = dir.join("restore.unsigned");
        let from = RestoreFrom { source: parse_restore_source("vault:acme-vault").unwrap(), cutoff: Timestamp(1_800) };
        let args = GenesisArgs {
            out: &out,
            release_key: &release,
            vendor_key: None,
            sites: None,
            offline_keys: true,
            restore: Some(from.clone()),
        };
        genesis(&config, args).unwrap();
        let signed = dir.join("restore.signed");
        sign(&out, &signed, &key_file(&dir, "customer.key", &customer, false), None).unwrap();
        let g = accept_genesis(&t.anchor().unwrap(), &fs::read(&signed).unwrap()).unwrap();
        assert_eq!((g.install, g.restore.clone()), (t.anchor().unwrap().install, Some(from)));
        assert_ne!(g.restore_generation(), 1);
        for bad in ["vault:", "lifeboat", "s3:acme", ""] {
            assert!(parse_restore_source(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_restore_source("lifeboat:boat.acme.example"),
            Ok(RestoreSource::Lifeboat { host: "boat.acme.example".into() })
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// M7-WP1: a mode install's genesis follows its mode (self-hosted: `Keys { vendor: None }`; BYOC: the vendor's
    /// key), and `seal` refuses until the genesis committed and the executor file names every script.
    #[test]
    fn a_mode_install_keys_its_vendor_by_mode_and_seals_once_complete() {
        use crate::config::InstallMode;
        let dir = scratch();
        let config = install_toml(&dir, &[7; 32]);
        let mut t = InstallToml::load(&config).unwrap();
        t.mode = Some(InstallMode {
            kind: Mode::SelfHosted,
            vault_account: "vault".into(),
            runner_account: None,
            sealed: false,
        });
        t.save(&config).unwrap();
        let release = key_file(&dir, "release.pub", &[3; 32], true);
        let vendor = key_file(&dir, "vendor.pub", &[4; 32], true);
        let out = dir.join("g");
        let args = |v| GenesisArgs {
            out: &out,
            release_key: &release,
            vendor_key: v,
            sites: None,
            offline_keys: true,
            restore: None,
        };
        assert!(genesis(&config, args(Some(&vendor))).is_err_and(|e| e.contains("names no vendor key")));
        genesis(&config, args(None)).unwrap();
        let ReleaseEntry::Genesis(g) = SignedEntry::decode(&fs::read(&out).unwrap()).unwrap().body else { panic!() };
        assert_eq!(g.keys.vendor, None);

        let mut byoc = InstallToml::load(&config).unwrap();
        byoc.mode.as_mut().unwrap().kind = Mode::Byoc;
        byoc.save(&config).unwrap();
        assert!(genesis(&config, args(None)).is_err_and(|e| e.contains("pass --vendor-key")));
        genesis(&config, args(Some(&vendor))).unwrap();
        let ReleaseEntry::Genesis(g) = SignedEntry::decode(&fs::read(&out).unwrap()).unwrap().body else { panic!() };
        assert_eq!(g.keys.vendor, Some(public_key(&[4; 32])));

        // Seal: the executor file must name site 0..3 as install.toml does, and the four install-wide scripts.
        let exec = dir.join("executor.json");
        let mut scripts: serde_json::Map<String, Value> =
            (0..4).map(|n| (format!("site/{n}"), Value::from(format!("graft-site-{n}")))).collect();
        for k in ["edge", "front", "ops"] {
            scripts.insert(k.into(), Value::from(format!("graft-{k}")));
        }
        let write = |s: &serde_json::Map<String, Value>| {
            fs::write(&exec, serde_json::json!({ "scripts": s }).to_string()).unwrap();
        };
        write(&scripts);
        assert!(seal(&config, &exec).is_err_and(|e| e.contains("no committed genesis")));
        let mut t = InstallToml::load(&config).unwrap();
        t.genesis = Some("00".repeat(32));
        t.save(&config).unwrap();
        assert!(seal(&config, &exec).is_err_and(|e| e.contains("names no workflows script")));
        scripts.insert("workflows".into(), Value::from("graft-workflows"));
        scripts.insert("site/3".into(), Value::from("graft-site-x"));
        write(&scripts);
        assert!(seal(&config, &exec).is_err_and(|e| e.contains("install.toml has graft-site-3")));
        scripts.insert("site/3".into(), Value::from("graft-site-3"));
        write(&scripts);
        assert!(!InstallToml::load(&config).unwrap().mode.unwrap().sealed);
        seal(&config, &exec).unwrap();
        assert!(InstallToml::load(&config).unwrap().mode.unwrap().sealed);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sign_refuses_another_key_and_the_edge_refuses_another_install() {
        let dir = scratch();
        let customer = [7; 32];
        let config = install_toml(&dir, &customer);
        let unsigned = make_genesis(&dir, &config, "genesis.unsigned");
        let other = key_file(&dir, "other.key", &[8; 32], false);
        let r = sign(&unsigned, &dir.join("x"), &other, None);
        assert!(r.is_err_and(|e| e.contains("but the genesis names customer key")));

        // A genesis for another install, signed by that install's key, sent straight to this install's edge.
        let other_dir = scratch();
        let other_config = install_toml(&other_dir, &[8; 32]);
        let foreign = make_genesis(&other_dir, &other_config, "g.unsigned");
        let foreign_signed = other_dir.join("g.signed");
        sign(&foreign, &foreign_signed, &other, None).unwrap();
        let anchor = InstallToml::load(&config).unwrap().anchor().unwrap();
        let (url, _seen) = edge(anchor, 1);
        assert_eq!(
            post_entry(&url, &fs::read(&foreign_signed).unwrap()).unwrap(),
            Answer::Refused {
                status: 422,
                message: format!(
                    "bound to install {}, this install is {}",
                    InstallToml::load(&other_config).unwrap().install,
                    anchor.install
                ),
                refusal: "WrongInstall".into(),
            }
        );
        // And `install` refuses it locally against this install's anchor.
        assert!(install(&config, &foreign_signed, Some(&url)).is_err_and(|e| e.contains("WrongInstall")));
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&other_dir).unwrap();
    }

    #[test]
    fn genesis_refuses_system_chains_it_cannot_place() {
        let dir = scratch();
        let config = install_toml(&dir, &[7; 32]);
        let mut t = InstallToml::load(&config).unwrap();
        t.rtt.pop();
        t.save(&config).unwrap();
        let release = key_file(&dir, "release.pub", &[3; 32], true);
        let out = dir.join("g");
        let args = GenesisArgs {
            out: &out,
            release_key: &release,
            vendor_key: None,
            sites: None,
            offline_keys: true,
            restore: None,
        };
        assert!(genesis(&config, args).is_err_and(|e| e.contains("no round-trip measurement")));
        let args = GenesisArgs {
            out: &out,
            release_key: &release,
            vendor_key: None,
            sites: Some(vec![SiteId(0), SiteId(1), SiteId(3)]),
            offline_keys: true,
            restore: None,
        };
        assert!(genesis(&config, args).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// R20 and `signup-groups`: install creates every `Tokens` and every `Names` shard once, each family on its own
    /// path, in ranges, and reports the ranges the edge did not start.
    #[test]
    fn install_creates_every_tokens_and_names_shard_and_reports_the_ranges_that_failed() {
        for (_, path, shards) in PRECREATE {
            let ranges = usize::from(shards.div_ceil(TOKENS_RANGE));
            let (url, seen) =
                serve(ranges, |s| if s.line.contains("from=32&") { (503, "{}".into()) } else { (200, "{}".into()) });
            let failed = precreate(&url, path, shards, b"genesis bytes");
            assert_eq!(failed.iter().map(|(f, _)| *f).collect::<Vec<_>>(), vec![32]);
            let mut covered = vec![0u8; usize::from(shards)];
            for _ in 0..ranges {
                let s = seen.recv().unwrap();
                assert_eq!(s.body, b"genesis bytes", "the signed genesis is the credential");
                assert!(s.line.starts_with(&format!("POST {path}?")), "{}", s.line);
                let q = s.line.split(['?', ' ']).nth(2).unwrap();
                let get = |k: &str| q.split('&').find_map(|p| p.strip_prefix(k)).unwrap().parse::<usize>().unwrap();
                let (from, count) = (get("from="), get("count="));
                let end = (from + count).min(covered.len());
                for c in &mut covered[from..end] {
                    *c += 1;
                }
            }
            assert!(covered.iter().all(|c| *c == 1), "every {path} shard exactly once");
        }
    }

    #[test]
    fn stale_and_refused_answers_are_read() {
        let (url, _seen) = stub(409, r#"{"message": "stale prev", "prev": "cd", "index": 1}"#.into());
        assert_eq!(post_entry(&url, b"x").unwrap(), Answer::Stale { prev: "cd".into(), index: 1 });
        let (url, _seen) = stub(422, r#"{"message": "wrong key", "refusal": "WrongKey"}"#.into());
        assert_eq!(
            post_entry(&url, b"x").unwrap(),
            Answer::Refused { status: 422, message: "wrong key".into(), refusal: "WrongKey".into() }
        );
    }
}
