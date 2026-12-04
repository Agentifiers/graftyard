//! A group's move to another placement record, one voter site per config change (`design/SHARED.md`, "Multi-chain
//! operations", Transfer; `decisions/DECISIONS.md`, "A transfer's own `Settings` command, and the move between
//! placements pending").
//!
//! `Member::reconfigure` refuses a config that adds or drops more than one voter site, counting the voters of both
//! halves of a `Joint` (`NotOneChange`), so a `Joint` of two placements that differ by two or three sites cannot be
//! expressed [measured: `Joint { old: [0, 1, 2], new: [0, 3, 4] }` is refused, `Joint { old: [0, 1, 2], new:
//! [0, 1, 3] }` commits]. A move therefore swaps one site at a time: `Joint { old, new }` where `new` is `old` with one
//! member replaced by a new member on the target site (adding one voter site), then `Normal(new)` (dropping one).
//! Under the `Joint`, commits and leases need a majority of both halves, which share every site but two.
//!
//! The leader's site never leaves while it leads: leadership first goes to a voter the target keeps, and when the
//! target keeps none of the current sites, to the first new site while the `Joint` holds it. The last steps make
//! the target's home the config's home and move leadership there.
//!
//! `next_step` is pure: the committed config, the leader's site, and the target record. The caller performs the step,
//! waits for its config to commit, and asks again; a step lost with its leader is planned again from the config the
//! next leader holds.

use std::time::Duration;

use graftyard_raft::GroupConfig;
use graftyard_types::{PlacementRecord, SiteId, Timestamp};

/// What the group's leader does next to reach `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveStep {
    /// Move leadership to `to`, a voter that stays, before the leader's site leaves.
    Transfer { to: SiteId },
    /// Join a new member on `add`, in the slot and kind of the member on `drop` at the next generation, then commit
    /// `Joint { old, new }` with `new` naming it in place of `drop`.
    Swap { add: SiteId, drop: SiteId },
    /// Commit `Normal(new)`: the `Joint`'s old half's extra site leaves.
    Leave,
    /// The voters are the target's: commit `Normal` with the target's home.
    Home { home: SiteId },
    /// The config is a `Degraded` one: a lost member is replaced before the group moves.
    Degraded,
    /// `replace_step` only: commit `Degraded { lost }`, for a lost Full member of a placement with a witness, whose
    /// `Joint` needs both Full members of its old half and never commits without it.
    Degrade { lost: SiteId },
    /// `replace_step` only: under `Degraded { lost }`, join a new member on `add` in the lost member's slot and kind at
    /// the next generation, then commit `Normal` naming it, with the home on `add` if it was on `lost`.
    Restore { add: SiteId },
    /// The config's voters and home are the target's, and the leader is on the home.
    Done,
    /// The config has fewer voters than the target (`LeaveEvaluation`'s `Solo` to `Tri`): join a new member on `add`
    /// (`grow_member`), then commit `Joint { old, new }` with `new` naming it beside every voter of `old`, which adds one
    /// voter site and drops none. `Leave` then commits `Normal(new)`. One site per change, so `Solo` to `Tri` is two.
    Grow { add: SiteId },
    /// The target has fewer voters than the config (`Tri` to `Solo`), or it names a site twice: no sequence of
    /// one-site changes reaches it.
    Unsupported,
}

fn sites(p: &graftyard_types::Placement) -> Vec<SiteId> {
    p.voters().iter().map(|m| m.site).collect()
}

