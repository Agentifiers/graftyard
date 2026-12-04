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

/// `POST /restore`'s body (`design/DESIGN.md`, "Install operations", Whole-install restore, step 2): one page of a
/// restored chain's committed rows, hex, from index `from` (1 for a chain posted whole), the restore manifest the
/// customer signed (`graftyard_release::restore`), hex, and what the voter's join needs beyond the page: entry 1 and
/// the chain's last config row (`head`), when the page holds neither, and a repository's owner.
#[derive(Deserialize)]
pub struct RestoreReq {
    pub chain: ChainId,
    pub rows: Vec<String>,
    pub manifest: String,
    #[serde(default)]
    pub owner: Option<AccountId>,
    #[serde(default = "first")]
    pub from: u64,
    #[serde(default)]
    pub head: Vec<String>,
}

fn first() -> u64 {
    1
}

/// The join a restored voter on `site` takes: entry 1's record, as every member's config needs it to rebuild entry 1,
/// and this site's voter of the last committed config among `rows`, at its own object name. `None` when the config
/// names no voter here.
pub fn restore_join<R: AsRef<[u8]>>(
    chain: ChainId,
    owner: Option<AccountId>,
    site: SiteId,
    rows: &[R],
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

/// A checked `/restore` page: its rows, the rows a new voter joins from (`RestoreManifest::join_rows`), the index of
/// the page's last row and the chain's index at the cutoff, and whether the manifest holds the chain read-only
/// (`restore-packs`).
#[derive(Debug, PartialEq, Eq)]
pub struct RestorePage {
    pub rows: Vec<Vec<u8>>,
    pub join: Vec<Vec<u8>>,
    pub end: u64,
    pub index: u64,
    pub hold: bool,
}

/// Whether a voter holding `held` rows takes a page from `from`: only one that starts at or below its next row, so
/// the importer never meets a gap, which it would store as a halt.
pub fn page_follows(held: u64, from: u64) -> std::result::Result<(), String> {
    if from > held + 1 { Err(format!("this voter holds {held} rows: post the page from {}", held + 1)) } else { Ok(()) }
}

/// Whether a restored voter is still taking its rows: its gate is closed and it holds fewer than the manifest's index
/// for its chain. Such a voter starts no campaign, so no group elects between two pages and writes a row the next
/// page would contradict.
pub fn restoring<F: Family>(h: &Host<F>) -> bool {
    restore_gated(h) && me_int(h, RESTORE_INDEX_KEY).is_some_and(|i| held(h) < i)
}

/// Records the manifest's index for this voter's chain, which `restoring` compares against.
pub fn set_restore_index<F: Family>(h: &Host<F>, index: u64) -> Result<()> {
    h.state.storage().sql().exec(
        "INSERT OR REPLACE INTO me (k, v) VALUES (?, ?)",
        vec![RESTORE_INDEX_KEY.into(), index.to_string().into()],
    )?;
    Ok(())
}

fn me_int<F: Family>(h: &Host<F>, key: &str) -> Option<u64> {
    let rows = crate::host::rows(&h.state.storage().sql(), "SELECT v FROM me WHERE k = ?", vec![key.into()]).ok()?;
    crate::host::text(rows.first()?.first()?).ok()?.parse().ok()
}

/// Checks `req` against this script's anchor before any row is stored: the manifest is the customer's, for this
/// install and the cutoff its restore genesis names, and the page's last row, at `from` plus its length less one, is
/// one it names for the chain by index and SHA-256: the chain's own index, or a page end it signed
/// (`decisions/DECISIONS.md`, "`restore-pages`"). The importer's `prev` check then ties every row of the page to that
/// one, and the first row to the last the voter holds, so a page is taken only on top of the one before it.
pub fn restore_rows(
    req: &RestoreReq,
    anchor: &graftyard_release::Anchor,
    cutoff: graftyard_types::Timestamp,
) -> std::result::Result<RestorePage, String> {
    let (_, m) = manifest_for(&req.manifest, anchor, cutoff)?;
    let (index, _) = m.chain(req.chain).ok_or_else(|| format!("the manifest names no {}", req.chain))?;
    let hexes = |v: &[String]| -> std::result::Result<Vec<Vec<u8>>, String> {
        v.iter().map(|r| unhex(r).ok_or_else(|| "a row is not hex".to_string())).collect()
    };
    let (rows, head) = (hexes(&req.rows)?, hexes(&req.head)?);
    let last = rows.last().ok_or("no rows")?;
    if req.from == 0 {
        return Err("rows start at entry 1".into());
    }
    let end = req.from + rows.len() as u64 - 1;
    let sum = graftyard_types::Digest(sha2::Sha256::digest(last).into());
    if m.page_end(req.chain, graftyard_types::Index(end)) != Some(sum) {
        return Err(format!("the rows from {} are not a page the manifest signed for {}", req.from, req.chain));
    }
    let join = m.join_rows(req.chain, req.from, &rows, &head)?.into_iter().map(<[u8]>::to_vec).collect();
    Ok(RestorePage { rows, join, end, index: index.0, hold: m.held(req.chain) })
}

const RESTORE_HELD_KEY: &str = "restore_held";
const RESTORE_GATE_KEY: &str = "restore_gate";
const RESTORE_INDEX_KEY: &str = "restore_index";

/// A flag row in `me`, read from storage once per object and kept in `cell`.
fn me_flag<F: Family>(h: &Host<F>, key: &str, cell: &std::cell::Cell<Option<bool>>) -> bool {
    if let Some(v) = cell.get() {
        return v;
    }
    let q = "SELECT v FROM me WHERE k = ?";
    let v = crate::host::rows(&h.state.storage().sql(), q, vec![key.into()]).is_ok_and(|r| !r.is_empty());
    cell.set(Some(v));
    v
}

fn set_me_flag<F: Family>(h: &Host<F>, key: &str, cell: &std::cell::Cell<Option<bool>>, on: bool) -> Result<()> {
    let sql = h.state.storage().sql();
    if on {
        sql.exec("INSERT OR REPLACE INTO me (k, v) VALUES (?, '1')", vec![key.into()])?;
    } else {
        sql.exec("DELETE FROM me WHERE k = ?", vec![key.into()])?;
    }
    cell.set(Some(on));
    Ok(())
}

/// Whether this restored voter refuses writes (`decisions/DECISIONS.md`, "`restore-packs`"): a pack its rows name was
/// not copied to two regions.
pub fn restore_held<F: Family>(h: &Host<F>) -> bool {
    me_flag(h, RESTORE_HELD_KEY, &h.restore_held)
}

/// The hold after a `/restore` call (`restore_hold`): set when the voter first takes its rows under a manifest that
/// holds the chain, and cleared only by a manifest that does not, so a replayed older manifest never holds a chain
/// a later one opened.
pub fn set_restore_held<F: Family>(h: &Host<F>, hold: bool) -> Result<()> {
    set_me_flag(h, RESTORE_HELD_KEY, &h.restore_held, hold)
}

/// Whether this restored voter's write gate is closed (step 5, `decisions/DECISIONS.md`, "`restore-open`"): it took
/// its rows and no open statement has reached it yet. Closed, it refuses every write but the re-apply commands its
/// manifest signed.
pub fn restore_gated<F: Family>(h: &Host<F>) -> bool {
    me_flag(h, RESTORE_GATE_KEY, &h.restore_gate)
}

/// Closes the gate (a voter's first rows) or opens it (an open statement).
pub fn set_restore_gated<F: Family>(h: &Host<F>, gated: bool) -> Result<()> {
    set_me_flag(h, RESTORE_GATE_KEY, &h.restore_gate, gated)
}

/// A restored manifest for this install and the cutoff its restore genesis names, under the anchor's customer key.
fn manifest_for(
    hex: &str,
    anchor: &graftyard_release::Anchor,
    cutoff: graftyard_types::Timestamp,
) -> std::result::Result<(Vec<u8>, graftyard_release::restore::RestoreManifest), String> {
    let bytes = unhex(hex).ok_or("the manifest is not hex")?;
    let m = graftyard_release::restore::RestoreManifest::verify(&bytes, &anchor.customer)?;
    if m.install != anchor.install || m.cutoff != cutoff {
        return Err("the manifest is for another install or cutoff".into());
    }
    Ok((bytes, m))
}

/// `/commit`'s `restore` field: a re-apply command, which a gated voter takes only as the `k`th of the commands the
/// manifest signed for its chain, under the request id that position draws (`reapply_rid`).
#[derive(Deserialize)]
pub struct ReapplyReq {
    pub manifest: String,
    pub reapply: Vec<String>,
    pub k: usize,
}

/// The signed command and request id a `ReapplyReq` names for `chain`, or why it names none.
pub fn reapply_cmd(
    r: &ReapplyReq,
    chain: ChainId,
    anchor: &graftyard_release::Anchor,
    cutoff: graftyard_types::Timestamp,
) -> std::result::Result<(String, graftyard_types::RequestId), String> {
    use graftyard_release::restore::{reapply_digest, reapply_rid};
    let (_, m) = manifest_for(&r.manifest, anchor, cutoff)?;
    let texts: Vec<Vec<u8>> = r.reapply.iter().map(|c| c.as_bytes().to_vec()).collect();
    if texts.is_empty() || !m.reapplies(chain, &texts) {
        return Err(format!("not the re-apply commands the manifest signed for {chain}"));
    }
    let cmd = r.reapply.get(r.k).ok_or("no such re-apply command")?;
    Ok((cmd.clone(), graftyard_types::RequestId(reapply_rid(cutoff, &reapply_digest(&texts), r.k))))
}

/// `POST /restore_open`'s body: the open statement the customer signed over this manifest (`restore::sign_open`).
#[derive(Deserialize)]
pub struct OpenReq {
    pub manifest: String,
    pub open: String,
}

/// Whether `req` opens a voter of `chain` that holds `held` rows: the manifest is the customer's for this install and
/// cutoff, names the chain at an index the voter holds and does not hold it for a missing pack, and the open
/// statement is the customer's over that manifest.
pub fn opens(
    req: &OpenReq,
    chain: ChainId,
    held: u64,
    anchor: &graftyard_release::Anchor,
    cutoff: graftyard_types::Timestamp,
) -> std::result::Result<(), String> {
    let (bytes, m) = manifest_for(&req.manifest, anchor, cutoff)?;
    let (index, _) = m.chain(chain).ok_or_else(|| format!("the manifest names no {chain}"))?;
    if held < index.0 {
        return Err(format!("this voter holds {held} of the manifest's {} rows", index.0));
    }
    if m.held(chain) {
        return Err(format!("the manifest holds {chain} for a missing pack"));
    }
    let sig = unhex(&req.open).ok_or("the open statement is not hex")?;
    graftyard_release::restore::verify_open(&sig, &anchor.customer, m.install, cutoff, &bytes)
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
    use graftyard_release::restore::{Pages, RestoreManifest};
    use graftyard_release::{Anchor, InstallId, public_key};
    use graftyard_types::{ChainId, Digest, Index, Timestamp, TokenShard, Ulid};
    use sha2::{Digest as _, Sha256};

    use super::{
        OpenReq, ReapplyReq, RestorePage, RestoreReq, opens, page_follows, reapply_cmd, restore_hold, restore_rows,
    };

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
            pages: Vec::new(),
        };
        let req = |m: &RestoreManifest, key: &[u8; 32], rows: &[Vec<u8>]| RestoreReq {
            chain,
            rows: rows.iter().map(|r| hex(r)).collect(),
            manifest: hex(&m.sign(key)),
            owner: None,
            from: 1,
            head: Vec::new(),
        };
        let page = |rows: &[Vec<u8>], hold| {
            let end = rows.len() as u64;
            Ok(RestorePage { rows: rows.to_vec(), join: rows.to_vec(), end, index: 3, hold })
        };
        let good = m(anchor.install, cutoff, 3);
        assert_eq!(restore_rows(&req(&good, &seed, &rows[..3]), &anchor, cutoff), page(&rows[..3], false));
        let held = RestoreManifest { held: vec![chain], ..good.clone() };
        assert_eq!(restore_rows(&req(&held, &seed, &rows[..3]), &anchor, cutoff), page(&rows[..3], true));
        // In pages (`restore-pages`): each ends at a row the manifest signed, counted from `from`, and joins from the
        // signed head of entry 1 (here also the config row).
        let sum = |r: &Vec<u8>| Digest(Sha256::digest(r).into());
        let paged = RestoreManifest {
            pages: vec![(chain, Pages { config: Index(1), ends: vec![(Index(1), sum(&rows[0]))] })],
            ..good.clone()
        };
        let at = |from, part: &[Vec<u8>], head: &[Vec<u8>]| RestoreReq {
            from,
            head: head.iter().map(|r| hex(r)).collect(),
            ..req(&paged, &seed, part)
        };
        let head = [rows[0].clone()];
        let ok = |from, part: &[Vec<u8>]| restore_rows(&at(from, part, &head), &anchor, cutoff);
        assert_eq!(
            ok(2, &rows[1..3]),
            Ok(RestorePage { rows: rows[1..3].to_vec(), join: head.to_vec(), end: 3, index: 3, hold: false }),
            "the last page"
        );
        assert_eq!(ok(1, &rows[..1]).map(|p| p.end), Ok(1), "the first page");
        assert!(ok(1, &rows[..2]).is_err(), "a page ending at a row not signed as one");
        assert!(ok(3, &rows[1..3]).is_err(), "the last page claimed from the wrong index");
        assert!(ok(1, &[rows[1].clone()]).is_err(), "another row at a signed page end");
        assert!(restore_rows(&at(2, &rows[1..3], &[]), &anchor, cutoff).is_err(), "a page with no head");
        assert!(restore_rows(&at(2, &rows[1..3], &[rows[1].clone()]), &anchor, cutoff).is_err(), "a head not signed");
        assert!(
            restore_rows(&RestoreReq { from: 2, ..req(&good, &seed, &rows[1..3]) }, &anchor, cutoff).is_err(),
            "a chain the manifest does not page goes whole from entry 1"
        );
        assert!(restore_rows(&RestoreReq { from: 0, ..req(&good, &seed, &rows[..3]) }, &anchor, cutoff).is_err());
        // A voter takes a page only on top of what it holds.
        assert_eq!(page_follows(0, 1), Ok(()));
        assert_eq!(page_follows(5, 6), Ok(()));
        assert_eq!(page_follows(5, 2), Ok(()), "an overlap the importer skips");
        assert!(page_follows(5, 7).is_err(), "a gap");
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

    /// Step 5's gate opens a voter only under the customer's open statement over the manifest it took its rows under,
    /// once it holds the manifest's index for its chain, and never for a chain the manifest holds for a missing pack. A
    /// gated voter takes a re-apply command only as the manifest signed it for its chain, at the request id its
    /// position draws.
    #[test]
    fn the_gate_opens_only_under_the_customers_statement_and_takes_only_signed_reapplies() {
        use graftyard_release::restore::{reapply_digest, reapply_rid, sign_open};
        let (seed, chain, other) = ([5u8; 32], ChainId::Tokens(TokenShard(7)), ChainId::Tokens(TokenShard(8)));
        let anchor = Anchor { install: InstallId(Ulid(9 << 80)), customer: public_key(&seed) };
        let cutoff = Timestamp(1_800_000_000_000);
        let cmds = vec![r#"{"a":1}"#.to_string(), r#"{"b":2}"#.to_string()];
        let texts: Vec<Vec<u8>> = cmds.iter().map(|c| c.as_bytes().to_vec()).collect();
        let m = RestoreManifest {
            install: anchor.install,
            cutoff,
            chains: vec![(chain, Index(6), Digest([1; 32])), (other, Index(2), Digest([2; 32]))],
            held: vec![other],
            reapply: vec![(chain, reapply_digest(&texts))],
            pages: Vec::new(),
        };
        let signed = m.sign(&seed);
        let open = |key: &[u8; 32], bytes: &[u8]| OpenReq {
            manifest: hex(&signed),
            open: hex(&sign_open(key, anchor.install, cutoff, bytes)),
        };
        assert_eq!(opens(&open(&seed, &signed), chain, 6, &anchor, cutoff), Ok(()));
        assert_eq!(opens(&open(&seed, &signed), chain, 9, &anchor, cutoff), Ok(()), "past the index: it took writes");
        assert!(opens(&open(&seed, &signed), chain, 5, &anchor, cutoff).is_err(), "short of the index");
        assert!(opens(&open(&seed, &signed), other, 2, &anchor, cutoff).is_err(), "held for a missing pack");
        assert!(opens(&open(&[6; 32], &signed), chain, 6, &anchor, cutoff).is_err(), "another key's statement");
        let elsewhere = RestoreManifest { held: Vec::new(), ..m.clone() }.sign(&seed);
        assert!(
            opens(&open(&seed, &elsewhere), chain, 6, &anchor, cutoff).is_err(),
            "a statement over another manifest"
        );
        assert!(opens(&open(&seed, &signed), chain, 6, &anchor, Timestamp(cutoff.0 + 1)).is_err(), "another cutoff");

        let req = |k, reapply: Vec<String>| ReapplyReq { manifest: hex(&signed), reapply, k };
        let want = graftyard_types::RequestId(reapply_rid(cutoff, &reapply_digest(&texts), 1));
        assert_eq!(reapply_cmd(&req(1, cmds.clone()), chain, &anchor, cutoff), Ok((cmds[1].clone(), want)));
        assert!(reapply_cmd(&req(2, cmds.clone()), chain, &anchor, cutoff).is_err(), "past the signed commands");
        assert!(reapply_cmd(&req(0, cmds[..1].to_vec()), chain, &anchor, cutoff).is_err(), "a list it did not sign");
        assert!(reapply_cmd(&req(0, cmds.clone()), other, &anchor, cutoff).is_err(), "signed for another chain");
        assert!(reapply_cmd(&req(0, Vec::new()), other, &anchor, cutoff).is_err(), "no commands is no re-apply");
    }
}
