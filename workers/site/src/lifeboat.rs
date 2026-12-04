//! The member side of the lifeboat (`design/DESIGN.md`, "Install operations", Lifeboat; `decisions/DECISIONS.md`,
//! "`lifeboat-learner`" and "`lifeboat-bundle`"). With `GRAFTYARD_LIFEBOAT=1` the bundle runs this script's `Member`
//! class off Cloudflare, one learner per chain in the object `graftyard_lookup::lifeboat_object` names, and the lifeboat's puller feeds each
//! one committed rows through `POST /import`. No leader ever reaches it.
//!
//! - **Join.** A chain's learner joins on its first `/import`, from the record its entry 1 rebuilds
//!   (`graftyard_raft::import::record_of`), with no registry row and no source check: off Cloudflare there is no
//!   registry to read, and the importer's chain check is what holds the copy to the install's log. A repository
//!   learner takes the owner the puller names, if any. A `Release` learner verifies every entry against the install's
//!   trust anchor (`GRAFTYARD_INSTALL`, `GRAFTYARD_CUSTOMER_KEY`), which `graftyard lifeboat init` writes into the
//!   bundle's config as a site day writes it into each site script: its genesis is its entry 2, accepted there.
//! - **Import.** `Importer::feed` runs through the host's own `step`, so its writes go through the same transaction
//!   and output gate as a `/raft` call; the member's answers to the importer are dropped there. The importer resumes
//!   from the member's last stored entry after a reset.
//! - **Halt.** A row that does not chain or that `verify` refuses halts the chain: the halt is stored, alarmed, and
//!   answered to every later `/import` until a person clears it (`/import` with `{"clear": true}` is not built), and
//!   the rows before it stay committed.

use std::rc::Rc;

use graftyard_raft::import::{Halt, IMPORTER, Importer, record_of};
use graftyard_types::{AccountId, ChainId, MemberKind, SiteId};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest as _;
use worker::*;

use crate::family::Family;
use crate::host::{Host, err, unhex};
use crate::member::Join;

/// A lifeboat learner's learner slot: the last, so no placement's own learners share its address.
pub const SLOT: u8 = (graftyard_types::MAX_LEARNERS - 1) as u8;

/// `POST /import`'s body: the chain, rows as hex of their stored bytes from the copy's next index, and what a first
/// join needs beyond entry 1.
#[derive(Deserialize)]
pub struct ImportReq {
    pub chain: ChainId,
    pub rows: Vec<String>,
    #[serde(default)]
    pub owner: Option<AccountId>,
}

/// `join_of` for the family `h` hosts.
pub fn join_of_host<F: Family>(_h: &Rc<Host<F>>, req: &ImportReq, row1: &[u8]) -> Option<Join> {
    join_of::<F>(req, row1)
}

/// The join a lifeboat learner of `req.chain` takes, from its entry 1: `None` when that row rebuilds no record.
pub fn join_of<F: Family>(req: &ImportReq, row1: &[u8]) -> Option<Join> {
    let record = record_of::<F::Ev>(req.chain, row1)?;
    let me = graftyard_types::Member::new(req.chain, record.home, MemberKind::Learner, SLOT, record.generation);
    Some(Join {
        chain: req.chain,
        me,
        record,
        peers: Vec::new(),
        owner: req.owner,
        genesis: None,
        #[cfg(feature = "test-faults")]
        no_claim: false,
    })
}

/// Whether this script runs as the lifeboat's (`GRAFTYARD_LIFEBOAT=1`).
pub fn mode(env: &Env) -> bool {
    env.var("GRAFTYARD_LIFEBOAT").is_ok_and(|v| v.to_string() == "1")
}

const HALT_KEY: &str = "lifeboat_halt";

/// The stored halt, if the chain halted.
fn halted<F: Family>(h: &Host<F>) -> Result<Option<Value>> {
    let rows = crate::host::rows(&h.state.storage().sql(), "SELECT v FROM me WHERE k = ?", vec![HALT_KEY.into()])?;
    Ok(match rows.first() {
        Some(r) => Some(serde_json::from_str(crate::host::text(&r[0])?)?),
        None => None,
    })
}

fn halt_json(h: &Halt) -> Value {
    match h {
        Halt::Undecodable { index, why } => json!({ "undecodable": { "index": index.map(|i| i.0), "why": why } }),
        Halt::Chain { index, why } => json!({ "chain": { "index": index.0, "why": why } }),
        Halt::Refused(r) => json!({ "refused": { "index": r.index.0, "reason": r.reason } }),
    }
}

