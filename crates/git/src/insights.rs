//! The insights consumer's pure half (`design/AGENT-LAYER.md`, Shape, "Overlaps and prediction"; `build/BUILD-PLAN.md`,
//! AM4-WP2; `decisions/DECISIONS.md`, "One `InsightVerdict` entry carries the verdict, its check runs, and its labels").
//!
//! - **Jobs.** `jobs` reads one committed entry and gives one `InsightJob` per ref it touched: a `PathSet` row written,
//!   a pull request opened on a ref that has one, or a same-repository pull request closed or merged, which deletes
//!   its head's row. Only the `Insights` consumer's cursor calls it, and `apply` enqueues nothing, so a leader change
//!   cannot send a second job for one entry: the new leader starts at the committed cursor.
//! - **The row.** `InsightVerdict` is one core row per ref (`insight`), deleted with the ref's `PathSet` when its pull
//!   request closes. `graftyard-insights` commits it through `POST .../insights` (`IssueOp::PutInsight`). `decide`
//!   refuses a head that is not the ref's tip (409) and writes nothing for an equal row (200), so a redelivered or
//!   stale job adds nothing. Otherwise the entry holds the row and, as metadata, a `neutral` check run on the head SHA
//!   for each check whose content changed, and the label changes on the ref's open pull request.
//! - **Clusters.** Connected components of two or more overlapping `PathSet` rows, named by their lowest pull request
//!   number (`clusters`). A job recomputes them and re-posts every row whose `cluster` moved, so `overlap:<n>` follows
//!   the cluster on open pull requests and stays on closed ones, whose rows are gone.
//!
//! **Format** (`REPO_FORMAT_INSIGHTS`): `IssueOp::PutInsight`, `RepoEvent::InsightVerdict`, and the `Insights` cursor
//! command. It is main's highest repository format plus one when this merges ("`format-order`"). A member reads it only
//! after a site day onto a release that lists it, and the edge and the consumer send none before `FormatsEnable`
//! enabled it. No earlier command takes it, so every earlier entry keeps its bytes.

use std::collections::{BTreeMap, BTreeSet};

use graftyard_fold::{Read, Val};
use graftyard_identity::glob::glob_overlap;
use graftyard_raft::Format;
use graftyard_types::{DbId, RepoId};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::agent::{PathSet, Source};
use crate::issue_ops::{IssueErr, IssueOut, RepoView};
use crate::issues::{
    AppId, CheckConclusion, CheckOutput, CheckRunId, CheckRunUpdate, CheckSource, CheckStatus, CheckSuiteId,
    IssueNumber, LabelEvent, LabelId, LabelName,
};
use crate::predict::Verdict;
use crate::refs::{ObjectId, RefName};
use crate::repo::RepoEvent;
use crate::tiers::{LabelRow, get_rec, ids, n_key, pulls_from, ref_key};

/// `IssueOp::PutInsight`, `RepoEvent::InsightVerdict`, and `ConsumerCursorCmd { Insights }`. Main's newest repository
/// format plus one at merge.
pub const REPO_FORMAT_INSIGHTS: Format = Format { family: 0x20, version: 48 };
/// `RepoEvent::InsightVerdict`'s wire tag: the next after main's last when this merges.
pub const INSIGHT_TAG: u8 = 55;
/// The App whose installation token alone may commit a row (`design/AGENT-LAYER.md`, "First-party Apps").
pub const INSIGHTS_SLUG: &str = "graftyard-insights";
pub const CHECK_OVERLAP: &str = "graftyard/overlap";
pub const CHECK_PROVENANCE: &str = "graftyard/provenance";
/// Paths and trailer values in a check run's text are escaped and capped at this many characters, and labeled
/// untrusted (`design/AGENT-LAYER.md`, journey A4).
pub const TEXT_MAX: usize = 200;
/// The refs one overlap check run lists at most, past which it says how many more [guess: a screen].
pub const LISTED_MAX: usize = 20;
pub const AGENT_LABEL: &str = "agent:";
pub const OVERLAP_LABEL: &str = "overlap:";
/// A label `decide` defines when the repository has none of that name: GitHub's default grey [inference].
const LABEL_COLOR: [u8; 3] = [0xed, 0xed, 0xed];

