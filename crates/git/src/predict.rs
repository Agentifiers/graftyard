//! The conflict predictor (`design/AGENT-LAYER.md`, Shape, "Overlaps and prediction"; `build/BUILD-PLAN.md`,
//! AM4-WP1): pure. Which refs a job predicts against, in which order, where it runs, when it pauses, and how the
//! container's answers become `Verdict`s. `crate::host::ShardHost::predict` is the call, and the container's
//! `/predict` (`containers/git/server/predict.go`) runs `git merge-tree` in the queue's order.
//!
//! - **Which refs.** Only the other `PathSet` rows whose paths overlap the job's (`PathGlob` rule, a `truncated`
//!   directory overlapping everything under it): all 124,750 pairs of 500 PRs would be unbounded, and on the linux
//!   replay no pair that shares no path conflicted (`tests/m0/results/m0-wp16.md`, L0-05, 478 of 478).
//! - **Order.** Approved, queued, and human-requested pull requests first; within a class, the refs sharing the most
//!   paths with the head first, then the most recently pushed. Every truth conflict of the replay sat in the first 5
//!   places by shared paths, where recency alone missed 62 of 201 under the landed-tree method.
//! - **Cap.** At most `PREDICT_PAIRS` run. The rest report `Stale` until the next push.
//! - **Pushed against planned.** A ref that overlaps only through `planned` globs (its leases, or the head's) has no
//!   pushed change there for `merge-tree` to see, so it reports `PathOverlap` and takes no slot.
//! - **Where.** On the network's second warm site (`crate::shard::warm_sites`), and nowhere while that site leads the
//!   network's group: a `Solo` install, whose warm sites are one, never predicts (`design/AGENT-LAYER.md`,
//!   "Deployment modes"). Every pair of a paused job is `Stale`.

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use graftyard_identity::glob::glob_overlap;
use graftyard_types::{NetworkId, PlacementRecord, SiteId};

use crate::agent::PathSet;
use crate::issues::IssueNumber;
use crate::refs::{ObjectId, RefName};

/// At most this many `merge-tree` pairs a job.
pub const PREDICT_PAIRS: usize = 8;
/// The predictor's share of its shard's vCPU, compiled: the container runs at most `floor(PREDICT_CPU x vCPU)`
/// predictor `merge-tree`s at once, at least one.
pub const PREDICT_CPU: f32 = 0.5;
/// A pair still waiting for a slot this long after its job reached the container reports `Stale` (the L0-05 target).
pub const PREDICT_WAIT_MS: u64 = 30_000;
/// The files a `Conflict` names at most.
pub const CONFLICT_FILES: usize = 8;

/// One pair's verdict, or a job's worst. The feed's `verdict` event and `InsightVerdict` carry it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Clean,
    PathOverlap,
    Conflict { files: SmallVec<[Box<str>; 8]> },
    Stale,
}

impl Verdict {
    /// The API's name: `clean`, `path_overlap`, `conflict`, `stale`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Clean => "clean",
            Verdict::PathOverlap => "path_overlap",
            Verdict::Conflict { .. } => "conflict",
            Verdict::Stale => "stale",
        }
    }

    /// Worse first: `Conflict`, `PathOverlap`, `Stale`, `Clean`, the feed's order (`tests/am1/results/am1-wp4.md`).
    fn rank(&self) -> u8 {
        match self {
            Verdict::Conflict { .. } => 3,
            Verdict::PathOverlap => 2,
            Verdict::Stale => 1,
            Verdict::Clean => 0,
        }
    }

    /// The worst of `vs`, `Clean` for none. Of two conflicts, the first.
    pub fn worst<'a>(vs: impl IntoIterator<Item = &'a Verdict>) -> Verdict {
        vs.into_iter().fold(Verdict::Clean, |w, v| if v.rank() > w.rank() { v.clone() } else { w })
    }

    /// The container's answer for one pair (`clean`, `conflict` with its files, `stale`); anything else is `Stale`.
    pub fn from_container(verdict: &str, files: &[String]) -> Verdict {
        match verdict {
            "clean" => Verdict::Clean,
            "conflict" => {
                Verdict::Conflict { files: files.iter().take(CONFLICT_FILES).map(|f| f.as_str().into()).collect() }
            }
            _ => Verdict::Stale,
        }
    }
}

/// A pull request's place in the order: `Ahead` for one that is approved, queued, or has a review requested by a
/// human, which the queue is about to merge first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Class {
    Ahead,
    Other,
}

/// Another ref whose `PathSet` overlaps the job's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub refname: RefName,
    pub pr: Option<IssueNumber>,
    pub head: ObjectId,
    /// How many of the job's globs overlap one of this row's.
    pub shared: usize,
    /// Whether a pushed path of the job overlaps a pushed path of this row, so `merge-tree` can see the clash.
    pub pushed: bool,
    pub class: Class,
    /// The order the row was last written in, larger is more recent (its entry's index).
    pub pushed_at: u64,
}

