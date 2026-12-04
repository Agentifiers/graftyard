//! What a whole-install restore takes from a vault bucket (`design/DESIGN.md`, "Install operations", Whole-install
//! restore, steps 2 and 3; `decisions/DECISIONS.md`, "`restore-new-install`"). The planner reads the bucket as the vault
//! wrote it, `feed/` objects and `entries/` pages, and for each chain the source carried gives:
//! - the rows from the newest snapshot at or before the cutoff (or from index 1) to the last row whose `at` is at or
//!   before it, contiguous, or the first gap that stops it;
//! - the snapshot it starts from, when one is needed because the rows below it are not in the vault;
//! - every stored pack those rows name, under its network, with the checksum the copy must match.
//!
//! It decodes only each row's header (index and `at`) and repository rows' events. The `prev` chain is the importer's
//! check (`graftyard_raft::import`), which halts at the first row that does not follow, so a restore never opens a
//! chain whose rows were altered in the vault.

use std::collections::BTreeMap;

use graftyard_git::R2Key;
use graftyard_git::export;
use graftyard_git::pack::PackId;
use graftyard_git::repo::{RepoEvent, stored_packs};
use graftyard_raft::{EntryBody, Format, LogEntry, Term, codec};
use graftyard_types::{ChainId, Digest, Index, NetworkId, RepoId, Timestamp};

use crate::REPO_FAMILY;

/// A stored pack a restored chain's rows name, with the first row that names it, which its `Committed` marker carries.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PackNeed {
    pub network: NetworkId,
    pub id: PackId,
    pub checksum: Digest,
    pub bytes: u64,
    pub index: Index,
}

/// One chain's restore: its rows from `first` up to `last`, and what they need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainPlan {
    /// The snapshot keys to install below `first` (core first), when `first` is past 1.
    pub snapshot: Vec<R2Key>,
    /// The first row's index: 1, or the snapshot's `to` plus one.
    pub first: Index,
    /// The rows, `first` on, each at or before the cutoff.
    pub rows: Vec<Vec<u8>>,
    pub packs: Vec<PackNeed>,
    /// The packs among `packs` that a roll in these rows consumed (`Compacted.consumed`): the roll's produced pack
    /// serves them, so a source without them (a lifeboat never pulls one, `graftyard_lifeboat::pass::rolled_off`) holds
    /// no chain for them.
    pub rolled: Vec<PackId>,
    /// Every row the vault holds past the cutoff, in index order, gaps and all: step 4 re-applies the revocation-class
    /// entries among them (`decisions/DECISIONS.md`, "`restore-reapply`").
    pub after: Vec<Vec<u8>>,
    /// Why the chain cannot be restored to the cutoff: a gap below it the vault does not fill, or a row that does not
    /// decode. A chain with a reason opens for no write; the restore lists it for the operator.
    pub stuck: Option<String>,
}

impl ChainPlan {
    /// The chain's index at the cutoff: the last row taken, or the snapshot's top when no row is.
    pub fn index(&self) -> Index {
        Index(self.first.0 + self.rows.len() as u64 - 1)
    }
}

/// The restore plan: every chain the vault carried, and the newest time any row it takes was written (the restore's
/// point, which the report states against the cutoff).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub chains: BTreeMap<ChainId, ChainPlan>,
    pub newest: Option<Timestamp>,
}

/// A row's index and `at`, from its header alone.
fn header(row: &[u8]) -> Option<(Index, Timestamp, Format)> {
    let (&v, rest) = row.split_first()?;
    (v == codec::CODEC_VERSION).then_some(())?;
    let ((_, index, _, format, _, at), _) =
        postcard::take_from_bytes::<(Term, Index, Digest, Format, u8, Timestamp)>(rest).ok()?;
    Some((index, at, format))
}

