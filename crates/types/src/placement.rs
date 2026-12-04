//! Members and placements (`design/DESIGN.md`, Shape, "Sites and placement").

use std::time::Duration;

use arrayvec::ArrayVec;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::chain::ChainId;
use crate::ids::Timestamp;
use crate::site::{Region, SiteId, SiteTable};

/// [guess]: intra-region round trips are a few ms, enam to weur about 80 ms.
pub const MIN_PAIR_RTT: Duration = Duration::from_millis(30);

/// The most a group's home may measure to its nearest other voter, by the home's region, in ms. A home's commit
/// rounds follow that round trip: at 300 commands/s every B0-02 run whose near follower measured 100 ms or less
/// passed, and 3 of 10 over 110 ms did [measured, `tests/m0/results/carried-2.md`]. 100 ms is B0-12's median enam to
/// weur pair, and an apac home's 198 ms is its median enam to apac pair, the same quantile [measured,
/// `tests/m0/results/b0-12.json`]. A home in a region with no row is not bounded: every other placement's homes have a
/// nearer voter than `Tri`'s.
pub const NEAR_RTT: &[(Region, u16)] = &[(Region::Enam, 100), (Region::Weur, 100), (Region::Apac, 198)];

/// The daily near check's bound, by the home's region: half again over `NEAR_RTT`, past the pair's own spread. All 117
/// daily re-placements on six installs on 2026-11-16 measured the enam home's weur follower at 101 to 148 ms (p90 131)
/// against 100 [measured, Workers Logs, `tests/am1/results/lm1-rows-m3f.md`, "The daily near check re-placed healthy
/// groups"],
/// and B0-12's enam to weur pairs ran to p99 135 ms and enam to apac to p99 262 ms [measured,
/// `tests/m0/results/b0-12.json`]. A new generation lands in the same region and draws from the same spread (one
/// create's 8 tries read 108 to 114 ms, `decisions/DECISIONS.md`, "A group's home must have a voter within
/// `NEAR_RTT`"), so only a reading past every one of these is a member worth moving [inference].
pub const NEAR_RECHECK: &[(Region, u16)] = &[(Region::Enam, 150), (Region::Weur, 150), (Region::Apac, 297)];

/// New generations a group's leader tries for its nearer follower before it keeps the nearest it found (`/place`)
/// [inference: 16 of 35 measured groups had a near follower within 100 ms on `graft-m3c`, so 8 tries leave about 1
/// in 140 groups there over the bound; on an install whose pair sits over it, every create spends all 8].
pub const PLACE_TRIES: usize = 8;

/// When no try met `NEAR_RTT`, the one `/place` keeps: the index of the try whose home measured the lowest near
/// round trip, or `None` to keep the member those tries would have replaced, which measured `current_ms`. A tie
/// keeps the earlier one, and the current member over any try, so a recheck never moves a member for nothing. The
/// bound is a goal, not a gate: a create never fails on it, since some installs' pairs sit over it every time.
pub fn nearest_try(current_ms: u16, tries: &[u16]) -> Option<usize> {
    let (i, &ms) = tries.iter().enumerate().min_by_key(|&(i, ms)| (*ms, i))?;
    (ms < current_ms).then_some(i)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemberKind {
    Full,
    /// Stores (term, index, digest), never content: used for residency.
    Witness,
    /// Stores content, never votes, serves read-index reads: hot groups only.
    Learner,
}

impl MemberKind {
    fn letter(self) -> char {
        match self {
            MemberKind::Full => 'f',
            MemberKind::Witness => 'w',
            MemberKind::Learner => 'l',
        }
    }
}

/// `do_name` is "{chain}#{generation}#{kind}{slot}": `kind` is `f`, `w`, or `l`, and `slot` is the member's voter or
/// learner position, so a learner beside its group's voter on one site, or two learners on one site, never share an
/// object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub site: SiteId,
    pub kind: MemberKind,
    pub slot: u8,
    pub generation: u32,
    pub do_name: Box<str>,
}

/// The first raft address of a learner: learner slot `k` is addressed as `SiteId(LEARNER_ADDR + k)`, above every
/// site id (sites are below 64), so a learner beside a voter on one site, or two learners on one site, never share an
/// address in a group's messages, its leader's progress, or its quorum counts. Not in the design, whose messages name
/// sites only.
pub const LEARNER_ADDR: u8 = 192;

impl Member {
    pub fn new(chain: ChainId, site: SiteId, kind: MemberKind, slot: u8, generation: u32) -> Member {
        let do_name = format!("{chain}#{generation}#{}{slot}", kind.letter()).into_boxed_str();
        Member { site, kind, slot, generation, do_name }
    }

    /// Where the group's messages to this member go: its site for a voter, `learner_addr(slot)` for a learner.
    pub fn addr(&self) -> SiteId {
        match self.kind {
            MemberKind::Learner => learner_addr(self.slot),
            MemberKind::Full | MemberKind::Witness => self.site,
        }
    }
}

pub fn learner_addr(slot: u8) -> SiteId {
    assert!(usize::from(slot) < MAX_LEARNERS, "learner slot {slot} is not below MAX_LEARNERS");
    SiteId(LEARNER_ADDR + slot)
}

/// The learner slot an address names, or `None` for a voter's site.
pub fn learner_slot(addr: SiteId) -> Option<u8> {
    addr.0.checked_sub(LEARNER_ADDR).filter(|s| usize::from(*s) < MAX_LEARNERS)
}