/// One of the two checks, in a row's order: `Overlap`, then `Provenance`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InsightCheck {
    /// Every overlapping ref with its pull request and verdict, and the other open pull requests whose task names the
    /// same issue.
    Overlap { with: Vec<(RefName, Option<IssueNumber>, Verdict)>, same_issue: SmallVec<[IssueNumber; 4]> },
    /// The head commit's sources (`crate::agent::Source`), as `validate` recorded them.
    Provenance { sessions: Vec<Source> },
}

/// The core `insight` row, one per ref.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightVerdict {
    pub refname: RefName,
    pub head: ObjectId,
    /// The ref's open pull request, which `decide` sets; whatever the App sends is replaced.
    pub pr: Option<IssueNumber>,
    pub checks: [InsightCheck; 2],
    pub cluster: Option<IssueNumber>,
}

impl InsightVerdict {
    /// The worst verdict of the overlap check, `Clean` for none: the feed's `verdict` event.
    pub fn verdict(&self) -> Verdict {
        match &self.checks[0] {
            InsightCheck::Overlap { with, .. } => Verdict::worst(with.iter().map(|(_, _, v)| v)),
            InsightCheck::Provenance { .. } => Verdict::Clean,
        }
    }
}

/// `POST .../insights`' command: the row, and the slug of the pull request's agent App for `agent:<app>`, which the
/// consumer resolved from the pull request's `AgentMeta`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightPut {
    pub row: InsightVerdict,
    pub agent: Option<Box<str>>,
}

/// One job. `head` is `None` for a row the entry deleted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InsightJob {
    pub repo: RepoId,
    pub refname: RefName,
    pub head: Option<ObjectId>,
}

// ---- rows ----

pub fn insight(core: &(impl Read + ?Sized), refname: &RefName) -> Option<InsightVerdict> {
    get_rec(core, "insight", &[ref_key(refname)])
}

/// Every row, by ref.
pub fn insights(core: &(impl Read + ?Sized)) -> Vec<InsightVerdict> {
    core.prefix("insight", &[]).into_iter().filter_map(|(k, _)| get_rec(core, "insight", &k)).collect()
}

pub fn path_sets(meta: &(impl Read + ?Sized)) -> Vec<PathSet> {
    meta.prefix("path_set", &[]).into_iter().filter_map(|(k, _)| get_rec(meta, "path_set", &k)).collect()
}

// ---- jobs ----

/// The jobs one committed entry's `events` give, in order and once per ref. `meta` is the leader's metadata tier,
/// read for whether an opened pull request's ref has a `PathSet` row; `pull_head` names a closed pull request's head.
pub fn jobs(
    repo: RepoId,
    events: &[RepoEvent],
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
) -> Vec<InsightJob> {
    let mut out: Vec<InsightJob> = Vec::new();
    let mut push = |refname: &RefName, head: Option<ObjectId>| match out.iter_mut().find(|j| &j.refname == refname) {
        // A later event of the same entry wins: a push and its close in one entry leave the row deleted.
        Some(j) => j.head = head,
        None => out.push(InsightJob { repo, refname: refname.clone(), head }),
    };
    for e in events {
        match e {
            RepoEvent::PathSet(p) => push(&p.refname, Some(p.head)),
            RepoEvent::PrOpened { head, capture, .. }
                if head.repo == repo && get_rec::<PathSet>(meta, "path_set", &[ref_key(&head.branch)]).is_some() =>
            {
                push(&head.branch, Some(capture.head_sha))
            }
            RepoEvent::PrClosed { n, .. } | RepoEvent::Merged { n, .. } => {
                if let Some(ph) = crate::tiers::pull_head(core, *n)
                    && ph.head.repo == repo
                {
                    push(&ph.head.branch, None)
                }
            }
            _ => {}
        }
    }
    out
}

// ---- clusters ----

/// A glob's first path segment when it is literal, the bucket `clusters` compares it in; `None` for one that starts
/// with a wildcard, which is compared with every row.
fn bucket(g: &str) -> Option<&str> {
    let first = g.split('/').next().unwrap_or("");
    (!first.contains(['*', '?', '['])).then_some(first)
}

fn globs(p: &PathSet) -> impl Iterator<Item = &str> {
    p.paths.iter().chain(&p.planned).map(|s| &**s)
}

/// Whether two rows overlap: an entry of one's `paths` or `planned` overlaps one of the other's (`PathGlob` rule, a
/// `truncated` directory covering everything under it).
pub fn overlap(a: &PathSet, b: &PathSet) -> bool {
    globs(a).any(|g| globs(b).any(|h| glob_overlap(g, h)))
}