fn globs(p: &PathSet) -> impl Iterator<Item = &str> {
    p.paths.iter().chain(&p.planned).map(|s| &**s)
}

/// The rows of `rows` other than the job's own ref that overlap `job`, unordered. `class` and `pushed_at` come from
/// the caller's reads of each row's pull request and entry.
pub fn overlaps<'a>(
    job: &PathSet,
    rows: impl IntoIterator<Item = &'a PathSet>,
    mut class: impl FnMut(&PathSet) -> Class,
    mut pushed_at: impl FnMut(&PathSet) -> u64,
) -> Vec<Overlap> {
    rows.into_iter()
        .filter(|o| o.refname != job.refname)
        .filter_map(|o| {
            let shared = globs(job).filter(|g| globs(o).any(|h| glob_overlap(g, h))).count();
            (shared > 0).then(|| Overlap {
                refname: o.refname.clone(),
                pr: o.pr,
                head: o.head,
                shared,
                pushed: job.paths.iter().any(|g| o.paths.iter().any(|h| glob_overlap(g, h))),
                class: class(o),
                pushed_at: pushed_at(o),
            })
        })
        .collect()
}

/// A job's plan: the refs `predict` runs against, in order, at most `PREDICT_PAIRS`, and every overlapping ref with
/// the verdict it has without a run (`None` for a ref in `run`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub run: Vec<(RefName, ObjectId)>,
    pub with: Vec<(RefName, Option<IssueNumber>, Option<Verdict>)>,
}

/// Orders `overlaps` (class, then most shared paths, then most recent, then ref name) and splits it: a ref that
/// overlaps only through planned globs is `PathOverlap`, the first `PREDICT_PAIRS` of the rest run, and the others
/// are `Stale`. While `paused`, every ref that would run is `Stale` and nothing runs.
pub fn plan(mut overlaps: Vec<Overlap>, paused: bool) -> Plan {
    overlaps.sort_by(|a, b| {
        (a.class, std::cmp::Reverse(a.shared), std::cmp::Reverse(a.pushed_at), &a.refname).cmp(&(
            b.class,
            std::cmp::Reverse(b.shared),
            std::cmp::Reverse(b.pushed_at),
            &b.refname,
        ))
    });
    let mut run = Vec::new();
    let with = overlaps
        .into_iter()
        .map(|o| {
            let v = if !o.pushed {
                Some(Verdict::PathOverlap)
            } else if paused || run.len() >= PREDICT_PAIRS {
                Some(Verdict::Stale)
            } else {
                run.push((o.refname.clone(), o.head));
                None
            };
            (o.refname, o.pr, v)
        })
        .collect();
    Plan { run, with }
}

impl Plan {
    /// Every overlapping ref's verdict, `answers` filling the refs that ran, in `run`'s order. A run with no answer
    /// (the container shed it, or was not reached) is `Stale`.
    pub fn verdicts(&self, answers: Option<&[Verdict]>) -> Vec<(RefName, Option<IssueNumber>, Verdict)> {
        let mut next = 0;
        self.with
            .iter()
            .map(|(r, pr, v)| {
                let v = v.clone().unwrap_or_else(|| {
                    let a = answers.and_then(|a| a.get(next)).cloned().unwrap_or(Verdict::Stale);
                    next += 1;
                    a
                });
                (r.clone(), *pr, v)
            })
            .collect()
    }
}

/// The site whose git cache shards predict for `network`: its second warm site, `None` when the record has only one
/// (a `Solo` install).
pub fn predictor_site(network: NetworkId, record: &PlacementRecord) -> Option<SiteId> {
    let [home, second] = crate::shard::warm_sites(network, record.home, &record.content_sites());
    (second != home).then_some(second)
}

/// Whether the predictor is paused: its site leads the network's group, so its shards carry the leader's git work.
pub fn paused(predictor: Option<SiteId>, leader: SiteId) -> bool {
    predictor.is_none_or(|p| p == leader)
}

/// The container's `/predict` body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredictRequest {
    pub base: String,
    pub head: String,
    pub against: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
}

impl PredictRequest {
    pub fn new(base: ObjectId, head: ObjectId, against: &[(RefName, ObjectId)]) -> PredictRequest {
        PredictRequest {
            base: base.hex(),
            head: head.hex(),
            against: against.iter().map(|(_, o)| o.hex()).collect(),
            wait_ms: None,
        }
    }
}

/// The container's `/predict` answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PredictAnswer {
    pub verdicts: Vec<PairAnswer>,
    #[serde(default)]
    pub pairs: u32,
    #[serde(default)]
    pub late: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairAnswer {
    pub verdict: String,
    #[serde(default)]
    pub files: Vec<String>,
}

impl PredictAnswer {
    pub fn verdicts(&self) -> Vec<Verdict> {
        self.verdicts.iter().map(|a| Verdict::from_container(&a.verdict, &a.files)).collect()
    }
}