/// The next step from the committed config `cfg`, led from `leader`, towards `to`'s sites and home.
pub fn next_step(cfg: &GroupConfig, leader: SiteId, to: &PlacementRecord) -> MoveStep {
    let target = &to.sites;
    let staying = |vs: &[SiteId]| -> Option<SiteId> {
        let keep: Vec<SiteId> = vs.iter().copied().filter(|s| target.contains(s) && *s != leader).collect();
        keep.iter().copied().find(|s| *s == to.home).or(keep.first().copied())
    };
    let p = match cfg {
        GroupConfig::Degraded { .. } => return MoveStep::Degraded,
        GroupConfig::Joint { new, .. } => {
            let vs = sites(new);
            if !vs.contains(&leader) {
                // The leader's site is the old half's extra one: leadership goes to a voter of the new half first.
                let Some(to) = vs.iter().copied().find(|s| *s == to.home).or(vs.first().copied()) else {
                    return MoveStep::Unsupported;
                };
                return MoveStep::Transfer { to };
            }
            return MoveStep::Leave;
        }
        GroupConfig::Normal(p) => p,
    };
    let vs = sites(p);
    // A group with fewer voters than the target grows first, one site per change, before any swap or transfer: a
    // `Solo` group's one member is its leader, so it has no voter to hand leadership to until it has grown.
    if vs.len() < target.len() {
        return match target.iter().find(|s| !vs.contains(s)) {
            Some(&add) => MoveStep::Grow { add },
            None => MoveStep::Unsupported,
        };
    }
    if vs.len() > target.len() {
        return MoveStep::Unsupported;
    }
    let leaving = |s: SiteId| !target.contains(&s);
    if vs.iter().all(|s| target.contains(s)) && vs.len() == target.len() {
        if p.home() != to.home {
            return MoveStep::Home { home: to.home };
        }
        if leader != to.home {
            return MoveStep::Transfer { to: to.home };
        }
        return MoveStep::Done;
    }
    // Leadership leaves a site the target drops before any swap, when a voter that stays can take it.
    if leaving(leader)
        && let Some(stay) = staying(&vs)
    {
        return MoveStep::Transfer { to: stay };
    }
    let Some(&add) = target.iter().find(|s| !vs.contains(s)) else { return MoveStep::Unsupported };
    // A site that leaves, not the leader's while another can go first.
    let Some(&drop) = vs.iter().filter(|s| leaving(**s)).min_by_key(|s| **s == leader) else {
        return MoveStep::Unsupported;
    };
    MoveStep::Swap { add, drop }
}

/// The next step of `ReplaceMember { lost, spare }` for one group (`design/DESIGN.md`, "Install operations", Site
/// loss): its committed voters with `lost`'s member on `spare`, and the home on `spare` if it was on `lost`. A Tri group
/// goes through `next_step`'s one-site `Joint`, which commits on the two survivors. A lost Full member of a `*2w`
/// group goes out by `Degrade` and comes back on `spare` by `Restore`, one content copy in between. A lost witness
/// takes the `Joint`, whose halves need only the Full members. `Done` once the leader is on the target's home.
pub fn replace_step(cfg: &GroupConfig, leader: SiteId, lost: SiteId, spare: SiteId) -> MoveStep {
    match cfg {
        GroupConfig::Degraded { lost: l, .. } if *l == lost => return MoveStep::Restore { add: spare },
        GroupConfig::Degraded { .. } => return MoveStep::Degraded,
        GroupConfig::Normal(p)
            if p.voters().iter().any(|m| m.site == lost && m.kind == graftyard_types::MemberKind::Full)
                && p.voters().iter().any(|m| m.kind == graftyard_types::MemberKind::Witness) =>
        {
            return MoveStep::Degrade { lost };
        }
        _ => {}
    }
    next_step(cfg, leader, &replace_target(cfg, lost, spare))
}

/// The record `replace_step` moves a group to: its committed voters (a `Joint`'s old half) with `lost`'s site
/// swapped for `spare`, and the home on `spare` if it was on `lost`, at the next generation.
pub fn replace_target(cfg: &GroupConfig, lost: SiteId, spare: SiteId) -> PlacementRecord {
    let base = match cfg {
        GroupConfig::Normal(p) | GroupConfig::Degraded { placement: p, .. } => p,
        GroupConfig::Joint { old, .. } => old,
    };
    let swap = |s: SiteId| if s == lost { spare } else { s };
    PlacementRecord {
        name: graftyard_types::PlacementName::Tri,
        sites: base.voters().iter().map(|m| swap(m.site)).collect(),
        home: swap(base.home()),
        generation: base.next_generation(),
        moving_from: None,
        at: Timestamp(0),
    }
}