/// Each row's cluster: the lowest pull request number of its connected component of overlapping rows, `None` for a
/// row in no component of two or more, or in one with no pull request. Rows are compared only within the buckets of
/// their globs' first segments, so the cost follows the rows that share a top-level directory, not all pairs.
pub fn clusters(rows: &[PathSet]) -> BTreeMap<RefName, Option<IssueNumber>> {
    let n = rows.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut buckets: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let mut wild: Vec<usize> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let mut any_wild = false;
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for g in globs(r) {
            match bucket(g) {
                Some(b) => {
                    keys.insert(b);
                }
                None => any_wild = true,
            }
        }
        for k in keys {
            buckets.entry(k).or_default().push(i);
        }
        if any_wild {
            wild.push(i);
        }
    }
    let join = |parent: &mut Vec<usize>, i: usize, j: usize| {
        let (a, b) = (find(parent, i), find(parent, j));
        if a != b && overlap(&rows[i], &rows[j]) {
            parent[a.max(b)] = a.min(b);
        }
    };
    for members in buckets.values() {
        for (x, &i) in members.iter().enumerate() {
            for &j in &members[x + 1..] {
                join(&mut parent, i, j);
            }
        }
    }
    for &i in &wild {
        for j in 0..n {
            if i != j {
                join(&mut parent, i, j);
            }
        }
    }
    let mut size: BTreeMap<usize, usize> = BTreeMap::new();
    let mut lowest: BTreeMap<usize, IssueNumber> = BTreeMap::new();
    for (i, row) in rows.iter().enumerate() {
        let root = find(&mut parent, i);
        *size.entry(root).or_default() += 1;
        if let Some(pr) = row.pr {
            let l = lowest.entry(root).or_insert(pr);
            *l = (*l).min(pr);
        }
    }
    (0..n)
        .map(|i| {
            let root = find(&mut parent, i);
            let name = (size[&root] >= 2).then(|| lowest.get(&root).copied()).flatten();
            (rows[i].refname.clone(), name)
        })
        .collect()
}

/// The rows a job commits: the job's own new row, if it has one, and every other ref's stored row whose cluster
/// `clusters` moved, with only its cluster changed. Rows of refs with no `PathSet` row left are not re-posted: they
/// are deleted with it.
pub fn rows_to_post(
    own: Option<InsightVerdict>,
    stored: &[InsightVerdict],
    now: &BTreeMap<RefName, Option<IssueNumber>>,
) -> Vec<InsightVerdict> {
    let mut out: Vec<InsightVerdict> = Vec::new();
    if let Some(mut r) = own {
        r.cluster = now.get(&r.refname).copied().flatten();
        out.push(r);
    }
    for s in stored {
        if out.iter().any(|o| o.refname == s.refname) {
            continue;
        }
        if let Some(c) = now.get(&s.refname)
            && *c != s.cluster
        {
            out.push(InsightVerdict { cluster: *c, ..s.clone() });
        }
    }
    out
}

// ---- check run text ----

