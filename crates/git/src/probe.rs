//! The bucket readiness probe (`design/DESIGN.md`, Failure modes, pack buckets: "A readiness probe writes and reads a
//! canary object per bucket. Placement fails over to the other two", and the R2-outage row: "While placement fails or
//! a bucket's readiness probe is red, a hot group inlines up to 1 MiB").
//!
//! - **Who probes.** Each site probes its own bucket from its `Registry` object `probe` on that object's alarm, every
//!   `PROBE_EVERY_MS`: one create-only put of a fresh canary key, a get that must return the same bytes, then a delete.
//!   R2 deletes are free, so a round costs one Class A and one Class B operation. A site probes only its own bucket,
//!   so a lost site leaves its bucket unjudged rather than judged from far away.
//! - **When it flips.** `Readiness::step`: `PROBE_STRIKES` rounds in a row against the current verdict flip it, so a
//!   bucket goes red within `PROBE_STRIKES` rounds of failing and back within as many of recovering.
//! - **Who reads.** The edge reads every site's verdict, keeps it per isolate for `PROBE_EVERY_MS`, and treats a
//!   verdict older than `PROBE_STALE_MS`, or none, as ready: the probe only ever takes a bucket out of placement, and
//!   placement's own two-of-three rule still guards every put (`crate::store::durable_sites`).
//! - The canary keys sit under `probe/`, outside every network prefix the sweeper lists, so the sweeper never sees them.

use graftyard_types::{Digest, Region, SiteId, SiteSet, SiteTable};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::bucket::Bucket;
use crate::store::Copies;

/// How often each site probes its own bucket [guess: BF-84 wants red within 2 minutes; two strikes 30 s apart and the
/// edge's 30 s cache make at most about 90 s].
pub const PROBE_EVERY_MS: u64 = 30_000;
/// Rounds in a row against the current verdict that flip it [guess: one lost put is not an outage].
pub const PROBE_STRIKES: u8 = 2;
/// A verdict older than this is no verdict: three missed rounds, as a dead prober's.
pub const PROBE_STALE_MS: u64 = 3 * PROBE_EVERY_MS;
/// How long one round may take before it counts as failed [guess: R2's outages hung calls rather than refusing them].
pub const PROBE_CALL_MS: u64 = 10_000;

/// One bucket's verdict, as its prober stores it and the edge reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Readiness {
    pub failed: bool,
    /// Rounds in a row whose result disagreed with `failed`.
    pub streak: u8,
    /// The last round's time (ms).
    pub at: u64,
    /// When `failed` last flipped (ms), or 0.
    pub since: u64,
    /// The last failed round's error, kept while red.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

impl Readiness {
    /// The verdict after one round at `now`.
    pub fn step(&self, round: Result<(), String>, now: u64) -> Readiness {
        let bad = round.is_err();
        let why = round.err().or_else(|| if self.failed { self.why.clone() } else { None });
        if bad == self.failed {
            return Readiness { failed: self.failed, streak: 0, at: now, since: self.since, why };
        }
        let streak = self.streak.saturating_add(1);
        if streak >= PROBE_STRIKES {
            return Readiness { failed: bad, streak: 0, at: now, since: now, why: if bad { why } else { None } };
        }
        Readiness { failed: self.failed, streak, at: now, since: self.since, why }
    }

    /// Whether this verdict says red at `now`: failed and fresh.
    pub fn red_at(&self, now: u64) -> bool {
        self.failed && now.saturating_sub(self.at) <= PROBE_STALE_MS
    }
}

/// The canary key of one round, unique per prober and time, so a create-only put never meets a leftover.
pub fn canary_key(prober: SiteId, now: u64) -> String {
    format!("probe/{}/{now:020}", prober.0)
}

/// One round on `bucket`: a create-only put of a fresh canary, a get that must return its bytes, then a delete of it.
/// The host bounds the round by `PROBE_CALL_MS`.
pub async fn round<B: Bucket>(bucket: &B, prober: SiteId, now: u64) -> Result<(), String> {
    let key = canary_key(prober, now);
    let body = format!("graftyard probe {} {now}", prober.0).into_bytes();
    let sum = Digest(Sha256::digest(&body).into());
    bucket.put_new(&key, &body, sum, &[]).await.map_err(|e| format!("put: {}", e.0))?;
    let got = bucket.get(&key).await.map_err(|e| format!("get: {}", e.0))?;
    // A leftover canary after a failed delete is harmless: its key is never written again.
    let _ = bucket.delete(&[key]).await;
    match got {
        Some(b) if b == body => Ok(()),
        Some(_) => Err("get: the canary's bytes differ from the put's".into()),
        None => Err("get: the canary just put is missing".into()),
    }
}

/// The red buckets among `reports` at `now`: each site's own verdict, red only while failed and fresh.
pub fn red(reports: &[(SiteId, Readiness)], now: u64) -> SiteSet {
    SiteSet::of(reports.iter().filter(|(_, r)| r.red_at(now)).map(|(s, _)| *s))
}