/// A group's read rate (req/s) that adds learners.
pub const LEARNER_AT: u32 = 500;
pub const MAX_LEARNERS: usize = 16;
/// Narrow reads a second one learner takes [inference: `design/DESIGN.md`, Scale, "1,000 req/s per learner"]. A
/// whole-tier read of journey 9's 1 MB dump counted as 50, since one learner served about 20 a second
/// (`tests/am1/results/learner-dumps.md`); its API reads are now narrow and count once (`graftyard_api::narrow`).
pub const LEARNER_READS: u32 = 1_000;

/// One group's reads, as `graft-ops` sums them from Analytics Engine counters: per region the edges' read rate
/// (req/s) at the day's peak. The design names `GroupLoad` without defining it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLoad {
    pub reads: SmallVec<[(Region, u32); 6]>,
}

/// The region a learner for reads from `reads` goes to among `sites`, the regions the install has a non-spare site in:
/// `reads` itself when it has one, else the first such region on its continent (`Region::continent`), else none.
/// `wnam` reads on an install with sites in enam, weur and apac go to enam [inference: the same continent is the
/// nearest site with no round trip measured].
pub fn learner_region(reads: Region, sites: &[Region]) -> Option<Region> {
    if sites.contains(&reads) {
        return Some(reads);
    }
    let mut near: Vec<Region> = sites.iter().copied().filter(|s| s.continent() == reads.continent()).collect();
    near.sort_by_key(|r| *r as u8);
    near.first().copied()
}

/// A group at `LEARNER_AT` or more whose reads come only from regions with no site on their continent: no learner can
/// go near them (F289). The caller reports it, never places nothing in silence.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{rate} req/s from {regions:?}, and the install has no site on their continents")]
pub struct NoLearnerSite {
    pub rate: u64,
    pub regions: Vec<Region>,
}

/// The regions to place learners in for one group, each one of `sites` (the regions the install has a non-spare site
/// in): none while the group's reads stay under `LEARNER_AT`; above it, each region's reads count toward the site
/// region `learner_region` gives it, `ceil(rate / LEARNER_READS)` per site region, handed out one at a time to the
/// busiest still owed one, up to `MAX_LEARNERS`. A region may appear more than once, so two learners can share a site.
/// `NoLearnerSite` when the reads are at `LEARNER_AT` or more and no region has a site on its continent (F289: on
/// graft-m2b 672 req/s from `wnam`, where it has no site, placed nothing and said nothing). Pure: `graft-ops`'s
/// daily cron reads the counters and the leader applies the answer with a config change.
pub fn place_learners(load: &GroupLoad, sites: &[Region]) -> Result<ArrayVec<Region, MAX_LEARNERS>, NoLearnerSite> {
    let mut out = ArrayVec::new();
    let total: u64 = load.reads.iter().map(|(_, r)| u64::from(*r)).sum();
    if total < u64::from(LEARNER_AT) {
        return Ok(out);
    }
    let mut rates: Vec<(Region, u32)> = Vec::new();
    for &(g, r) in load.reads.iter().filter(|(_, r)| *r > 0) {
        let Some(at) = learner_region(g, sites) else { continue };
        match rates.iter_mut().find(|(x, _)| *x == at) {
            Some((_, n)) => *n = n.saturating_add(r),
            None => rates.push((at, r)),
        }
    }
    if rates.is_empty() {
        let regions = load.reads.iter().filter(|(_, r)| *r > 0).map(|(g, _)| *g).collect();
        return Err(NoLearnerSite { rate: total, regions });
    }
    let mut owed: Vec<(Region, u32, u32)> = rates.into_iter().map(|(g, r)| (g, r, r.div_ceil(LEARNER_READS))).collect();
    // Busiest first; ties by region order, so every run answers the same.
    owed.sort_by_key(|&(g, r, _)| (std::cmp::Reverse(r), g as u8));
    while !out.is_full() {
        let mut gave = false;
        for (g, _, n) in owed.iter_mut() {
            if *n > 0 && !out.is_full() {
                out.push(*g);
                *n -= 1;
                gave = true;
            }
        }
        if !gave {
            break;
        }
    }
    Ok(out)
}

/// One row per other voter in each member's own SQLite, outside `GroupConfig` and the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rtt {
    pub peer: SiteId,
    /// Median of 20 binding round trips.
    pub median_ms: u16,
    pub at: Timestamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlacementName {
    /// A enam, B weur, C apac, all Full.
    Tri,
    /// enam, wnam, weur, all Full.
    Na3,
    /// enam (us), wnam (us) Full, weur Witness.
    Us2w,
    /// weur (eu), eeur (eu) Full, enam Witness.
    Eu2w,
    /// apac, oc Full, wnam Witness.
    Apac2w,
    /// One Full member on one site. Evaluation only.
    Solo,
}