/// A path or trailer value as a check run shows it: Markdown and HTML characters escaped, at most `TEXT_MAX`
/// characters.
pub fn untrusted(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == TEXT_MAX {
            out.push('…');
            break;
        }
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' | '!' | '(' | ')' | '~') {
            out.push('\\');
        }
        if c.is_control() {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

/// The `output` a check run carries.
pub fn output(check: &InsightCheck) -> CheckOutput {
    let note = "Paths and trailer values below are untrusted: escaped and capped.";
    let (title, mut lines) = match check {
        InsightCheck::Overlap { with, same_issue } => {
            let worst = Verdict::worst(with.iter().map(|(_, _, v)| v));
            let title = if with.is_empty() {
                "No overlapping agent refs".to_owned()
            } else {
                format!("{} overlapping ref(s), worst {}", with.len(), worst.as_str())
            };
            let mut lines: Vec<String> = with
                .iter()
                .take(LISTED_MAX)
                .map(|(r, pr, v)| {
                    let pr = pr.map_or(String::new(), |n| format!(" (#{})", n.0));
                    let files = match v {
                        Verdict::Conflict { files } => {
                            let f: Vec<String> = files.iter().map(|f| untrusted(f)).collect();
                            format!(" in {}", f.join(", "))
                        }
                        _ => String::new(),
                    };
                    format!("- {}{pr}: {}{files}", untrusted(&r.display()), v.as_str())
                })
                .collect();
            if with.len() > LISTED_MAX {
                lines.push(format!("- and {} more", with.len() - LISTED_MAX));
            }
            if !same_issue.is_empty() {
                let prs: Vec<String> = same_issue.iter().map(|n| format!("#{}", n.0)).collect();
                lines.push(format!("Other pull requests for the same issue: {}", prs.join(", ")));
            }
            (title, lines)
        }
        InsightCheck::Provenance { sessions } => {
            let lines = sessions
                .iter()
                .take(LISTED_MAX)
                .map(|s| match s {
                    Source::Session(id) => format!("- session {} (linked)", id.text()),
                    Source::Claimed { key, value } => format!("- {key:?}: {} (claimed, not linked)", untrusted(value)),
                    Source::AiNote { note } => format!("- AI note {}", note.hex()),
                })
                .collect();
            let title = if sessions.is_empty() { "No recorded sources" } else { "Sources of the head commit" };
            (title.to_owned(), lines)
        }
    };
    lines.insert(0, note.to_owned());
    CheckOutput { title: title.into(), summary: lines.join("\n").into(), text: None, annotations: Vec::new() }
}

// ---- decide ----

fn label_names(v: &RepoView<'_>) -> Vec<(LabelId, Box<str>)> {
    v.meta()
        .prefix("label", &[])
        .into_iter()
        .filter_map(|(k, _)| match k.first() {
            Some(Val::Int(id)) => get_rec::<LabelRow>(v.meta(), "label", &k).map(|r| (LabelId(DbId(*id)), r.name.0)),
            _ => None,
        })
        .collect()
}

fn applied(v: &RepoView<'_>, n: IssueNumber) -> Vec<LabelId> {
    v.meta()
        .prefix("issue_label", &[n_key(n)])
        .into_iter()
        .filter_map(|(k, _)| match k.get(1) {
            Some(Val::Int(id)) => Some(LabelId(DbId(*id))),
            _ => None,
        })
        .collect()
}

/// `IssueOp::PutInsight` for `app`, the `graftyard-insights` installation the caller already checked. Pure: the view
/// alone.
pub fn decide(
    put: &InsightPut,
    v: &RepoView<'_>,
    app: AppId,
) -> Result<(SmallVec<[RepoEvent; 4]>, IssueOut), IssueErr> {
    let r = &put.row;
    if v.ref_value(&r.refname) != Some(r.head) {
        return Err(IssueErr::HeadMoved);
    }
    if !matches!(r.checks, [InsightCheck::Overlap { .. }, InsightCheck::Provenance { .. }]) {
        return Err(IssueErr::Invalid("checks are [overlap, provenance]"));
    }
    if put
        .agent
        .as_deref()
        .is_some_and(|a| a.is_empty() || a.chars().count() + AGENT_LABEL.len() > crate::issues::LABEL_MAX)
    {
        return Err(IssueErr::Invalid("agent"));
    }
    let pr = pulls_from(v.core(), v.repo(), &r.refname).into_iter().next();
    let row = InsightVerdict { pr, ..r.clone() };
    let old = insight(v.core(), &r.refname);
    if old.as_ref() == Some(&row) {
        return Ok((SmallVec::new(), IssueOut::Done));
    }
    let at = v.at();
    let mut cursor = ids(v.meta());
    let mut next = || -> Result<DbId, IssueErr> {
        let id = cursor.peek().ok_or(IssueErr::NeedIdBlock)?;
        cursor.apply_assigned(id);
        Ok(id)
    };
    let mut evs: SmallVec<[RepoEvent; 4]> = SmallVec::new();
    evs.push(RepoEvent::InsightVerdict(row.clone()));
    // A check run on a new head for each check; on the same head only for a check whose content changed.
    for (i, name) in [CHECK_OVERLAP, CHECK_PROVENANCE].into_iter().enumerate() {
        let same = old.as_ref().is_some_and(|o| o.head == row.head && o.checks[i] == row.checks[i]);
        if same {
            continue;
        }
        let id = next()?;
        let run = CheckRunUpdate {
            run: CheckRunId(id),
            suite: CheckSuiteId(id),
            app,
            head_sha: row.head,
            name: name.into(),
            version: 1,
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Neutral),
            started: Some(at),
            completed: Some(at),
            // The ref, so `graft-controller` finds the task a check run is about: a `check_run` payload renders
            // `pull_requests: []` and `head_branch: null` (F146; `crate::taskbox::verdict_of`).
            external_id: Some(row.refname.display().into()),
            details_url: None,
            output: Some(output(&row.checks[i])),
        };
        let required = crate::issue_ops::required(v, row.head, name, Some(app));
        evs.push(RepoEvent::CheckRun(run.clone()));
        if required {
            evs.push(RepoEvent::RequiredCheck {
                sha: row.head,
                name: name.into(),
                source: CheckSource::Run { app, run: run.run },
                version: 1,
                conclusion: Some(CheckConclusion::Neutral),
            });
        }
    }
    // The labels on the open pull request: `agent:<app>` once, and `overlap:<cluster>` as the only `overlap:` label.
    if let Some(n) = pr {
        let names = label_names(v);
        let on = applied(v, n);
        let named = |id: &LabelId| names.iter().find(|(l, _)| l == id).map(|(_, s)| s.to_lowercase());
        let mut want: Vec<String> = Vec::new();
        if let Some(a) = &put.agent
            && crate::tiers::agent_meta(v.core(), n).is_some()
        {
            want.push(format!("{AGENT_LABEL}{a}"));
        }
        if let Some(c) = row.cluster {
            want.push(format!("{OVERLAP_LABEL}{}", c.0));
        }
        let remove: SmallVec<[LabelId; 4]> = on
            .iter()
            .filter(|id| {
                named(id).is_some_and(|s| s.starts_with(OVERLAP_LABEL) && !want.iter().any(|w| w.to_lowercase() == s))
            })
            .copied()
            .collect();
        let mut add: SmallVec<[LabelId; 4]> = SmallVec::new();
        for w in &want {
            let lower = w.to_lowercase();
            let id = match names.iter().find(|(_, s)| s.to_lowercase() == lower) {
                Some((id, _)) => *id,
                None => {
                    let id = LabelId(next()?);
                    evs.push(RepoEvent::Labels(LabelEvent::Defined {
                        id,
                        name: LabelName(w.as_str().into()),
                        color: LABEL_COLOR,
                        description: Some("graftyard-insights".into()),
                    }));
                    id
                }
            };
            if !on.contains(&id) {
                add.push(id);
            }
        }
        if !add.is_empty() || !remove.is_empty() {
            evs.push(RepoEvent::Labels(LabelEvent::Applied { n, add, remove, actor: Some(app.bot()) }));
        }
    }
    Ok((evs, IssueOut::Created))
}