/// Steps `rows` into the joined member through the host, and stores a halt. Answers what the copy holds.
pub async fn import<F: Family>(h: &Rc<Host<F>>, rows: Vec<Vec<u8>>) -> Result<Value> {
    if let Some(halt) = halted(h)? {
        return Ok(json!({ "halt": halt, "held": held(h) }));
    }
    let mut halt = None;
    {
        let (_, out) = h.step(|m, t| {
            let mut imp = Importer::resume(m);
            let fed = imp.feed(m, t, &rows);
            halt = fed.halt;
            fed.ready
        })?;
        // The member's only peer is the importer, which is no member: its answers go nowhere.
        let mut out = out;
        out.messages.retain(|e| e.to != IMPORTER);
        out.early.retain(|e| e.to != IMPORTER);
        let _ = h.dispatch(out, None);
    }
    h.settled().await;
    if let Some(x) = &halt {
        let v = halt_json(x);
        let chain = h.core.borrow().as_ref().map(|c| c.join.chain.to_string()).unwrap_or_default();
        console_error!("lifeboat halt {chain}: {v}");
        h.state
            .storage()
            .sql()
            .exec("INSERT OR REPLACE INTO me (k, v) VALUES (?, ?)", vec![HALT_KEY.into(), v.to_string().into()])?;
        return Ok(json!({ "halt": v, "held": held(h) }));
    }
    Ok(json!({ "halt": null, "held": held(h) }))
}

/// `POST /restore`'s body (`design/DESIGN.md`, "Install operations", Whole-install restore, step 2): a restored chain's
/// committed rows from entry 1, hex, the restore manifest the customer signed (`graftyard_release::restore`), hex, and
/// what a repository's join needs beyond entry 1.
#[derive(Deserialize)]
pub struct RestoreReq {
    pub chain: ChainId,
    pub rows: Vec<String>,
    pub manifest: String,
    #[serde(default)]
    pub owner: Option<AccountId>,
}

/// The join a restored voter on `site` takes: entry 1's record, as every member's config needs it to rebuild entry 1,
/// and this site's voter of the last committed config among `rows`, at its own object name. `None` when the config
/// names no voter here.
pub fn restore_join(
    chain: ChainId,
    owner: Option<AccountId>,
    site: SiteId,
    rows: &[Vec<u8>],
) -> std::result::Result<Join, String> {
    let (record, voters) = graftyard_raft::import::restore_voters(chain, rows)?;
    let me = voters
        .into_iter()
        .find(|m| m.site == site)
        .ok_or_else(|| format!("{chain}'s config names no voter on site {}", site.0))?;
    Ok(Join {
        chain,
        me,
        record,
        peers: Vec::new(),
        owner,
        genesis: None,
        #[cfg(feature = "test-faults")]
        no_claim: false,
    })
}

/// Checks `req` against this script's anchor before any row is stored: the manifest is the customer's, for this
/// install and the cutoff its restore genesis names, and the last row is the one it names for the chain, by index and
/// SHA-256. The importer's `prev` check then ties every row below it to that one. Answers the rows, and whether the
/// manifest holds the chain read-only (`restore-packs`).
pub fn restore_rows(
    req: &RestoreReq,
    anchor: &graftyard_release::Anchor,
    cutoff: graftyard_types::Timestamp,
) -> std::result::Result<(Vec<Vec<u8>>, bool), String> {
    let m = unhex(&req.manifest).ok_or("the manifest is not hex")?;
    let m = graftyard_release::restore::RestoreManifest::verify(&m, &anchor.customer)?;
    if m.install != anchor.install || m.cutoff != cutoff {
        return Err("the manifest is for another install or cutoff".into());
    }
    let (index, sum) = m.chain(req.chain).ok_or_else(|| format!("the manifest names no {}", req.chain))?;
    let rows: Vec<Vec<u8>> =
        req.rows.iter().map(|r| unhex(r).ok_or("a row is not hex")).collect::<std::result::Result<_, _>>()?;
    let last = rows.last().ok_or("no rows")?;
    if rows.len() as u64 != index.0 || graftyard_types::Digest(sha2::Sha256::digest(last).into()) != sum {
        return Err(format!("the rows are not the manifest's {} rows ending in its row", index.0));
    }
    Ok((rows, m.held(req.chain)))
}

const RESTORE_HELD_KEY: &str = "restore_held";

/// Whether this restored voter refuses writes (`decisions/DECISIONS.md`, "`restore-packs`"): a pack its rows name was
/// not copied to two regions. Read from storage once per object and kept.
pub fn restore_held<F: Family>(h: &Host<F>) -> bool {
    if let Some(v) = h.restore_held.get() {
        return v;
    }
    let q = "SELECT v FROM me WHERE k = ?";
    let v = crate::host::rows(&h.state.storage().sql(), q, vec![RESTORE_HELD_KEY.into()]).is_ok_and(|r| !r.is_empty());
    h.restore_held.set(Some(v));
    v
}

