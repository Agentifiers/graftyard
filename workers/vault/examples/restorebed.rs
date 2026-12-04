//! `tests/restorebed/run.sh`'s repositories (M7-WP7, piece d; `decisions/DECISIONS.md`, "`restore-packs`"): two
//! repository chains as the vault holds them, each entry 1 the bootstrap of a `Tri` record on sites 0 to 2, then `Refs`
//! rows that name stored packs, all written at `at`, before the bed's cutoff. `repo` names one pack the vault holds;
//! `held` names one it holds and one it lacks, so the restore copies two packs and holds `held` read-only. Writes the
//! rows as `entries/` pages and the held packs under `pack/` in `vault`, and the chains, packs, and their SHA-256s to
//! `out`.
//!
//!     cargo run -q -p graftyard-vault --example restorebed -- <vault dir> <at ms> <repo> <held repo> <out.json>

use graftyard_git::pack::{PackId, PackRef};
use graftyard_git::refs::{ObjectId, RefName, RefUpdate};
use graftyard_git::repo::{REPO_FORMAT_V1, RepoEvent};
use graftyard_git::{R2Key, export};
use graftyard_raft::{EntryBody, LogEntry, Term, TierSet, bootstrap, codec, digest};
use graftyard_types::{
    ChainId, DbId, Digest, Index, NetworkId, PlacementName, PlacementRecord, RepoId, RequestId, SiteId, SiteSet,
    Timestamp, Ulid,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, vault, at, repo, held, out] = args.as_slice() else {
        panic!("usage: restorebed <vault dir> <at ms> <repo> <held repo> <out.json>")
    };
    let vault = std::path::PathBuf::from(vault);
    let at: u64 = at.parse().unwrap();
    let sum = |b: &[u8]| Digest(Sha256::digest(b).into());
    let write = |k: &str, b: &[u8]| {
        let p = vault.join(k);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b).unwrap();
    };
    let mut chains = serde_json::Map::new();
    for (n, (id, missing)) in [(repo, false), (held, true)].into_iter().enumerate() {
        let r = RepoId(DbId(id.parse().unwrap()));
        let (chain, network) = (ChainId::Repo(r), NetworkId::of_root(r));
        let record = PlacementRecord {
            name: PlacementName::Tri,
            sites: [SiteId(0), SiteId(1), SiteId(2)].into_iter().collect(),
            home: SiteId(0),
            generation: 1,
            moving_from: None,
            at: Timestamp(at),
        };
        // Each pack's bytes, and whether the vault holds it: the held repository's second pack is never copied.
        let packs: Vec<(Vec<u8>, bool)> =
            (0..=n).map(|k| (format!("PACK {k} of repo {id}, as pushed").into_bytes(), !(missing && k == 1))).collect();
        let mut rows: Vec<LogEntry<RepoEvent>> = vec![bootstrap(chain, &record).unwrap()];
        // Term 1 holds only the bootstrap entry: the first leader's term 2 opens with `Noop`.
        let next = |rows: &Vec<LogEntry<RepoEvent>>, body| {
            let prev = rows.last().unwrap();
            LogEntry {
                term: Term(2),
                index: Index(prev.index.0 + 1),
                prev: digest(prev),
                format: REPO_FORMAT_V1,
                tiers: TierSet::CORE,
                at: Timestamp(at),
                requests: Default::default(),
                extend: None,
                body,
            }
        };
        rows.push(next(&rows, EntryBody::Noop));
        let mut planted = Vec::new();
        for (k, (bytes, kept)) in packs.iter().enumerate() {
            let pid = PackId(Ulid((u128::from(at) << 80) | (n as u128) << 8 | k as u128));
            let pack = PackRef::Stored { id: pid, checksum: sum(bytes), bytes: bytes.len() as u64, sites: SiteSet(3) };
            let name = RefName::parse(format!("refs/heads/b{k}").as_bytes()).unwrap();
            rows.push(next(
                &rows,
                EntryBody::Events(vec![RepoEvent::Refs {
                    push: RequestId(Ulid((u128::from(at) << 80) | 0xff00 | (n * 16 + k) as u128)),
                    actor: None,
                    updates: vec![RefUpdate { name, expect: None, new: Some(ObjectId([k as u8 + 1; 20])) }],
                    pack: Some(pack),
                }]),
            ));
            let key = R2Key::Pack { network, id: pid };
            if *kept {
                write(&key.to_string(), bytes);
            }
            planted.push(json!({
                "pack": key.to_string(),
                "marker": R2Key::committed(key).unwrap().to_string(),
                "sha256": sum(bytes).hex(),
                "bytes": bytes.len(),
                "index": rows.len(),
                "inVault": kept,
            }));
        }
        let stored: Vec<Vec<u8>> = rows.iter().map(codec::to_bytes).collect();
        let mut page = Vec::new();
        for row in &stored {
            export::frame(&mut page, row);
        }
        write(&format!("entries/{chain}/{:020}-{:020}", 1, stored.len()), &page);
        chains.insert(
            chain.to_string(),
            json!({
                "repo": r.0.0,
                "index": stored.len(),
                "held": missing,
                "rows": stored.iter().map(|b| sum(b).hex()).collect::<Vec<_>>(),
                "packs": planted,
            }),
        );
    }
    std::fs::write(out, serde_json::to_string_pretty(&json!({ "chains": chains })).unwrap()).unwrap();
}