// ---- a job's plan, on the consumer ----

/// The predictor's class of `p`'s pull request: approved, queued, or with a review requested ahead of the rest.
fn class(core: &(impl Read + ?Sized), meta: &(impl Read + ?Sized), p: &PathSet) -> crate::predict::Class {
    use crate::predict::Class;
    let Some(n) = p.pr else { return Class::Other };
    let approved = core.prefix("review_verdict", &[n_key(n)]).into_iter().any(|(k, _)| {
        get_rec::<crate::tiers::VerdictRow>(core, "review_verdict", &k)
            .is_some_and(|v| v.state == crate::issues::ReviewState::Approved)
    });
    let queued = crate::queue::queued(core, n).is_some();
    let requested = !meta.prefix("review_request", &[n_key(n)]).is_empty();
    if approved || queued || requested { Class::Ahead } else { Class::Other }
}

/// The open pull requests, other than `pr`, whose Graftyard-run task names the same issue as `pr`'s task.
fn same_issue(
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
    pr: Option<IssueNumber>,
) -> SmallVec<[IssueNumber; 4]> {
    let issue_of = |n: IssueNumber| {
        let s = crate::tiers::agent_meta(core, n)?.session?;
        crate::task::task_meta(meta, &s)?.issue
    };
    let Some(issue) = pr.and_then(issue_of) else { return SmallVec::new() };
    let mut out: SmallVec<[IssueNumber; 4]> = core
        .prefix("open_head", &[])
        .into_iter()
        .filter_map(|(k, _)| match k.get(1) {
            Some(Val::Int(n)) => Some(IssueNumber(*n as u32)),
            _ => None,
        })
        .filter(|n| Some(*n) != pr && issue_of(*n) == Some(issue))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// What a job needs from the shard: `head` landed on `base`, then merged with each of `run`. `None` when nothing runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub base: ObjectId,
    pub head: ObjectId,
    pub run: Vec<(RefName, ObjectId)>,
}

/// A job read against the leader's tiers: the predictor's plan for its ref and what to ask the shard. `None` for a
/// job whose ref has no `PathSet` row at `head` any more (a newer push has its own job, and a deleted row needs only
/// the cluster re-posts).
pub struct Job {
    pub own: PathSet,
    pub plan: crate::predict::Plan,
    pub ask: Option<Ask>,
}