/// The buckets of `placement` a pack goes to while `red` holds: the ready ones when they alone meet `copies`, else
/// all of them, so a probe never stops a placement the buckets themselves could still make.
pub fn usable(sites: &SiteTable, placement: &[SiteId], red: SiteSet, copies: Copies) -> Vec<SiteId> {
    let ready: Vec<SiteId> = placement.iter().copied().filter(|s| !red.contains(*s)).collect();
    if meets(sites, &ready, copies) { ready } else { placement.to_vec() }
}

/// Whether placement fails for `placement` while `red` holds: its ready buckets cannot meet `copies`, which the R2
/// outage path reads as `placement_ok: false`.
pub fn failing(sites: &SiteTable, placement: &[SiteId], red: SiteSet, copies: Copies) -> bool {
    let ready: Vec<SiteId> = placement.iter().copied().filter(|s| !red.contains(*s)).collect();
    !meets(sites, &ready, copies)
}

fn meets(sites: &SiteTable, held: &[SiteId], copies: Copies) -> bool {
    let mut regions: Vec<Region> = held.iter().filter_map(|s| sites.get(*s)).map(|s| s.region).collect();
    regions.sort_by_key(|r| r.hint());
    regions.dedup();
    let need = match copies {
        Copies::TwoRegions => 2,
        Copies::Solo => 1,
    };
    regions.len() >= need
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::MemBucket;
    use futures_executor::block_on;
    use graftyard_types::{Site, SiteLink};

    fn site(id: u8, region: Region) -> Site {
        Site {
            id: SiteId(id),
            script: format!("s{id}"),
            account: "acct".into(),
            region,
            jurisdiction: None,
            bucket: format!("b{id}"),
            release: None,
            link: SiteLink::Binding { member_class: "Member".into() },
            spare: false,
        }
    }

    fn table() -> SiteTable {
        // Two buckets share a region, so dropping the wrong one changes the answer.
        SiteTable(vec![site(0, Region::Enam), site(1, Region::Weur), site(2, Region::Weur)])
    }

    #[test]
    fn a_verdict_flips_only_after_strikes_in_a_row_both_ways() {
        let mut r = Readiness::default();
        let bad = || Err::<(), String>("put: down".into());
        r = r.step(bad(), 1);
        assert!(!r.failed, "one failed round is not red");
        r = r.step(Ok(()), 2);
        r = r.step(bad(), 3);
        assert!(!r.failed, "a success between failures resets the count");
        r = r.step(bad(), 4);
        assert!(r.failed && r.since == 4 && r.why.as_deref() == Some("put: down"));
        r = r.step(Ok(()), 5);
        assert!(r.failed, "one good round is not ready");
        assert_eq!(r.why.as_deref(), Some("put: down"), "the cause stays while red");
        r = r.step(Ok(()), 6);
        assert!(!r.failed && r.since == 6 && r.why.is_none());
    }

    #[test]
    fn a_stale_red_verdict_is_no_verdict() {
        let r = Readiness { failed: true, at: 1_000, ..Default::default() };
        assert!(r.red_at(1_000 + PROBE_STALE_MS));
        assert!(!r.red_at(1_001 + PROBE_STALE_MS));
        assert_eq!(red(&[(SiteId(1), r)], 1_001 + PROBE_STALE_MS), SiteSet::EMPTY);
    }

    #[test]
    fn red_buckets_leave_placement_only_while_the_rest_span_two_regions() {
        let t = table();
        let all = [SiteId(0), SiteId(1), SiteId(2)];
        // One weur bucket red: enam and the other weur still make two regions.
        let one = SiteSet::of([SiteId(2)]);
        assert_eq!(usable(&t, &all, one, Copies::TwoRegions), vec![SiteId(0), SiteId(1)]);
        assert!(!failing(&t, &all, one, Copies::TwoRegions));
        // The enam bucket red: two weur buckets are one region, so placement fails and all three are still tried.
        let enam = SiteSet::of([SiteId(0)]);
        assert!(failing(&t, &all, enam, Copies::TwoRegions));
        assert_eq!(usable(&t, &all, enam, Copies::TwoRegions), all.to_vec());
        // Solo needs one bucket.
        assert!(!failing(&t, &[SiteId(0)], SiteSet::EMPTY, Copies::Solo));
        assert!(failing(&t, &[SiteId(0)], enam, Copies::Solo));
    }

    #[test]
    fn a_round_fails_on_a_refused_put_or_an_unreadable_bucket_and_leaves_no_canary() {
        let b = MemBucket::default();
        assert_eq!(block_on(round(&b, SiteId(1), 7)), Ok(()));
        assert!(b.keys().is_empty(), "the canary is deleted");
        b.fail_puts(true);
        assert!(block_on(round(&b, SiteId(1), 8)).unwrap_err().starts_with("put:"));
        b.fail_puts(false);
        b.fail_gets(true);
        assert!(block_on(round(&b, SiteId(1), 9)).unwrap_err().starts_with("get:"));
        b.fail_gets(false);
        b.wrong_gets(true);
        assert!(block_on(round(&b, SiteId(1), 11)).unwrap_err().contains("differ"), "a wrong body fails the round");
        b.wrong_gets(false);
        assert!(block_on(round(&b, SiteId(1), 10)).is_ok(), "a later round on a new key passes");
        assert!(!canary_key(SiteId(1), 10).starts_with("pack/"), "the sweeper never lists a canary");
    }
}