/// Plans a restore to `cutoff` from a vault bucket: `objects` is every key under `feed/`, `entries/`, and
/// `snapshot/` with its bytes (snapshot objects only need their keys), and `networks` the vault state's forks.
pub fn plan(
    objects: &BTreeMap<String, Vec<u8>>,
    networks: &BTreeMap<RepoId, NetworkId>,
    cutoff: Timestamp,
) -> Result<Plan, String> {
    // Every row the vault holds, by chain and index. A row held twice must be the same bytes.
    let mut held: BTreeMap<ChainId, BTreeMap<u64, Vec<u8>>> = BTreeMap::new();
    let mut put = |c: ChainId, i: u64, row: Vec<u8>| -> Result<(), String> {
        match held.entry(c).or_default().insert(i, row.clone()) {
            Some(old) if old != row => Err(format!("{c} entry {i}: two different rows in the vault")),
            _ => Ok(()),
        }
    };
    let mut snapshots: Vec<R2Key> = Vec::new();
    for (k, body) in objects {
        if k.starts_with("feed/") {
            let o = export::decode_object(body).map_err(|e| format!("{k}: {e}"))?;
            for (c, first, rows) in o.entries {
                for (n, r) in rows.into_iter().enumerate() {
                    put(c, first.0 + n as u64, r)?;
                }
            }
        } else if let Some(rest) = k.strip_prefix("entries/") {
            let (c, range) = rest.split_once('/').ok_or_else(|| format!("{k}: not an entries key"))?;
            let c: ChainId = c.parse().map_err(|_| format!("{k}: not a chain"))?;
            let from: u64 = range.split_once('-').and_then(|(f, _)| f.parse().ok()).ok_or(format!("{k}: no range"))?;
            for (n, r) in export::unframe(body)?.into_iter().enumerate() {
                put(c, from + n as u64, r)?;
            }
        } else if k.starts_with("snapshot/") {
            snapshots.push(k.parse().map_err(|_| format!("{k}: not a snapshot key"))?);
        }
    }

    let mut out = Plan::default();
    // The source's `Release` group is never restored: the restore genesis starts the new install's own.
    for (chain, rows) in held.into_iter().filter(|(c, _)| *c != ChainId::Release) {
        let mut p = ChainPlan {
            snapshot: Vec::new(),
            first: Index(1),
            rows: Vec::new(),
            packs: Vec::new(),
            rolled: Vec::new(),
            after: Vec::new(),
            stuck: None,
        };
        // The chain's index at the cutoff: the last index whose `at` is at or before it (DESIGN's `RestoredTo`
        // rule, "the last index with `at <= t`").
        let mut top = Index(0);
        for (i, row) in &rows {
            match header(row) {
                Some((idx, at, _)) if idx.0 == *i => {
                    if at <= cutoff {
                        top = idx;
                    } else {
                        p.after.push(row.clone());
                    }
                }
                _ => p.stuck = p.stuck.or(Some(format!("entry {i} does not decode"))),
            }
        }
        // A chain whose entry 1 is past the cutoff did not exist then.
        if top == Index(0) && rows.contains_key(&1) {
            continue;
        }
        // Where the rows start: 1 if the vault holds it, else the newest snapshot at or before the cutoff's index.
        if !rows.contains_key(&1) {
            match export::snapshot_at(&snapshots, chain, top) {
                Some(keys) => {
                    let R2Key::Snapshot { to, .. } = keys[0] else { unreachable!("snapshot_at returns snapshots") };
                    p.first = Index(to.0 + 1);
                    p.snapshot = keys;
                }
                None => p.stuck = p.stuck.or(Some("no entry 1 and no snapshot below the cutoff".into())),
            }
        }
        for i in p.first.0..=top.0 {
            match rows.get(&i) {
                Some(r) => p.rows.push(r.clone()),
                None => {
                    p.stuck = p.stuck.or(Some(format!("entry {i} is not in the vault")));
                    break;
                }
            }
        }
        if let Some(at) = p.rows.last().and_then(|r| header(r)).map(|h| h.1) {
            out.newest = out.newest.max(Some(at));
        }
        if let ChainId::Repo(r) | ChainId::RepoMeta(r) = chain {
            let network = networks.get(&r).copied().unwrap_or(NetworkId::of_root(r));
            for row in &p.rows {
                if header(row).is_none_or(|h| h.2.family != REPO_FAMILY) {
                    continue;
                }
                let Ok(e) = codec::from_bytes::<LogEntry<RepoEvent>>(row) else {
                    p.stuck = p.stuck.or(Some(format!("a repository row of {chain} does not decode")));
                    continue;
                };
                let EntryBody::Events(evs) = &e.body else { continue };
                for (id, checksum, bytes) in stored_packs(evs) {
                    p.packs.push(PackNeed { network, id, checksum, bytes, index: e.index });
                }
                for ev in evs {
                    if let RepoEvent::Compacted(c) = ev {
                        p.rolled.extend(c.consumed.iter().copied());
                    }
                }
            }
            // One need per pack, at the first row that names it.
            p.packs.sort();
            p.packs.dedup_by_key(|n| (n.network, n.id));
            p.rolled.sort();
            p.rolled.dedup();
        }
        out.chains.insert(chain, p);
    }
    Ok(out)
}