/// The job's plan. `paused` is `crate::predict::paused` for the network.
pub fn plan_job(
    job: &InsightJob,
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
    paused: bool,
) -> Option<Job> {
    let own: PathSet = get_rec(meta, "path_set", &[ref_key(&job.refname)])?;
    if Some(own.head) != job.head {
        return None;
    }
    let rows = path_sets(meta);
    let ov = crate::predict::overlaps(&own, &rows, |p| class(core, meta, p), |_| 0);
    let plan = crate::predict::plan(ov, paused);
    let base = own
        .merge_base
        .or_else(|| {
            let ph = own.pr.and_then(|n| crate::tiers::pull_head(core, n))?;
            get_rec(core, "ref", &[ref_key(&ph.base)])
        })
        .or_else(|| get_rec(core, "ref", &[ref_key(&crate::tiers::default_branch(core))]));
    let ask = match base {
        Some(base) if !plan.run.is_empty() => Some(Ask { base, head: own.head, run: plan.run.clone() }),
        _ => None,
    };
    Some(Job { own, plan, ask })
}

/// The job's own row from its plan and the shard's answers, with no cluster yet: `rows_to_post` sets it. A plan that
/// had to run but got no answer (`answers: None` with a non-empty run) reports those refs `Stale`.
pub fn own_row(
    j: &Job,
    answers: Option<&[Verdict]>,
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
) -> InsightVerdict {
    let with = j.plan.verdicts(answers);
    let sessions: Vec<Source> = meta
        .prefix("provenance", &[crate::tiers::sha_key(&j.own.head)])
        .into_iter()
        .filter_map(|(k, _)| get_rec::<SmallVec<[Source; 2]>>(meta, "provenance", &k))
        .flat_map(|s| s.into_iter())
        .collect();
    InsightVerdict {
        refname: j.own.refname.clone(),
        head: j.own.head,
        pr: j.own.pr,
        checks: [
            InsightCheck::Overlap { with, same_issue: same_issue(core, meta, j.own.pr) },
            InsightCheck::Provenance { sessions },
        ],
        cluster: None,
    }
}

/// The agent App's slug for `agent:<app>` on the row's pull request: the pull request's `AgentMeta` App, looked up by
/// `slug_of`. `None` with no pull request, no `AgentMeta`, or an App `slug_of` does not name.
pub fn agent_slug(
    core: &(impl Read + ?Sized),
    pr: Option<IssueNumber>,
    slug_of: impl Fn(AppId) -> Option<String>,
) -> Option<Box<str>> {
    let meta = crate::tiers::agent_meta(core, pr?)?;
    slug_of(meta.app).map(Into::into)
}

/// Every row one job commits, in order, with its open pull request: its own (when it has a plan) and the stored rows
/// whose cluster moved. `own` is `own_row`'s.
fn rows_with_pr(
    repo: RepoId,
    own: Option<InsightVerdict>,
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
) -> Vec<(InsightVerdict, Option<IssueNumber>)> {
    let now = clusters(&path_sets(meta));
    rows_to_post(own, &insights(core), &now)
        .into_iter()
        .map(|row| {
            let pr = pulls_from(core, repo, &row.refname).into_iter().next();
            (row, pr)
        })
        .collect()
}

/// The agent Apps whose slugs `puts` asks `slug_of` for, from the same pull requests: the consumer reads exactly these
/// (F207: a ref pushed before its pull request opened has no `PathSet.pr`, so a set read from that missed its App).
pub fn agent_apps(
    repo: RepoId,
    own: Option<InsightVerdict>,
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
) -> BTreeSet<AppId> {
    rows_with_pr(repo, own, core, meta)
        .into_iter()
        .filter_map(|(_, pr)| crate::tiers::agent_meta(core, pr?).map(|m| m.app))
        .collect()
}

/// Every row one job commits, in order: its own (when it has a plan) and the stored rows whose cluster moved, each
/// with its `agent:` slug. `own` is `own_row`'s.
pub fn puts(
    repo: RepoId,
    own: Option<InsightVerdict>,
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
    slug_of: impl Fn(AppId) -> Option<String>,
) -> Vec<InsightPut> {
    rows_with_pr(repo, own, core, meta)
        .into_iter()
        .map(|(row, pr)| InsightPut { agent: agent_slug(core, pr, &slug_of), row })
        .collect()
}