/// One `/move` ask of a `ReplaceMember` or `RestorePlacement` group instance (`workers/workflows`), moving `cfg`'s
/// member on `from` to `to`. Before the instance took any step (`started` false) a group whose committed config holds
/// no voter on `from` is `Done` at once: the coordinator asks every chain on the surviving registries, most of which
/// never had one, and `next_step`'s identity target would move such a group's leader to its home. Once started, a
/// group that dropped `from` at `Leave` still takes its `Home` and `Transfer`. `dead` (a `ReplaceMember`) plans by
/// `replace_step`, which takes a `*2w` group's lost Full member out by `Degraded`; a restore's `from` is a live spare,
/// so both Full members answer and every group moves by one-site `Joint`.
pub fn replace_plan(
    cfg: &GroupConfig,
    leader: SiteId,
    from: SiteId,
    to: SiteId,
    started: bool,
    dead: bool,
) -> MoveStep {
    if !started && !holds(cfg, from) {
        return MoveStep::Done;
    }
    match cfg {
        _ if dead => replace_step(cfg, leader, from, to),
        GroupConfig::Degraded { .. } => MoveStep::Degraded,
        _ => next_step(cfg, leader, &replace_target(cfg, from, to)),
    }
}

/// Whether `cfg` still holds a voter on `site`, in either half of a `Joint` or as a `Degraded` config's lost member:
/// the groups `ReplaceMember` moves, from `graftyard_types::replace_candidates`. Learners there drop out instead.
pub fn holds(cfg: &GroupConfig, site: SiteId) -> bool {
    let on = |p: &graftyard_types::Placement| p.voters().iter().any(|m| m.site == site);
    match cfg {
        GroupConfig::Normal(p) | GroupConfig::Degraded { placement: p, .. } => on(p),
        GroupConfig::Joint { old, new } => on(old) || on(new),
    }
}

/// F252: what a voter does to the `MemberRegistry` once the committed config it applied moved from `prev` to `cfg`
/// (`design/DESIGN.md`, Shape, the registry paragraph: a voter writes its row "on each config change").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowSync {
    /// This voter's own row, on its own site, naming every site `cfg` holds a voter on. `None` unless `me` is a live
    /// voter of `cfg`'s newest half: not yet added, removed, only in a `Joint`'s old half, or a `Degraded` config's lost
    /// member. A member a `Swap` drops may apply that `Joint` again after a reset, and its write would put back the row
    /// the other voters deleted.
    pub put: Option<graftyard_types::RegistryRow>,
    /// The rows of the voters `prev` names and `cfg` does not, each on its own site, deleted only while they still
    /// name that member. Every voter that applies the change sends these, so the row of a member a `Swap` or a
    /// `Restore` dropped goes even though that member never applies the config that drops it.
    pub delete: Vec<(SiteId, Box<str>)>,
}

/// The voters of `cfg`, newest half first: a `Joint`'s new half, then the old half's.
fn all_voters(cfg: &GroupConfig) -> Vec<&graftyard_types::Member> {
    fn by_slot(p: &graftyard_types::Placement) -> Vec<&graftyard_types::Member> {
        let mut v: Vec<&graftyard_types::Member> = p.voters().iter().collect();
        v.sort_by_key(|m| m.slot);
        v
    }
    match cfg {
        GroupConfig::Normal(p) | GroupConfig::Degraded { placement: p, .. } => by_slot(p),
        GroupConfig::Joint { old, new } => by_slot(new).into_iter().chain(by_slot(old)).collect(),
    }
}

/// F252: the registry writes for the voter named `me` of `chain` that applied `cfg` after `prev` (`None` when it never
/// wrote for a config, as before this existed). The row's `sites` are the newest half's voters' sites in slot order,
/// then any site only the old half holds, as a group's first row names its record's sites in slot order: an unmoved
/// group's row is unchanged, `RegistryRow::record` reads a moved one's sites and its first voter's site as the home,
/// and a `/rows?site=` enumeration finds a group on every site it still holds, mid-`Joint` too. Pure: the same `prev`
/// and `cfg` give the same writes, and each write is idempotent at the registry.
pub fn row_sync(prev: Option<&GroupConfig>, cfg: &GroupConfig, chain: graftyard_types::ChainId, me: &str) -> RowSync {
    let now = all_voters(cfg);
    let mut sites: smallvec::SmallVec<[SiteId; 3]> = smallvec::SmallVec::new();
    for m in &now {
        if !sites.contains(&m.site) {
            sites.push(m.site);
        }
    }
    let live = |m: &graftyard_types::Member| match cfg {
        GroupConfig::Normal(_) => true,
        GroupConfig::Degraded { lost, .. } => m.site != *lost,
        GroupConfig::Joint { new, .. } => new.voters().iter().any(|n| n.do_name == m.do_name),
    };
    let put = now.iter().find(|m| &*m.do_name == me && live(m)).map(|m| graftyard_types::RegistryRow {
        chain,
        do_name: m.do_name.clone(),
        generation: m.generation,
        sites,
    });
    let mut delete: Vec<(SiteId, Box<str>)> = Vec::new();
    for m in prev.map(all_voters).unwrap_or_default() {
        if !now.iter().any(|n| n.do_name == m.do_name) && !delete.iter().any(|(_, d)| *d == m.do_name) {
            delete.push((m.site, m.do_name.clone()));
        }
    }
    RowSync { put, delete }
}