impl PlacementName {
    /// The voter kinds in record order. The `*2w` placements put their Witness last.
    pub fn kinds(self) -> &'static [MemberKind] {
        use MemberKind::{Full, Witness};
        match self {
            PlacementName::Tri | PlacementName::Na3 => &[Full, Full, Full],
            PlacementName::Us2w | PlacementName::Eu2w | PlacementName::Apac2w => &[Full, Full, Witness],
            PlacementName::Solo => &[Full],
        }
    }

    /// The residency domain this placement keeps an owner's data in (`design/SHARED.md`, "Public service concerns",
    /// Residency): each `*2w` placement is its own, and every other placement has none.
    pub fn residency(self) -> Option<PlacementName> {
        match self {
            PlacementName::Us2w | PlacementName::Eu2w | PlacementName::Apac2w => Some(self),
            PlacementName::Tri | PlacementName::Na3 | PlacementName::Solo => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SystemChain {
    Release,
    Names,
    Tokens,
    Ids,
}

/// Where one owner's chains, or one system chain, live. `sites` are logical and in record order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementRecord {
    pub name: PlacementName,
    pub sites: SmallVec<[SiteId; 3]>,
    pub home: SiteId,
    pub generation: u32,
    pub moving_from: Option<Box<PlacementRecord>>,
    pub at: Timestamp,
}

impl PlacementRecord {
    /// The bootstrap voters a caller with no cached config calls, in record order, all at the record's generation.
    pub fn bootstrap_members(&self, chain: ChainId) -> Vec<Member> {
        self.sites
            .iter()
            .zip(self.name.kinds())
            .enumerate()
            .map(|(slot, (&site, &kind))| Member::new(chain, site, kind, slot as u8, self.generation))
            .collect()
    }

    /// The sites whose buckets may hold the group's content (packs, blobs, snapshots, composed chains, clone-cache
    /// entries), in record order: its Full sites. A `*2w` record's Witness stores (term, index, digest), never content
    /// (`design/DESIGN.md`, Shape, `MemberKind`), so its bucket takes none of the owner's bytes (OPEN-QUESTIONS F317).
    pub fn content_sites(&self) -> SmallVec<[SiteId; 3]> {
        self.sites.iter().zip(self.name.kinds()).filter(|(_, k)| **k == MemberKind::Full).map(|(s, _)| *s).collect()
    }

    /// The records a lookup tries in order: this one, then each `moving_from` behind it.
    pub fn lookup_order(&self) -> impl Iterator<Item = &PlacementRecord> {
        std::iter::successors(Some(self), |r| r.moving_from.as_deref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlacementError {
    #[error("{name:?} needs {want} sites, got {got}")]
    SiteCount { name: PlacementName, want: usize, got: usize },
    #[error("site {0:?} named twice")]
    SameSite(SiteId),
    #[error("sites {0:?} and {1:?} are in one region")]
    SameRegion(SiteId, SiteId),
    #[error("sites {0:?} and {1:?} are in one account, and the install separates accounts")]
    SameAccount(SiteId, SiteId),
    #[error("voters on {0:?} and {1:?} are {2} ms apart, under MIN_PAIR_RTT")]
    TooClose(SiteId, SiteId, u16),
    #[error("no round-trip measurement between {0:?} and {1:?}")]
    Unmeasured(SiteId, SiteId),
    #[error("fewer than two Full voters")]
    TooFewFull,
    #[error("a Solo placement needs the install's signed evaluation flag")]
    SoloNeedsEvaluation,
    #[error("home {0:?} is not a Full voter")]
    BadHome(SiteId),
    #[error("site {0:?} is not in the site table")]
    UnknownSite(SiteId),
    #[error("a learner is not a voter kind, and a voter cannot be a learner")]
    WrongKind,
    #[error("two learners hold slot {0}, or it is not below MAX_LEARNERS")]
    SameSlot(u8),
    #[error("two members on site {0:?} would share the object {1}")]
    SameObject(SiteId, Box<str>),
    #[error("home {home:?}'s nearest voter, {nearest:?}, is {ms} ms away, over NEAR_RTT's {bound_ms} ms")]
    NoNearFollower { home: SiteId, nearest: SiteId, ms: u16, bound_ms: u16 },
}

/// What `Placement::new` checks a placement against: the install's sites, whether it separates accounts, the joining
/// members' `Rtt` rows, each read from the member on site `.0`, and the near bound by home region (`NEAR_RTT`, or none
/// where only the site table is known, as in `graftyard placement set`, whose rows are site probes, not members).
pub struct PlacementChecks<'a> {
    pub sites: &'a SiteTable,
    pub separate_accounts: bool,
    pub rtt: &'a [(SiteId, Rtt)],
    pub near: &'a [(Region, u16)],
}

impl PlacementChecks<'_> {
    /// Refuses a home whose nearest other voter measured over the near bound for the home's region. A pair with no
    /// row is skipped here; `Placement::new` refuses it as `Unmeasured`.
    pub fn check_near(&self, voters: &[Member], home: SiteId) -> Result<(), PlacementError> {
        let region = self.sites.get(home).ok_or(PlacementError::UnknownSite(home))?.region;
        let Some(&(_, bound_ms)) = self.near.iter().find(|(r, _)| *r == region) else { return Ok(()) };
        let nearest = voters
            .iter()
            .filter(|m| m.site != home)
            .filter_map(|m| self.pair_ms(home, m.site).map(|ms| (m.site, ms)))
            .min_by_key(|&(_, ms)| ms);
        match nearest {
            Some((nearest, ms)) if ms > bound_ms => Err(PlacementError::NoNearFollower { home, nearest, ms, bound_ms }),
            _ => Ok(()),
        }
    }

    fn pair_ms(&self, a: SiteId, b: SiteId) -> Option<u16> {
        self.rtt
            .iter()
            .filter(|(from, r)| (*from == a && r.peer == b) || (*from == b && r.peer == a))
            .map(|(_, r)| r.median_ms)
            .min()
    }
}

/// Built only by `Placement::new` or `Placement::from_record`. Decoding reruns the checks that need no site table
/// (`PlacementRaw`), so a stored or sent placement keeps the shape `new` gave it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PlacementRaw")]
pub struct Placement {
    voters: ArrayVec<Member, 3>,
    learners: ArrayVec<Member, 16>,
    /// Preferred leader site, the owner's home; transfer restores it.
    home: SiteId,
    /// Highest member generation this group has named.
    generation: u32,
}

/// `Placement`'s encoded form, field for field, before its shape is checked.
#[derive(Deserialize)]
struct PlacementRaw {
    voters: ArrayVec<Member, 3>,
    learners: ArrayVec<Member, 16>,
    home: SiteId,
    generation: u32,
}

impl TryFrom<PlacementRaw> for Placement {
    type Error = PlacementError;

    /// The shape checks of `Placement::new` that need no site table or round trips: member kinds, distinct voter
    /// sites, learner slots below `MAX_LEARNERS` and distinct, no object named twice, and a Full home.
    fn try_from(r: PlacementRaw) -> Result<Placement, PlacementError> {
        let PlacementRaw { voters, learners, home, generation } = r;
        if voters.iter().any(|m| m.kind == MemberKind::Learner)
            || learners.iter().any(|m| m.kind != MemberKind::Learner)
        {
            return Err(PlacementError::WrongKind);
        }
        for (i, v) in voters.iter().enumerate() {
            if voters[..i].iter().any(|o| o.site == v.site) {
                return Err(PlacementError::SameSite(v.site));
            }
        }
        for (i, l) in learners.iter().enumerate() {
            if usize::from(l.slot) >= MAX_LEARNERS || learners[..i].iter().any(|o| o.slot == l.slot) {
                return Err(PlacementError::SameSlot(l.slot));
            }
        }
        let all: Vec<&Member> = voters.iter().chain(&learners).collect();
        for (i, a) in all.iter().enumerate() {
            if all[..i].iter().any(|b| b.site == a.site && b.do_name == a.do_name) {
                return Err(PlacementError::SameObject(a.site, a.do_name.clone()));
            }
        }
        let p = Self::with_home(voters, learners, home)?;
        Ok(Placement { generation: p.generation.max(generation), ..p })
    }
}

impl Placement {
    /// Refuses two voters in one region or one site, a voter pair under MIN_PAIR_RTT or unmeasured, fewer than two
    /// Full voters, when the install separates accounts two voters in one account, and a home with no other voter
    /// within `checks.near` (`NoNearFollower`).
    pub fn new(
        voters: ArrayVec<Member, 3>,
        learners: ArrayVec<Member, 16>,
        home: SiteId,
        checks: &PlacementChecks,
    ) -> Result<Placement, PlacementError> {
        if voters.iter().any(|m| m.kind == MemberKind::Learner)
            || learners.iter().any(|m| m.kind != MemberKind::Learner)
        {
            return Err(PlacementError::WrongKind);
        }
        if voters.iter().filter(|m| m.kind == MemberKind::Full).count() < 2 {
            return Err(PlacementError::TooFewFull);
        }
        for (i, a) in voters.iter().enumerate() {
            let sa = checks.sites.get(a.site).ok_or(PlacementError::UnknownSite(a.site))?;
            for b in &voters[i + 1..] {
                let sb = checks.sites.get(b.site).ok_or(PlacementError::UnknownSite(b.site))?;
                if a.site == b.site {
                    return Err(PlacementError::SameSite(a.site));
                }
                if sa.region == sb.region {
                    return Err(PlacementError::SameRegion(a.site, b.site));
                }
                if checks.separate_accounts && sa.account == sb.account {
                    return Err(PlacementError::SameAccount(a.site, b.site));
                }
                match checks.pair_ms(a.site, b.site) {
                    None => return Err(PlacementError::Unmeasured(a.site, b.site)),
                    Some(ms) if u128::from(ms) < MIN_PAIR_RTT.as_millis() => {
                        return Err(PlacementError::TooClose(a.site, b.site, ms));
                    }
                    Some(_) => {}
                }
            }
        }
        for (i, l) in learners.iter().enumerate() {
            checks.sites.get(l.site).ok_or(PlacementError::UnknownSite(l.site))?;
            if usize::from(l.slot) >= MAX_LEARNERS || learners[..i].iter().any(|o| o.slot == l.slot) {
                return Err(PlacementError::SameSlot(l.slot));
            }
        }
        // Members on one site share its member class, so two of them with one name would be one object.
        let all: Vec<&Member> = voters.iter().chain(&learners).collect();
        for (i, a) in all.iter().enumerate() {
            if all[..i].iter().any(|b| b.site == a.site && b.do_name == a.do_name) {
                return Err(PlacementError::SameObject(a.site, a.do_name.clone()));
            }
        }
        let p = Self::with_home(voters, learners, home)?;
        checks.check_near(&p.voters, home)?;
        Ok(p)
    }

    /// A later placement of this group: `Placement::new`'s checks, keeping this placement's `generation` when the new
    /// members' highest is lower, as a decoded placement keeps its stored one. A config that drops every learner would
    /// otherwise fall back to the voters' generation, and the next `/learners` would name a dropped learner's object
    /// again (`decisions/OPEN-QUESTIONS.md`, R28), against `next_generation`'s promise.
    pub fn next(
        &self,
        voters: ArrayVec<Member, 3>,
        learners: ArrayVec<Member, 16>,
        home: SiteId,
        checks: &PlacementChecks,
    ) -> Result<Placement, PlacementError> {
        let p = Placement::new(voters, learners, home, checks)?;
        Ok(Placement { generation: p.generation.max(self.generation), ..p })
    }

    /// The one-voter `Solo` placement: one Full member on a known site. It needs the install's signed `evaluation`
    /// flag (`Genesis.evaluation`), which the caller reads from the `Release` view and passes here.
    pub fn solo(voter: Member, evaluation: bool, checks: &PlacementChecks) -> Result<Placement, PlacementError> {
        if !evaluation {
            return Err(PlacementError::SoloNeedsEvaluation);
        }
        if voter.kind != MemberKind::Full {
            return Err(PlacementError::WrongKind);
        }
        checks.sites.get(voter.site).ok_or(PlacementError::UnknownSite(voter.site))?;
        let home = voter.site;
        Self::with_home(std::iter::once(voter).collect(), ArrayVec::new(), home)
    }

    /// A group's first placement, from its `PlacementRecord` and nothing else. The record's source (the `Names` leader
    /// or the signed genesis) already ran `Placement::new`'s checks when it committed the record.
    pub fn from_record(chain: ChainId, record: &PlacementRecord) -> Result<Placement, PlacementError> {
        let want = record.name.kinds().len();
        if record.sites.len() != want {
            return Err(PlacementError::SiteCount { name: record.name, want, got: record.sites.len() });
        }
        for (i, s) in record.sites.iter().enumerate() {
            if record.sites[i + 1..].contains(s) {
                return Err(PlacementError::SameSite(*s));
            }
        }
        // A Solo record's signed evaluation flag is checked where the record is written (`placement set`, genesis).
        let voters = record.bootstrap_members(chain).into_iter().collect();
        Self::with_home(voters, ArrayVec::new(), record.home)
    }

    fn with_home(
        voters: ArrayVec<Member, 3>,
        learners: ArrayVec<Member, 16>,
        home: SiteId,
    ) -> Result<Placement, PlacementError> {
        if !voters.iter().any(|m| m.site == home && m.kind == MemberKind::Full) {
            return Err(PlacementError::BadHome(home));
        }
        let generation = voters.iter().chain(&learners).map(|m| m.generation).max().unwrap_or(0);
        Ok(Placement { voters, learners, home, generation })
    }

    /// This placement with `learners` in place of its own, under the same shape checks a decoded placement gets.
    /// Learners are per site and slot, not per voter, so a config change that replaces, swaps, or rehomes a voter
    /// keeps the committed learners through this.
    pub fn with_learners(&self, learners: &[Member]) -> Result<Placement, PlacementError> {
        Placement::try_from(PlacementRaw {
            voters: self.voters.clone(),
            learners: learners.iter().cloned().collect(),
            home: self.home,
            generation: self.generation,
        })
    }

    pub fn voters(&self) -> &[Member] {
        &self.voters
    }
    pub fn learners(&self) -> &[Member] {
        &self.learners
    }
    pub fn home(&self) -> SiteId {
        self.home
    }
    pub fn generation(&self) -> u32 {
        self.generation
    }
    /// The generation a member added by a retry, a replacement, or a move takes, so it never wakes a removed
    /// member's object.
    pub fn next_generation(&self) -> u32 {
        self.generation + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{DbId, RepoId};
    use crate::site::{Region, Site, SiteLink};

    fn site(id: u8, region: Region, account: &str) -> Site {
        Site {
            id: SiteId(id),
            script: format!("graft-site-{id}"),
            account: account.into(),
            region,
            jurisdiction: None,
            bucket: format!("graft-packs-{id}"),
            release: None,
            link: SiteLink::Binding { member_class: "Member".into() },
            spare: false,
        }
    }

    fn table() -> SiteTable {
        SiteTable(vec![
            site(0, Region::Enam, "x"),
            site(1, Region::Weur, "x"),
            site(2, Region::Apac, "x"),
            site(3, Region::Enam, "y"),
        ])
    }

    const REPO: ChainId = ChainId::Repo(RepoId(DbId(42)));

    fn rtt(pairs: &[(u8, u8, u16)]) -> Vec<(SiteId, Rtt)> {
        pairs.iter().map(|&(a, b, ms)| (SiteId(a), Rtt { peer: SiteId(b), median_ms: ms, at: Timestamp(0) })).collect()
    }

    fn voters(sites: &[(u8, MemberKind)]) -> ArrayVec<Member, 3> {
        sites.iter().enumerate().map(|(i, &(s, k))| Member::new(REPO, SiteId(s), k, i as u8, 1)).collect()
    }

    fn new(v: &[(u8, MemberKind)], rtt_rows: &[(SiteId, Rtt)], separate: bool) -> Result<Placement, PlacementError> {
        let t = table();
        let checks = PlacementChecks { sites: &t, separate_accounts: separate, rtt: rtt_rows, near: &[] };
        Placement::new(voters(v), ArrayVec::new(), SiteId(v[0].0), &checks)
    }

    use MemberKind::{Full, Witness};

    #[test]
    fn member_names_separate_kind_slot_and_generation() {
        assert_eq!(&*Member::new(REPO, SiteId(1), Full, 1, 1).do_name, "repo:42#1#f1");
        assert_eq!(&*Member::new(REPO, SiteId(1), MemberKind::Learner, 1, 1).do_name, "repo:42#1#l1");
        assert_eq!(&*Member::new(ChainId::Ids, SiteId(2), Witness, 2, 12).do_name, "ids#12#w2");
    }

    #[test]
    fn new_accepts_tri_at_the_rtt_boundary_and_refuses_just_under_it() {
        let ok = rtt(&[(0, 1, 30), (0, 2, 180), (1, 2, 200)]);
        assert!(new(&[(0, Full), (1, Full), (2, Full)], &ok, false).is_ok());
        // The row may come from either side of the pair; the lower reading counts.
        let low = rtt(&[(0, 1, 80), (1, 0, 29), (0, 2, 180), (2, 1, 200)]);
        assert_eq!(
            new(&[(0, Full), (1, Full), (2, Full)], &low, false),
            Err(PlacementError::TooClose(SiteId(0), SiteId(1), 29))
        );
        let missing = rtt(&[(0, 1, 80), (0, 2, 180)]);
        assert_eq!(
            new(&[(0, Full), (1, Full), (2, Full)], &missing, false),
            Err(PlacementError::Unmeasured(SiteId(1), SiteId(2)))
        );
    }

    /// The near bound is on the home's nearest other voter, by the home's region: the far voter may be over it, the
    /// bound itself passes and one over it does not, an apac home takes its own bound, a row from either side counts,
    /// and the error names the nearest voter and its round trip.
    #[test]
    fn new_refuses_a_home_with_no_voter_within_near_rtt() {
        let t = table();
        let tri = |rows: &[(u8, u8, u16)], home: u8| {
            let r = rtt(rows);
            let checks = PlacementChecks { sites: &t, separate_accounts: false, rtt: &r, near: NEAR_RTT };
            Placement::new(voters(&[(0, Full), (1, Full), (2, Full)]), ArrayVec::new(), SiteId(home), &checks)
        };
        assert!(tri(&[(0, 1, 100), (0, 2, 240), (1, 2, 260)], 0).is_ok(), "the far voter is not bounded");
        assert_eq!(
            tri(&[(0, 1, 101), (0, 2, 240), (1, 2, 260)], 0),
            Err(PlacementError::NoNearFollower { home: SiteId(0), nearest: SiteId(1), ms: 101, bound_ms: 100 })
        );
        // The nearer voter decides, whichever site it is, and the lower of the two sides' readings counts.
        assert!(tri(&[(0, 1, 150), (2, 0, 95), (1, 2, 260)], 0).is_ok());
        assert!(tri(&[(0, 1, 140), (1, 0, 99), (0, 2, 240), (1, 2, 260)], 0).is_ok());
        // A weur home is bounded at 100 too; an apac home at 198, so 150 passes there and not on enam.
        assert!(tri(&[(0, 1, 120), (1, 2, 150), (0, 2, 150)], 2).is_ok());
        assert_eq!(
            tri(&[(0, 1, 120), (1, 2, 240), (0, 2, 199)], 2),
            Err(PlacementError::NoNearFollower { home: SiteId(2), nearest: SiteId(0), ms: 199, bound_ms: 198 })
        );
        assert!(matches!(tri(&[(0, 1, 120), (1, 2, 150), (0, 2, 150)], 1), Err(PlacementError::NoNearFollower { .. })));
        // Without a bound (`graftyard placement set`, whose rows are site probes) the same set passes.
        let r = rtt(&[(0, 1, 140), (0, 2, 240), (1, 2, 260)]);
        let checks = PlacementChecks { sites: &t, separate_accounts: false, rtt: &r, near: &[] };
        assert!(
            Placement::new(voters(&[(0, Full), (1, Full), (2, Full)]), ArrayVec::new(), SiteId(0), &checks).is_ok()
        );
    }

    /// `graft-m2b`'s `repo:131277`: all 8 tries over enam's 100 ms. The create keeps the nearest try, not the first
    /// or the last, and keeps the member it started with when no try beat it.
    #[test]
    fn nearest_try_keeps_the_best_when_every_try_is_over_the_bound() {
        let tries = [114, 110, 108, 110, 110, 110, 111, 111];
        assert!(tries.iter().all(|ms| *ms > 100));
        assert_eq!(nearest_try(123, &tries), Some(2));
        assert_eq!(nearest_try(108, &tries), None, "a tie keeps the current member");
        assert_eq!(nearest_try(105, &tries), None);
        assert_eq!(nearest_try(130, &[120, 109, 109]), Some(1), "a tie between tries keeps the earlier");
        assert_eq!(nearest_try(130, &[]), None);
    }

    #[test]
    fn new_refuses_shared_region_site_and_account() {
        // Sites 0 and 3 are both enam, though far apart by the (bogus) reading: region wins.
        let r = rtt(&[(0, 3, 90), (0, 1, 80), (1, 3, 80)]);
        assert_eq!(
            new(&[(0, Full), (1, Full), (3, Full)], &r, false),
            Err(PlacementError::SameRegion(SiteId(0), SiteId(3)))
        );
        assert_eq!(new(&[(0, Full), (0, Full), (1, Full)], &r, false), Err(PlacementError::SameSite(SiteId(0))));
        let r = rtt(&[(0, 1, 80), (0, 2, 180), (1, 2, 200)]);
        assert_eq!(
            new(&[(0, Full), (1, Full), (2, Full)], &r, true),
            Err(PlacementError::SameAccount(SiteId(0), SiteId(1)))
        );
    }

    #[test]
    fn new_needs_two_full_voters_and_a_full_home() {
        let r = rtt(&[(0, 1, 80), (0, 2, 180), (1, 2, 200)]);
        assert!(new(&[(0, Full), (1, Full), (2, Witness)], &r, false).is_ok());
        assert_eq!(new(&[(0, Full), (1, Witness), (2, Witness)], &r, false), Err(PlacementError::TooFewFull));
        assert_eq!(new(&[(0, Full)], &r, false), Err(PlacementError::TooFewFull));
        assert_eq!(new(&[(2, Witness), (0, Full), (1, Full)], &r, false), Err(PlacementError::BadHome(SiteId(2))));
    }

    fn record(name: PlacementName, sites: &[u8], home: u8, generation: u32) -> PlacementRecord {
        PlacementRecord {
            name,
            sites: sites.iter().map(|&s| SiteId(s)).collect(),
            home: SiteId(home),
            generation,
            moving_from: None,
            at: Timestamp(1),
        }
    }

    #[test]
    fn from_record_builds_the_bootstrap_voters_and_checks_shape_only() {
        let r = record(PlacementName::Us2w, &[3, 4, 1], 4, 7);
        let p = Placement::from_record(REPO, &r).unwrap();
        let names: Vec<&str> = p.voters().iter().map(|m| &*m.do_name).collect();
        assert_eq!(names, ["repo:42#7#f0", "repo:42#7#f1", "repo:42#7#w2"]);
        assert_eq!((p.home(), p.generation(), p.next_generation()), (SiteId(4), 7, 8));
        assert_eq!(
            Placement::from_record(REPO, &record(PlacementName::Tri, &[0, 1], 0, 1)),
            Err(PlacementError::SiteCount { name: PlacementName::Tri, want: 3, got: 2 })
        );
        assert_eq!(
            Placement::from_record(REPO, &record(PlacementName::Tri, &[0, 1, 0], 0, 1)),
            Err(PlacementError::SameSite(SiteId(0)))
        );
        // The witness slot cannot be home.
        assert_eq!(
            Placement::from_record(REPO, &record(PlacementName::Eu2w, &[1, 5, 0], 0, 1)),
            Err(PlacementError::BadHome(SiteId(0)))
        );
        assert!(Placement::from_record(REPO, &record(PlacementName::Solo, &[0], 0, 1)).is_ok());
    }

    fn learners(at: &[(u8, u8)]) -> ArrayVec<Member, 16> {
        at.iter().map(|&(s, slot)| Member::new(REPO, SiteId(s), MemberKind::Learner, slot, 1)).collect()
    }

    /// BF-28's naming half: a learner on its voter's site and two learners on one site are distinct objects with
    /// distinct addresses, and a placement that would name one object twice is refused.
    #[test]
    fn learners_beside_a_voter_and_on_one_site_are_distinct_objects() {
        let t = table();
        let r = rtt(&[(0, 1, 80), (0, 2, 180), (1, 2, 200)]);
        let checks = PlacementChecks { sites: &t, separate_accounts: false, rtt: &r, near: &[] };
        let v = voters(&[(0, Full), (1, Full), (2, Full)]);
        let p = Placement::new(v.clone(), learners(&[(0, 0), (1, 1), (1, 2)]), SiteId(0), &checks).unwrap();
        let all: Vec<&Member> = p.voters().iter().chain(p.learners()).collect();
        let names: std::collections::BTreeSet<(SiteId, &str)> = all.iter().map(|m| (m.site, &*m.do_name)).collect();
        let addrs: std::collections::BTreeSet<SiteId> = all.iter().map(|m| m.addr()).collect();
        assert_eq!((names.len(), addrs.len()), (6, 6), "{all:?}");
        assert_eq!(&*p.learners()[0].do_name, "repo:42#1#l0");
        assert_eq!(p.learners()[0].addr(), learner_addr(0));
        assert_eq!(learner_slot(p.learners()[2].addr()), Some(2));
        assert_eq!(learner_slot(SiteId(2)), None);
        assert_eq!(
            Placement::new(v.clone(), learners(&[(1, 1), (2, 1)]), SiteId(0), &checks),
            Err(PlacementError::SameSlot(1))
        );
        assert_eq!(
            Placement::new(v, learners(&[(1, MAX_LEARNERS as u8)]), SiteId(0), &checks),
            Err(PlacementError::SameSlot(MAX_LEARNERS as u8))
        );
    }

    /// R28: a config that drops every learner keeps the group's generation, so a learner added after it takes a name
    /// above every dropped learner's, never a dropped learner's object again.
    #[test]
    fn a_learner_added_after_every_learner_was_dropped_takes_a_new_generation() {
        let t = table();
        let r = rtt(&[(0, 1, 80), (0, 2, 180), (1, 2, 200)]);
        let checks = PlacementChecks { sites: &t, separate_accounts: false, rtt: &r, near: &[] };
        let v = voters(&[(0, Full), (1, Full), (2, Full)]);
        let p0 = Placement::new(v.clone(), ArrayVec::new(), SiteId(0), &checks).unwrap();
        let first = Member::new(REPO, SiteId(1), MemberKind::Learner, 0, p0.next_generation());
        let with = p0.next(v.clone(), [first.clone()].into_iter().collect(), SiteId(0), &checks).unwrap();
        let dropped = with.next(v.clone(), ArrayVec::new(), SiteId(0), &checks).unwrap();
        assert_eq!(dropped.generation(), first.generation, "the dropped learner's generation is kept");
        let again = Member::new(REPO, SiteId(1), MemberKind::Learner, 0, dropped.next_generation());
        assert!(again.generation > first.generation);
        assert_ne!(again.do_name, first.do_name, "{} names the dropped learner's object", again.do_name);
        // `new` alone still takes its members' highest: the floor is the caller's current placement.
        assert_eq!(Placement::new(v, ArrayVec::new(), SiteId(0), &checks).unwrap().generation(), 1);
    }

    /// A placement decodes to itself from the same bytes as before, and a raw one `new` would refuse does not decode.
    #[test]
    fn decoding_a_placement_reruns_its_shape_checks() {
        let t = table();
        let r = rtt(&[(0, 1, 80), (0, 2, 180), (1, 2, 200)]);
        let checks = PlacementChecks { sites: &t, separate_accounts: false, rtt: &r, near: &[] };
        let v = voters(&[(0, Full), (1, Full), (2, Witness)]);
        let p = Placement::new(v.clone(), learners(&[(1, 0), (2, 3)]), SiteId(1), &checks).unwrap();

        let bytes = postcard::to_allocvec(&p).unwrap();
        // The encoding is the plain field sequence, as the derive wrote it before decoding was checked.
        let fields = (p.voters(), p.learners(), p.home(), p.generation());
        assert_eq!(bytes, postcard::to_allocvec(&fields).unwrap());
        assert_eq!(postcard::from_bytes::<Placement>(&bytes).unwrap(), p);
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Placement>(&json).unwrap(), p);
        let solo = Placement::from_record(REPO, &record(PlacementName::Solo, &[0], 0, 1)).unwrap();
        assert_eq!(serde_json::from_str::<Placement>(&serde_json::to_string(&solo).unwrap()).unwrap(), solo);

        let bad = |voters: &[Member], learners: &[Member], home: u8| {
            let raw = (voters, learners, SiteId(home), 1u32);
            postcard::from_bytes::<Placement>(&postcard::to_allocvec(&raw).unwrap()).is_err()
        };
        assert!(bad(&[], &[], 0), "no voters");
        assert!(bad(&v, &learners(&[(1, MAX_LEARNERS as u8)]), 0), "a learner slot past MAX_LEARNERS");
        assert!(bad(&v, &learners(&[(1, 2), (2, 2)]), 0), "two learners in one slot");
        assert!(bad(&v, &[], 2), "a Witness home");
        assert!(bad(&v, &[v[0].clone()], 0), "a voter among the learners");
        assert!(bad(&voters(&[(0, Full), (0, Full)]), &[], 0), "one site twice");
        let json = r#"{"voters":[],"learners":[],"home":0,"generation":1}"#;
        assert!(serde_json::from_str::<Placement>(json).is_err());
    }

    fn load(r: &[(Region, u32)]) -> GroupLoad {
        GroupLoad { reads: r.iter().copied().collect() }
    }

    #[test]
    fn place_learners_adds_none_below_learner_at_and_spreads_by_rate_up_to_max() {
        use Region::{Apac, Enam, Weur};
        let tri = [Enam, Weur, Apac];
        let place = |r: &[(Region, u32)]| place_learners(&load(r), &tri).unwrap();
        assert!(place(&[(Enam, 300), (Weur, 199)]).is_empty());
        assert_eq!(place(&[(Enam, 300), (Weur, 200)]).as_slice(), [Enam, Weur]);
        // 2,500/s in apac needs three, 1,200/s in weur two, 100/s in enam one: busiest first, one round at a time.
        let got = place(&[(Enam, 100), (Weur, 1_200), (Apac, 2_500)]);
        assert_eq!(got.as_slice(), [Apac, Weur, Enam, Apac, Weur, Apac]);
        // B0-18's 16,000 reads/s: capped at MAX_LEARNERS.
        let got = place(&[(Enam, 6_000), (Weur, 5_000), (Apac, 9_000)]);
        assert_eq!(got.len(), MAX_LEARNERS);
        assert_eq!(got.iter().filter(|r| **r == Apac).count(), 6);
    }

    /// F289: on graft-m2b (sites in enam, weur and apac) BF-84's 672 req/s came from `wnam`, `place_learners` chose
    /// `wnam`, and the leader, finding no site there, placed nothing and said nothing. Every region it answers now has
    /// a site: reads from a region with none count toward a site on their continent, summed with that site's own, and
    /// reads with no site on their continent at all are an error the caller reports.
    #[test]
    fn place_learners_chooses_only_regions_the_install_has_a_site_in() {
        use Region::{Apac, Eeur, Enam, Oc, Weur, Wnam};
        let tri = [Enam, Weur, Apac];
        // BF-84's load: a learner in enam, not in wnam.
        assert_eq!(place_learners(&load(&[(Wnam, 672)]), &tri).unwrap().as_slice(), [Enam]);
        // wnam's 900 and enam's 300 are one site's 1,200: two learners there, ahead of weur's 1,000.
        let got = place_learners(&load(&[(Wnam, 900), (Enam, 300), (Weur, 1_000)]), &tri).unwrap();
        assert_eq!(got.as_slice(), [Enam, Weur, Enam]);
        // eeur's reads go to weur and oc's to apac; a region with its own site keeps its reads.
        let got = place_learners(&load(&[(Eeur, 600), (Oc, 1_500)]), &tri).unwrap();
        assert_eq!(got.as_slice(), [Apac, Weur, Apac]);
        assert_eq!(place_learners(&load(&[(Wnam, 700)]), &[Wnam, Enam]).unwrap().as_slice(), [Wnam]);
        // An install with sites in one continent only: reads from another are no learner, and the error says why.
        let eu = [Weur, Eeur];
        let e = place_learners(&load(&[(Wnam, 400), (Apac, 300)]), &eu).unwrap_err();
        assert_eq!(e, NoLearnerSite { rate: 700, regions: vec![Wnam, Apac] });
        // Part of the reads has a site on its continent: placed from that part alone, with no error.
        assert_eq!(place_learners(&load(&[(Wnam, 400), (Eeur, 300)]), &eu).unwrap().as_slice(), [Eeur]);
        // Under LEARNER_AT nothing is placed and nothing is wrong, wherever the reads come from.
        assert!(place_learners(&load(&[(Wnam, 499)]), &eu).unwrap().is_empty());
        // The nearest site on the continent is the first by region order, so every run answers the same.
        assert_eq!(learner_region(Wnam, &[Apac, Enam]), Some(Enam));
        assert_eq!(learner_region(Oc, &tri), Some(Apac));
        assert_eq!(learner_region(Wnam, &[Weur, Apac]), None);
    }

    #[test]
    fn lookup_order_walks_moving_from() {
        let mut new_rec = record(PlacementName::Tri, &[0, 1, 2], 0, 3);
        let mut old = record(PlacementName::Na3, &[0, 5, 1], 0, 2);
        old.moving_from = Some(Box::new(record(PlacementName::Tri, &[0, 1, 2], 0, 1)));
        new_rec.moving_from = Some(Box::new(old));
        let gens: Vec<u32> = new_rec.lookup_order().map(|r| r.generation).collect();
        assert_eq!(gens, [3, 2, 1]);
    }
}