/// The hold after a `/restore` call (`restore_hold`): set when the voter first takes its rows under a manifest that
/// holds the chain, and cleared only by a manifest that does not, so a replayed older manifest never holds a chain
/// a later one opened.
pub fn set_restore_held<F: Family>(h: &Host<F>, hold: bool) -> Result<()> {
    let sql = h.state.storage().sql();
    if hold {
        sql.exec("INSERT OR REPLACE INTO me (k, v) VALUES (?, '1')", vec![RESTORE_HELD_KEY.into()])?;
    } else {
        sql.exec("DELETE FROM me WHERE k = ?", vec![RESTORE_HELD_KEY.into()])?;
    }
    h.restore_held.set(Some(hold));
    Ok(())
}

/// What a `/restore` call does to the hold, from what the voter held before it, the manifest's index, and whether the
/// manifest holds the chain: `Some(true)` to set it, `Some(false)` to clear it, `None` to leave it.
pub fn restore_hold(before: u64, index: u64, held: bool) -> Option<bool> {
    match (held, before < index) {
        (true, true) => Some(true),
        (true, false) => None,
        (false, _) => Some(false),
    }
}

/// The last entry the copy holds.
pub fn held<F: Family>(h: &Host<F>) -> u64 {
    h.core.borrow().as_ref().map_or(0, |c| c.m.state().commit.0)
}

/// The rows of a body, decoded from hex.
pub fn rows_of(req: &ImportReq) -> Result<Vec<Vec<u8>>> {
    req.rows.iter().map(|r| unhex(r).ok_or_else(|| err("a row is not hex"))).collect()
}

#[cfg(test)]
mod tests {
    use graftyard_release::restore::RestoreManifest;
    use graftyard_release::{Anchor, InstallId, public_key};
    use graftyard_types::{ChainId, Digest, Index, Timestamp, TokenShard, Ulid};
    use sha2::{Digest as _, Sha256};

    use super::{RestoreReq, restore_hold, restore_rows};

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// `POST /restore` stores rows only under the customer's manifest for this install and cutoff, and only the
    /// manifest's count of rows ending in the row it names: a short, long or altered set is refused, and so is a
    /// manifest another key signed or one for another install or cutoff.
    #[test]
    fn restore_rows_takes_only_the_manifests_rows_under_the_customers_key() {
        let (seed, chain) = ([5u8; 32], ChainId::Tokens(TokenShard(7)));
        let anchor = Anchor { install: InstallId(Ulid(9 << 80)), customer: public_key(&seed) };
        let cutoff = Timestamp(1_800_000_000_000);
        let rows: Vec<Vec<u8>> = (1..=4u8).map(|i| vec![i; 40]).collect();
        let m = |install, cutoff, n: usize| RestoreManifest {
            install,
            cutoff,
            chains: vec![(chain, Index(n as u64), Digest(Sha256::digest(&rows[n - 1]).into()))],
            held: Vec::new(),
            reapply: Vec::new(),
        };
        let req = |m: &RestoreManifest, key: &[u8; 32], rows: &[Vec<u8>]| RestoreReq {
            chain,
            rows: rows.iter().map(|r| hex(r)).collect(),
            manifest: hex(&m.sign(key)),
            owner: None,
        };
        let good = m(anchor.install, cutoff, 3);
        assert_eq!(restore_rows(&req(&good, &seed, &rows[..3]), &anchor, cutoff), Ok((rows[..3].to_vec(), false)));
        let held = RestoreManifest { held: vec![chain], ..good.clone() };
        assert_eq!(restore_rows(&req(&held, &seed, &rows[..3]), &anchor, cutoff), Ok((rows[..3].to_vec(), true)));
        let refused = |r: RestoreReq| restore_rows(&r, &anchor, cutoff).is_err();
        assert!(refused(req(&good, &seed, &rows[..2])), "one row short");
        assert!(refused(req(&good, &seed, &rows)), "one row past the index");
        assert!(refused(req(&good, &seed, &[rows[0].clone(), rows[2].clone()])), "the named last row, one row missing");
        let mut altered = rows[..3].to_vec();
        altered[2][0] ^= 1;
        assert!(refused(req(&good, &seed, &altered)), "the last row is not the one the manifest names");
        assert!(refused(req(&good, &[6; 32], &rows[..3])), "another key signed it");
        assert!(refused(req(&m(InstallId(Ulid(8 << 80)), cutoff, 3), &seed, &rows[..3])), "another install");
        assert!(refused(req(&m(anchor.install, Timestamp(cutoff.0 + 1), 3), &seed, &rows[..3])), "another cutoff");
    }

    /// A hold is set only when the voter first takes its rows, and cleared by any manifest that does not hold the
    /// chain: a replay of the manifest that held it, after a later one opened it, leaves the chain open.
    #[test]
    fn a_restore_hold_is_set_on_the_first_rows_and_only_ever_cleared_after() {
        assert_eq!(restore_hold(0, 4, true), Some(true), "first rows under a hold");
        assert_eq!(restore_hold(4, 4, true), None, "a replayed held manifest on a voter that holds the rows");
        assert_eq!(restore_hold(4, 4, false), Some(false), "a later manifest opens it");
        assert_eq!(restore_hold(0, 4, false), Some(false));
    }
}