/// The member `Grow { add }` joins to `p` for `chain`: the kind the target record gives `add`'s position (Full when
/// it does not name one), in the lowest slot no voter of `p` holds, at `p`'s next generation, so its object is new.
pub fn grow_member(
    p: &graftyard_types::Placement,
    chain: graftyard_types::ChainId,
    add: SiteId,
    to: &PlacementRecord,
) -> graftyard_types::Member {
    let kind = to
        .sites
        .iter()
        .position(|s| *s == add)
        .and_then(|i| to.name.kinds().get(i).copied())
        .unwrap_or(graftyard_types::MemberKind::Full);
    let slot = (0u8..).find(|s| !p.voters().iter().any(|m| m.slot == *s)).expect("a free slot");
    graftyard_types::Member::new(chain, add, kind, slot, p.next_generation())
}

/// The `Joint`'s home after `Swap { add, drop }` on `p`: the home stays unless its site leaves; then the target's home
/// if the new half holds it as a Full voter, else the new member's site, until `Home` moves it.
pub fn swap_home(p: &graftyard_types::Placement, add: SiteId, drop: SiteId, to_home: SiteId) -> SiteId {
    if p.home() != drop {
        return p.home();
    }
    // The new member on `add` takes the kind of the one on `drop`.
    let at = if to_home == add { drop } else { to_home };
    let full =
        to_home != drop && p.voters().iter().any(|m| m.site == at && m.kind == graftyard_types::MemberKind::Full);
    if full { to_home } else { add }
}

/// The site a planned step makes the group's next leader, whose git cache shard the step waits for first (G11):
/// a `Transfer`'s target, or the new home a `Home` or a home-moving `Swap` commits. Once a config naming another home
/// is in the log, the raft core hands leadership to it by itself (`maybe_hand_off`), so the wait comes before that
/// config, not before a `Transfer` the core makes moot (m3fg11: `Home` committed and the leader moved 1.5 s later,
/// with no `Transfer` asked). `None` when the step moves no leader.
pub fn warm_site(cfg: &GroupConfig, leader: SiteId, to: &PlacementRecord, step: MoveStep) -> Option<SiteId> {
    let next = match (step, cfg) {
        (MoveStep::Transfer { to }, _) => to,
        (MoveStep::Home { home }, _) => home,
        (MoveStep::Restore { add }, GroupConfig::Degraded { placement, lost }) if placement.home() == *lost => add,
        (MoveStep::Swap { add, drop }, GroupConfig::Normal(p)) => {
            let home = swap_home(p, add, drop, to.home);
            if home == p.home() {
                return None;
            }
            home
        }
        _ => return None,
    };
    (next != leader).then_some(next)
}

/// How long a repository group's planned move waits for the next leader site's git cache shard to answer its
/// catch-up before it moves leadership anyway [guess]. After B0-31 m3fr7's rehome to apac, that site's shard took
/// 69.0 s to catch up (268 MB in 257 packs), and every MergeQueue merge in that window answered `warming`
/// (`decisions/OPEN-QUESTIONS.md`, G11). Waiting first moves that window ahead of the hand-off, while the old leader
/// still serves. The bound keeps a shard that never warms from stopping the move.
pub const WARM_BEFORE_TRANSFER: Duration = Duration::from_secs(60);

/// One planned transfer's wait for the target shard, per leader isolate: when the first `warming` answer came, and
/// the latest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WarmWait {
    pub since: Timestamp,
    pub last: Timestamp,
}

/// What a planned `Transfer` does after asking the target site's shard to catch up (`transfer_gate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferGate {
    /// The shard is still warming and the wait is under WARM_BEFORE_TRANSFER: answer the step without transferring.
    /// The caller asks again.
    Hold,
    /// The shard answered warm: transfer now.
    Go,
    /// WARM_BEFORE_TRANSFER passed with the shard still warming: transfer cold, and say so.
    GoCold,
}

/// The gate for a planned `Transfer` whose target shard answered `warm`, given this isolate's wait so far. Returns
/// the gate, the wait to keep (`None` once the transfer goes), and the ms waited. A wait whose last ask is older than
/// WARM_BEFORE_TRANSFER belongs to an earlier move that stopped asking, so it starts again: a move resumed hours later
/// does not go cold on its first ask.
pub fn transfer_gate(warm: bool, wait: Option<WarmWait>, now: Timestamp) -> (TransferGate, Option<WarmWait>, u64) {
    let bound = WARM_BEFORE_TRANSFER.as_millis() as u64;
    let wait = wait.filter(|w| now.0.saturating_sub(w.last.0) <= bound);
    let waited = wait.map_or(0, |w| now.0.saturating_sub(w.since.0));
    if warm {
        return (TransferGate::Go, None, waited);
    }
    if waited >= bound {
        // The expired wait is kept, so the next step of the same move (a `Transfer` after a cold `Home` the core did
        // not hand off) goes cold at once instead of waiting a second bound.
        return (TransferGate::GoCold, wait.map(|w| WarmWait { last: now, ..w }), waited);
    }
    let since = wait.map_or(now, |w| w.since);
    (TransferGate::Hold, Some(WarmWait { since, last: now }), waited)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000;

    /// Asks the gate every `every` ms from `t0` with the shard warm from `warm_at` on, until it transfers. Returns
    /// the gate it ended on and when.
    fn run(t0: u64, every: u64, warm_at: Option<u64>) -> (TransferGate, u64) {
        let mut wait = None;
        let mut now = t0;
        // A gate that never lets the transfer go fails here rather than hanging the test.
        for _ in 0..1_000 {
            let warm = warm_at.is_some_and(|w| now >= w);
            let (gate, next, _) = transfer_gate(warm, wait, Timestamp(now));
            if gate != TransferGate::Hold {
                return (gate, now);
            }
            wait = next;
            now += every;
        }
        panic!("the transfer never went: held from {t0} to {now}");
    }

    #[test]
    fn a_transfer_holds_while_the_target_shard_warms_and_goes_once_it_is_warm() {
        // Warm 25 s into the wait, asked every 10 s: holds at 0, 10 and 20 s, goes at 30 s, warm.
        assert_eq!(run(100 * S, 10 * S, Some(125 * S)), (TransferGate::Go, 130 * S));
        // Warm at the first ask: no hold at all.
        assert_eq!(transfer_gate(true, None, Timestamp(5 * S)), (TransferGate::Go, None, 0));
    }

    #[test]
    fn a_shard_that_never_warms_lets_the_transfer_go_cold_at_the_deadline() {
        // Asked every 10 s from 100 s: holds through 150 s (50 s waited), goes cold at 160 s, 60 s waited.
        assert_eq!(run(100 * S, 10 * S, None), (TransferGate::GoCold, 160 * S));
        // One ms short of the bound still holds.
        let w = Some(WarmWait { since: Timestamp(0), last: Timestamp(59 * S) });
        assert_eq!(transfer_gate(false, w, Timestamp(60 * S - 1)).0, TransferGate::Hold);
        let (gate, kept, waited) = transfer_gate(false, w, Timestamp(60 * S));
        assert_eq!((gate, waited), (TransferGate::GoCold, 60 * S));
        // The expired wait is kept: the move's next step to the same site goes cold at once, not after a second bound.
        assert_eq!(transfer_gate(false, kept, Timestamp(63 * S)).0, TransferGate::GoCold);
        // Warm by the deadline: it goes warm, never held.
        assert_eq!(transfer_gate(true, w, Timestamp(60 * S)), (TransferGate::Go, None, 60 * S));
    }

    #[test]
    fn a_wait_left_by_a_move_that_stopped_asking_starts_again() {
        // The last ask was 61 s ago: that move stopped. This ask holds, with a new wait from now.
        let old = Some(WarmWait { since: Timestamp(0), last: Timestamp(10 * S) });
        let (gate, next, waited) = transfer_gate(false, old, Timestamp(71 * S));
        assert_eq!((gate, waited), (TransferGate::Hold, 0));
        assert_eq!(next, Some(WarmWait { since: Timestamp(71 * S), last: Timestamp(71 * S) }));
    }
}
