//! Merges (`design/SHARED.md`, "Issues and pull requests", same-repository and fork merge; `build/BUILD-PLAN.md`,
//! M2-WP3): `MergePlan`, `check_protection`, `Merge`, and `MergeError`, and `MergeCmd`, the raft command that carries
//! a merge or a merge-queue command (`crate::queue`) to the repository chain's leader.
//!
//! `decide` is pure. The merge commit and its pack come from the git cache as the command's `MergePlan`, the way a
//! test merge reaches the chain as an input, and `decide` re-checks the plan on the core tier: the pull request is
//! open at the plan's head, the base is at the plan's `base_old`, and every rule over the base passes. Only Core is
//! read, except for a fork head's required checks that the base chain never recorded (`fork_checks`).

use graftyard_fold::{MemStore, Read};
use graftyard_identity::{
    Actor, CredentialRefusal, IdentityDep, Own, Principal, RepoPermission, UserId, check_credential, credential_chains,
};
use graftyard_raft::{Command, Format, Record, TierSet};
use graftyard_types::{AccountId, ChainId, Digest, Index, Timestamp};
use serde::{Deserialize, Serialize};
use smallvec::{SmallVec, smallvec};

use crate::bucket::StoreError;
use crate::issue_ops::{RepoView, branch_matches, permission};
use crate::issues::{
    AppId, BranchRule, CheckConclusion, CheckSource, IssueNumber, MergeMethod, PrState, Protection, PullHead, Pusher,
    ReviewState,
};
use crate::pack::DurablePack;
use crate::queue::{QueueMerge, QueueOp};
use crate::refs::{ObjectId, RefName, RefUpdate};
use crate::repo::{RepoEvent, RepoFold, RepoScratch};
use crate::tiers::{
    RequiredRow, Timed, VerdictRow, get_rec, n_key, pull_head, sha_key, source_key, unresolved_threads,
};

/// The repository chain's records that carry `Merge`, `QueueOp`, and `QueueMerge` and the `Merged` and `Queue`
/// events. A member reads it only once a release enables it (`design/SHARED.md`, "Record formats and the two-release
/// rule"). M2-WP5 took version 3 for `PrSync`.
pub const REPO_FORMAT_V4: Format = Format { family: 0x20, version: 4 };
/// M7-WP11's merge rules: a `Merge` whose plan carries `RuleFacts`, and `PrSync`'s `LastPush` (tag 54). It is main's
/// newest repository format plus one when it merges (the lead, 2026-12-03: formats follow merge order, as
/// `fold_corpus`'s order rule forces), so this constant is the one line a renumber changes. The edge sends such a
/// `Merge` and the site's `PrSync` records pushers only once `FormatsEnable` enabled it.
pub const REPO_FORMAT_RULES: Format = Format { family: 0x20, version: 47 };

/// The digest of the tree diff the git cache checked: the result is the base plus the pull request's own diff
/// (`research/uptime.md#49`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDiffDigest(pub Digest);

/// The git version that ran the merge, which each `Merged` records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineVersion(pub Box<str>);

/// What the planner asks the git cache to merge (`GitCacheShard::merge`), read from the fresh core tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeRequest {
    pub n: IssueNumber,
    pub base: RefName,
    pub base_old: ObjectId,
    pub head: ObjectId,
    pub method: MergeMethod,
    /// The head branch when it is another repository's (a fork of the network): `head` is then the tip the base chain
    /// recorded, and the planner reads the fork's chain fresh and plans `at_tip` (`design/SHARED.md`, "Fork merge").
    pub fork: Option<crate::issues::HeadSpec>,
}

impl MergeRequest {
    /// The request at the head the planner read through the fork's `fresh`: a fork head is planned at its fresh tip,
    /// pinned in the plan, and a fork branch that is gone, or GitHub's `sha` other than that tip, refuses as a moved
    /// head. A same-repository request is as it was, since `decide` reads its head on the fold it commits on.
    pub fn at_tip(mut self, tip: Option<ObjectId>, sha: Option<ObjectId>) -> Result<MergeRequest, MergeError> {
        if self.fork.is_some() {
            self.head = tip.ok_or(MergeError::HeadModified)?;
            if sha.is_some_and(|s| s != self.head) {
                return Err(MergeError::HeadModified);
            }
        }
        Ok(self)
    }
}

/// Produced by the git cache. The tree-diff check has already passed when this exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergePlan {
    pub base_old: ObjectId,
    pub head: ObjectId,
    pub commit: ObjectId,
    pub pack: DurablePack,
    pub method: MergeMethod,
    /// Whether `head` contains `base_old`, which a `strict` rule requires [inference: SHARED's plan names no field
    /// for it; the fold cannot see ancestry, and the git cache that runs `merge-tree` can].
    pub up_to_date: bool,
    pub verified: TreeDiffDigest,
    pub engine: EngineVersion,
    /// What the code-owner and signature rules read, which only the git cache and the edge can know: `None` in a plan
    /// from before `REPO_FORMAT_RULES`, and then both rules refuse as they did.
    pub rules: Option<RuleFacts>,
}

/// The facts of a plan's head the code-owner and signature rules read (`build/BUILD-PLAN.md`, M7-WP11). The git cache
/// reads the base's `CODEOWNERS` and checks each commit's signature; the edge resolves owners to accounts and passes
/// the keys of the committers' accounts. The leader trusts them as it trusts `up_to_date`: the plan is an input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleFacts {
    /// One set per `CODEOWNERS` line that owns a changed path, each the accounts whose approval satisfies it (a team
    /// as its members). A path no line owns, or whose owners name no account, needs no owner (GHES's rule).
    pub owners: Vec<Vec<AccountId>>,
    /// Every commit the pull request adds (merge base to head) carries a signature verified against a key of the
    /// account whose verified address is its committer's: GPG, SSH, or S/MIME.
    pub signed: bool,
}

/// SHARED's `Merge`. `expected_head` is GitHub's `sha` parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    pub n: IssueNumber,
    pub plan: MergePlan,
    pub expected_head: Option<ObjectId>,
    pub actor: Principal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeOut {
    pub merge_commit: ObjectId,
}

/// Why a rule refuses a merge. Stored inside `EjectReason`, so add variants at the end only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleViolation {
    CheckExpected {
        name: Box<str>,
    },
    CheckPending {
        name: Box<str>,
    },
    CheckFailing {
        name: Box<str>,
    },
    ReviewsRequired {
        count: u8,
    },
    ChangesRequested,
    /// Code owners need the `CODEOWNERS` file, which the core tier does not hold, so the rule refuses every merge
    /// until a release reads it.
    CodeOwnerReview,
    /// The last pusher is not in the core tier, so the rule refuses every merge until a release records it.
    LastPushApproval,
    Unresolved {
        count: u32,
    },
    LinearHistory,
    NotUpToDate,
    /// Signature verification is not built, so the rule refuses every merge.
    Signatures,
    Locked,
    PushRestricted,
    MergeQueueRequired,
}

impl RuleViolation {
    /// GitHub's text for the violation [unverified wording for GHES 3.22].
    pub fn message(&self) -> String {
        match self {
            RuleViolation::CheckExpected { name } => format!("Required status check \"{name}\" is expected."),
            RuleViolation::CheckPending { name } => format!("Required status check \"{name}\" is in progress."),
            RuleViolation::CheckFailing { name } => format!("Required status check \"{name}\" is failing."),
            RuleViolation::ReviewsRequired { count: 1 } => {
                "At least 1 approving review is required by reviewers with write access.".into()
            }
            RuleViolation::ReviewsRequired { count } => {
                format!("At least {count} approving reviews are required by reviewers with write access.")
            }
            RuleViolation::ChangesRequested => "Changes have been requested.".into(),
            RuleViolation::CodeOwnerReview => "Waiting on code owner review.".into(),
            RuleViolation::LastPushApproval => "Approval of the most recent reviewable push is required.".into(),
            RuleViolation::Unresolved { .. } => {
                "A conversation must be resolved before this pull request can be merged.".into()
            }
            RuleViolation::LinearHistory => "This branch must not contain merge commits.".into(),
            RuleViolation::NotUpToDate => "Head branch is out of date with the base branch.".into(),
            RuleViolation::Signatures => "Commits must have verified signatures.".into(),
            RuleViolation::Locked => "This branch is locked.".into(),
            RuleViolation::PushRestricted => "You're not authorized to push to this branch.".into(),
            RuleViolation::MergeQueueRequired => "Changes must be made through the merge queue.".into(),
        }
    }
}

/// SHARED's `MergeError`, with the refusals every user command shares and the queue's own. Every variant but `Store`
/// renders GitHub's text and is never retried into success.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeError {
    HeadModified,
    BaseModified,
    Protection(RuleViolation),
    NotOpen,
    Store(StoreError),
    Unauthorized(CredentialRefusal),
    Forbidden,
    NotFound,
    Draft,
    MethodNotAllowed,
    /// The pull request is not in the queue, or not where the command places it.
    NotQueued,
    /// Already in the queue.
    Queued,
    /// No rule over the base has a merge queue.
    NoQueue,
    /// A queue entry's `parent_tip` is not the previous entry's `group_tip`, or a plan does not match its entry.
    StaleChain,
    /// An agent rule: an `Agent` merging, or a PR with `AgentMeta` whose `AgentGate` does not hold on its head.
    Agent(crate::agent::AgentRefusal),
}

impl MergeError {
    pub fn message(&self) -> String {
        match self {
            MergeError::HeadModified => "Head branch was modified. Review and try the merge again.".into(),
            MergeError::BaseModified => "Base branch was modified. Review and try the merge again.".into(),
            MergeError::Protection(v) => v.message(),
            MergeError::NotOpen => "Pull request is not open".into(),
            MergeError::Store(e) => e.to_string(),
            MergeError::Unauthorized(_) => "Bad credentials".into(),
            MergeError::Forbidden => "Resource not accessible by integration".into(),
            MergeError::NotFound => "Could not resolve to a node with that global id.".into(),
            MergeError::Draft => "Pull request is in draft state".into(),
            MergeError::MethodNotAllowed => "Merge method is not allowed on this repository".into(),
            MergeError::NotQueued => "Pull request is not in the merge queue".into(),
            MergeError::Queued => "Pull request is already in the merge queue".into(),
            MergeError::NoQueue => "Merge queue is not enabled for this branch".into(),
            MergeError::StaleChain => "Merge queue entry is out of date".into(),
            MergeError::Agent(a) => a.text.to_string(),
        }
    }
}

/// One required conclusion of the SHA a merge checks: a core `required_check` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequiredCheckView {
    pub name: Box<str>,
    pub source: CheckSource,
    pub conclusion: Option<CheckConclusion>,
}

/// One current review verdict: a core `review_verdict` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewView {
    pub reviewer: Option<AccountId>,
    pub state: ReviewState,
    pub commit: ObjectId,
}

/// How the merge reaches the base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    /// `Merge`: an admin may bypass a rule that does not enforce admins.
    Direct,
    /// `Enqueue`: every rule but the required checks, which run on the queue ref.
    Enqueue,
    /// `QueueMerge`: the group was built on the base tip, so a `strict` rule holds.
    Queue,
}

/// What `check_protection` reads of one pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrView {
    pub n: IssueNumber,
    /// The pull request's head, which reviews are on.
    pub head: ObjectId,
    pub method: MergeMethod,
    pub unresolved: u32,
    pub up_to_date: bool,
    /// Who merges: the actor of `Merge`, or the enqueuing user.
    pub actor: Option<UserId>,
    pub admin: bool,
    pub via: Via,
    /// The plan's `RuleFacts`: `None` before `REPO_FORMAT_RULES`, and for a queue action, which has no plan of its
    /// own head (the code-owner and signature rules then refuse as they did).
    pub facts: Option<RuleFacts>,
    /// Who pushed `head` (`crate::tiers::pull_pusher`): `None` when no `LastPush` names it, which the last-push rule
    /// refuses as it did, until the next head push records one.
    pub pusher: Option<crate::tiers::PusherRow>,
}

/// One required check's state on a SHA, over every source the rule accepts: a failed conclusion first, then a
/// queued or running one, then none at all.
pub fn check_state(name: &str, app: Option<AppId>, required: &[RequiredCheckView]) -> Result<(), RuleViolation> {
    let rows: Vec<&RequiredCheckView> = required
        .iter()
        .filter(|r| &*r.name == name)
        .filter(|r| match (app, r.source) {
            (None, _) => true,
            (Some(a), CheckSource::Run { app, .. }) => a == app,
            (Some(_), CheckSource::Status { .. }) => false,
        })
        .collect();
    if rows.iter().any(|r| r.conclusion.is_some_and(|c| !c.passes())) {
        return Err(RuleViolation::CheckFailing { name: name.into() });
    }
    if rows.iter().any(|r| r.conclusion.is_none()) {
        return Err(RuleViolation::CheckPending { name: name.into() });
    }
    if rows.is_empty() {
        return Err(RuleViolation::CheckExpected { name: name.into() });
    }
    Ok(())
}

/// Every required check of `p` against `required`: the first that does not pass.
pub fn checks_pass(p: &Protection, required: &[RequiredCheckView]) -> Result<(), RuleViolation> {
    let Some(c) = &p.checks else { return Ok(()) };
    c.checks.iter().try_for_each(|(name, app)| check_state(name, *app, required))
}

/// Pure. Reads the rule, `RequiredCheck`, and review-verdict rows from the core tier. `force_pushes`, `deletions`,
/// and `block_creations` govern pushes, not merges.
pub fn check_protection(
    rule: &BranchRule,
    pr: &PrView,
    required: &[RequiredCheckView],
    reviews: &[ReviewView],
) -> Result<(), RuleViolation> {
    let Some(p) = &rule.protection else { return Ok(()) };
    let direct = pr.via == Via::Direct;
    // An admin bypasses a rule that does not include administrators, as `gh pr merge --admin` does [inference:
    // gh's flag only skips its own check, so GitHub's mutation lets an admin through].
    if direct && pr.admin && !p.enforce_admins {
        return Ok(());
    }
    if p.lock_branch {
        return Err(RuleViolation::Locked);
    }
    if direct && p.merge_queue.is_some() {
        return Err(RuleViolation::MergeQueueRequired);
    }
    // A `Team` pusher matches nobody until teams are built.
    if direct
        && let Some(push) = &p.push
        && !pr.actor.is_some_and(|u| push.contains(&Pusher::User(u)))
    {
        return Err(RuleViolation::PushRestricted);
    }
    if p.linear_history && pr.method == MergeMethod::Merge {
        return Err(RuleViolation::LinearHistory);
    }
    if p.signatures && !pr.facts.as_ref().is_some_and(|f| f.signed) {
        return Err(RuleViolation::Signatures);
    }
    if let Some(r) = &p.reviews
        && !pr.actor.is_some_and(|u| r.bypass.contains(&Pusher::User(u)))
    {
        let counts = |v: &&ReviewView| v.state == ReviewState::Approved && (!r.dismiss_stale || v.commit == pr.head);
        if r.code_owners {
            let Some(f) = &pr.facts else { return Err(RuleViolation::CodeOwnerReview) };
            let owned = |set: &Vec<AccountId>| {
                reviews.iter().filter(counts).any(|v| v.reviewer.is_some_and(|a| set.contains(&a)))
            };
            if !f.owners.iter().all(owned) {
                return Err(RuleViolation::CodeOwnerReview);
            }
        }
        if r.last_push {
            // GHES: the most recent reviewable push is approved by someone other than whoever pushed it.
            let Some(last) = pr.pusher else { return Err(RuleViolation::LastPushApproval) };
            let other = reviews.iter().any(|v| {
                v.state == ReviewState::Approved
                    && v.commit == pr.head
                    && v.reviewer.is_some()
                    && v.reviewer != last.pusher
            });
            if !other {
                return Err(RuleViolation::LastPushApproval);
            }
        }
        if reviews.iter().any(|v| v.state == ReviewState::ChangesRequested) {
            return Err(RuleViolation::ChangesRequested);
        }
        let approved = reviews.iter().filter(counts).count();
        if approved < usize::from(r.count) {
            return Err(RuleViolation::ReviewsRequired { count: r.count });
        }
    }
    if p.conversation_resolution && pr.unresolved > 0 {
        return Err(RuleViolation::Unresolved { count: pr.unresolved });
    }
    if let Some(c) = &p.checks
        && direct
        && c.strict
        && !pr.up_to_date
    {
        return Err(RuleViolation::NotUpToDate);
    }
    if pr.via != Via::Enqueue {
        checks_pass(p, required)?;
    }
    Ok(())
}

// ---- core reads ----

/// Every rule over `base` that protects it, in id order.
pub fn rules_over(core: &dyn Read, base: &RefName) -> Vec<BranchRule> {
    core.prefix("rule", &[])
        .into_iter()
        .filter_map(|(k, _)| get_rec::<BranchRule>(core, "rule", &k))
        .filter(|r| r.protection.is_some() && branch_matches(&r.pattern, base))
        .collect()
}

/// The required conclusions of `sha`.
pub fn required_on(core: &dyn Read, sha: &ObjectId) -> Vec<RequiredCheckView> {
    core.prefix("required_check", &[sha_key(sha)])
        .into_iter()
        .filter_map(|(k, _)| {
            let graftyard_fold::Val::Text(name) = k.get(1)? else { return None };
            let row: RequiredRow = get_rec(core, "required_check", &k)?;
            Some(RequiredCheckView { name: name.clone(), source: row.source, conclusion: row.conclusion })
        })
        .collect()
}

/// F195: the conclusions on a fork head's planned tip of each check `rules` require that has no `RequiredCheck` row
/// there. `record_check` appends one only for a SHA the base chain guards (`issue_ops::required`), and a fork's tip
/// after its pull request opened is not one, so the merge appends them in its own entry from the metadata tier's check
/// runs and statuses on that tip: the latest per source, as `record_check` would have written them
/// (`design/SHARED.md`, "Required checks"). A check with no row is all a merge reads Metadata for, and while the
/// tier loads the merge answers 503 with Retry-After.
fn fork_checks(
    v: &RepoView<'_>,
    meta: bool,
    rules: &[BranchRule],
    head: &ObjectId,
) -> Result<Vec<RepoEvent>, MergeError> {
    let have = required_on(v.core(), head);
    let missing: Vec<(&str, Option<AppId>)> = rules
        .iter()
        .filter_map(|r| r.protection.as_ref()?.checks.as_ref())
        .flat_map(|c| c.checks.iter().map(|(n, a)| (&**n, *a)))
        .filter(|(n, a)| matches!(check_state(n, *a, &have), Err(RuleViolation::CheckExpected { .. })))
        .collect();
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    if !meta {
        return Err(MergeError::Store(StoreError("the metadata tier is loading".into())));
    }
    let wants =
        |name: &str, app: Option<AppId>| missing.iter().any(|(n, a)| *n == name && a.is_none_or(|a| Some(a) == app));
    let mut rows: Vec<(Box<str>, RequiredRow)> = Vec::new();
    let mut keep = |name: &str, row: RequiredRow| {
        let key = source_key(&row.source);
        match rows.iter_mut().find(|(n, r)| &**n == name && source_key(&r.source) == key) {
            Some((_, old)) if old.superseded_by(&row) => *old = row,
            Some(_) => {}
            None => rows.push((name.into(), row)),
        }
    };
    for (k, _) in v.meta().prefix("check_run", &[sha_key(head)]) {
        let Some(Timed { rec: u, .. }) = get_rec::<Timed<crate::issues::CheckRunUpdate>>(v.meta(), "check_run", &k)
        else {
            continue;
        };
        if wants(&u.name, Some(u.app)) {
            let done = u.status == crate::issues::CheckStatus::Completed;
            let source = CheckSource::Run { app: u.app, run: u.run };
            keep(
                &u.name,
                RequiredRow { source, version: u.version, conclusion: if done { u.conclusion } else { None } },
            );
        }
    }
    for (k, _) in v.meta().prefix("status", &[sha_key(head)]) {
        let Some(Timed { rec: st, .. }) = get_rec::<Timed<crate::issues::StatusUpdate>>(v.meta(), "status", &k) else {
            continue;
        };
        if wants(&st.context, None) {
            let source = CheckSource::Status { creator: st.creator };
            keep(&st.context, RequiredRow { source, version: st.id.0.0 as u64, conclusion: st.state.conclusion() });
        }
    }
    Ok(rows
        .into_iter()
        .map(|(name, r)| RepoEvent::RequiredCheck {
            sha: *head,
            name,
            source: r.source,
            version: r.version,
            conclusion: r.conclusion,
        })
        .collect())
}

/// The current verdicts on pull request `n`.
pub fn reviews_of(core: &dyn Read, n: IssueNumber) -> Vec<ReviewView> {
    core.prefix("review_verdict", &[n_key(n)])
        .into_iter()
        .filter_map(|(k, _)| {
            let graftyard_fold::Val::Int(who) = k.get(1)? else { return None };
            let row: VerdictRow = get_rec(core, "review_verdict", &k)?;
            let reviewer = (*who != 0).then_some(AccountId(graftyard_types::DbId(*who)));
            Some(ReviewView { reviewer, state: row.state, commit: row.commit })
        })
        .collect()
}

/// Every rule over the base, each against `pr`.
pub fn protect(
    core: &dyn Read,
    rules: &[BranchRule],
    pr: &PrView,
    required: &[RequiredCheckView],
) -> Result<(), RuleViolation> {
    let reviews = reviews_of(core, pr.n);
    rules.iter().try_for_each(|r| check_protection(r, pr, required, &reviews))
}

/// An open, non-draft pull request.
pub(crate) fn open_pull(core: &dyn Read, n: IssueNumber) -> Result<PullHead, MergeError> {
    let ph = pull_head(core, n).ok_or(MergeError::NotFound)?;
    match ph.state {
        PrState::Open { draft: false } => Ok(ph),
        PrState::Open { draft: true } => Err(MergeError::Draft),
        _ => Err(MergeError::NotOpen),
    }
}

/// What to ask the git cache for: the pull request's base, the base's tip, and the head, read from the fresh core
/// tier of `repo`. The edge calls this, then `GitCacheShard::merge`, then commits `Merge`.
pub fn merge_request(
    core: &dyn Read,
    repo: graftyard_types::RepoId,
    n: IssueNumber,
    method: MergeMethod,
) -> Result<MergeRequest, MergeError> {
    let ph = open_pull(core, n)?;
    let base_old = get_rec(core, "ref", &[crate::tiers::ref_key(&ph.base)]).ok_or(MergeError::BaseModified)?;
    let fork = (ph.head.repo != repo).then(|| ph.head.clone());
    Ok(MergeRequest { n, base: ph.base, base_old, head: ph.head_sha, method, fork })
}

/// The actor's user and permission, after the credential check every user command runs.
pub(crate) fn authorize(
    actor: &Principal,
    v: &RepoView<'_>,
    deps: &[(ChainId, IdentityDep)],
) -> Result<(UserId, Option<RepoPermission>), MergeError> {
    let cred = actor.credential_shard();
    let app = matches!(actor.actor, Actor::App { .. });
    if cred.key.is_none() || (cred.account.is_none() && !app) {
        return Err(MergeError::Unauthorized(CredentialRefusal::NoToken));
    }
    check_credential(&cred, Own::Other, deps).map_err(MergeError::Unauthorized)?;
    // An `Agent` never merges, from any surface (AM1-WP2). Another App is refused as before.
    if let crate::agent::ActorKind::Agent(_) = crate::agent::actor_kind(actor, crate::repo::install_authz(deps)) {
        return Err(MergeError::Agent(crate::agent::AgentRefusal::of(crate::agent::AgentRule::Merge)));
    }
    let Actor::User(user) = actor.actor else { return Err(MergeError::Unauthorized(CredentialRefusal::NoToken)) };
    // A `github_pat_` or `ghu_` merges only within its scope and with `contents: write`.
    let access = crate::issue_ops::Access { repo: v.repo(), owner: v.owner(), core: v.core() };
    let needs = [("contents", graftyard_identity::Access::Write)];
    if graftyard_identity::token_allows(crate::repo::stored_fields(actor, deps), &needs, &access)
        != graftyard_identity::Decision::Allow
    {
        return Err(MergeError::Forbidden);
    }
    Ok((user, permission(actor, v, &crate::repo::authz_folds(deps))))
}

/// Whether `AgentGate` holds at `head` for an open pull request of `repo` with `AgentMeta` whose head is `branch`: what
/// ends an agent run's fork semantics (`graftyard_actions::trigger::agent_run`).
pub fn agent_gate_holds(
    core: &(impl Read + ?Sized),
    repo: graftyard_types::RepoId,
    branch: &RefName,
    head: ObjectId,
) -> bool {
    !agent_gate_pulls(core, repo, branch, head).is_empty()
}

/// The open pull requests of `repo` with `AgentMeta` whose head is `branch` and where `AgentGate` holds at `head`: the
/// ones whose runs `ReleaseSecretsOn` releases (F150).
pub fn agent_gate_pulls(
    core: &(impl Read + ?Sized),
    repo: graftyard_types::RepoId,
    branch: &RefName,
    head: ObjectId,
) -> Vec<IssueNumber> {
    crate::tiers::pulls_from(core, repo, branch)
        .into_iter()
        .filter(|n| crate::tiers::agent_meta(core, *n).is_some() && gate_holds(core, *n, head).is_ok())
        .collect()
}

/// `AgentGate` for a PR with `AgentMeta`: distinct approvers on the current head, the requester excluded, at least
/// `1 + extra_human_approvals`, plus one when `requester` is empty. A PR without `AgentMeta` passes untouched.
pub(crate) fn gate_holds(core: &(impl Read + ?Sized), n: IssueNumber, head: ObjectId) -> Result<(), MergeError> {
    let Some(meta) = crate::tiers::agent_meta(core, n) else { return Ok(()) };
    let need = crate::agent::approvals_needed(&meta, &crate::tiers::agent_policy(core));
    let have = crate::tiers::agent_gates(core, n, &head).iter().filter(|u| Some(**u) != meta.requester).count();
    if have >= need {
        return Ok(());
    }
    let short = &head.hex()[..7];
    let extra = if meta.requester.is_none() { " (no recorded requester, so one more is needed)" } else { "" };
    let text = format!(
        "refused: graftyard/agent-gate is not satisfied for {short}: {have} of {need} approvals from human writers{extra}"
    );
    Err(MergeError::Agent(crate::agent::AgentRefusal::new(crate::agent::AgentRule::Gate, text)))
}

/// A user command's deps: the actor's credential chains and the owner's and enterprise's `Authz`.
pub(crate) fn user_deps(
    actor: &Principal,
    owner: Option<AccountId>,
    enterprise: Option<AccountId>,
) -> SmallVec<[ChainId; 3]> {
    let mut d = credential_chains(&actor.credential_shard(), None);
    d.extend(crate::repo::authz_chains(owner, enterprise));
    crate::repo::with_install(&mut d, actor);
    d
}

/// The head branch's deletion after a merge, when the settings ask for it and the branch is this repository's, still
/// at the merged head, and under no rule.
pub(crate) fn head_deletion(v: &RepoView<'_>, ph: &PullHead, head: ObjectId) -> Vec<RefUpdate> {
    let on = v.settings().is_some_and(|s| s.delete_branch_on_merge);
    let ours = ph.head.repo == v.repo();
    let at_head = v.ref_value(&ph.head.branch) == Some(head);
    if on && ours && at_head && rules_over(v.core(), &ph.head.branch).is_empty() {
        vec![RefUpdate { name: ph.head.branch.clone(), expect: Some(head), new: None }]
    } else {
        Vec::new()
    }
}

impl Merge {
    pub fn deps(&self, owner: Option<AccountId>, enterprise: Option<AccountId>) -> SmallVec<[ChainId; 3]> {
        user_deps(&self.actor, owner, enterprise)
    }

    /// Pure: the core tier with the entry's earlier events, and the deps the leader read once per entry. Re-checks
    /// the plan's head and base and every rule over the base, so a 409 is never retried into success. `meta` says
    /// whether `v.meta()` is the loaded metadata tier, which only a fork head's unrecorded checks read (`fork_checks`).
    pub fn decide(
        &self,
        v: &RepoView<'_>,
        deps: &[(ChainId, IdentityDep)],
        meta: bool,
    ) -> Result<(SmallVec<[RepoEvent; 4]>, MergeOut), MergeError> {
        let (user, perm) = authorize(&self.actor, v, deps)?;
        if perm < Some(RepoPermission::Write) {
            return Err(MergeError::Forbidden);
        }
        let core = v.core();
        let ph = open_pull(core, self.n)?;
        // A fork head is on the fork's chain, which no dep reads: the planner read it through the fork's `fresh` and
        // pinned it in the plan, so the merge lands that head, and a push to the fork after the plan is not merged
        // (`design/SHARED.md`, "Fork merge"). The head the base chain recorded at open is not the fork's tip.
        let fork = ph.head.repo != v.repo();
        let head = if fork { self.plan.head } else { ph.head_sha };
        if self.plan.head != head || self.expected_head.is_some_and(|h| h != head) {
            return Err(MergeError::HeadModified);
        }
        if v.ref_value(&ph.base) != Some(self.plan.base_old) {
            return Err(MergeError::BaseModified);
        }
        if v.settings().is_some_and(|s| !s.merge_methods.contains(&self.plan.method)) {
            return Err(MergeError::MethodNotAllowed);
        }
        let pr = PrView {
            n: self.n,
            head,
            method: self.plan.method,
            unresolved: unresolved_threads(core, self.n),
            up_to_date: self.plan.up_to_date,
            actor: Some(user),
            admin: perm == Some(RepoPermission::Admin),
            via: Via::Direct,
            facts: self.plan.rules.clone(),
            pusher: crate::tiers::pull_pusher(core, self.n, head),
        };
        let rules = rules_over(core, &ph.base);
        // A fork head's checks that the base chain never recorded are appended only when the rules refuse without
        // them, so every other merge decides and writes as before.
        let mut required = required_on(core, &head);
        let mut events: SmallVec<[RepoEvent; 4]> = SmallVec::new();
        if let Err(e) = protect(core, &rules, &pr, &required) {
            if !fork {
                return Err(MergeError::Protection(e));
            }
            events.extend(fork_checks(v, meta, &rules, &head)?);
            required.extend(events.iter().filter_map(|e| match e {
                RepoEvent::RequiredCheck { name, source, conclusion, .. } => {
                    Some(RequiredCheckView { name: name.clone(), source: *source, conclusion: *conclusion })
                }
                _ => None,
            }));
            protect(core, &rules, &pr, &required).map_err(MergeError::Protection)?;
        }
        gate_holds(core, self.n, head)?;
        let ev = RepoEvent::Merged {
            n: self.n,
            base: RefUpdate { name: ph.base.clone(), expect: Some(self.plan.base_old), new: Some(self.plan.commit) },
            head,
            method: self.plan.method,
            also: head_deletion(v, &ph, head),
            pack: Some(self.plan.pack.pack().clone()),
            verified: self.plan.verified,
            engine: self.plan.engine.clone(),
            by: user,
        };
        events.push(ev);
        Ok((events, MergeOut { merge_commit: self.plan.commit }))
    }
}

// ---- the raft command ----

/// The commands of this module and `crate::queue` as one `graftyard_raft::Command` over the repository fold. A
/// member that hosts several command kinds wraps this in its own enum and delegates.
#[allow(clippy::large_enum_variant)] // one per command, moved once into the leader's queue
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeCmd {
    Merge(Merge),
    Queue(QueueOp),
    Land(QueueMerge),
    /// The `MergeQueue` consumer's cursor, after the batch it covers was handled: `ConsumerCursor` only forward.
    Cursor(Index),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeCmdOut {
    Merged(MergeOut),
    Queue,
    /// Each landed pull request's merge commit.
    Landed(Vec<(IssueNumber, ObjectId)>),
    Cursor(Index),
}

/// The canonical form of a principal, for `Record::encode`: a stored token's is Milestone 2's four fields, and a web
/// session's adds its id.
fn principal_key(p: &Principal) -> PrincipalKey {
    let actor = p.actor.user().map(|u| u.0.0.0);
    let (h, session) = p.credential.wire();
    let app = matches!(p.actor, Actor::App { .. }).then(|| crate::repo::principal_bytes(p));
    PrincipalKey { base: (actor, p.scopes.0, h, p.sso_orgs.iter().map(|o| o.0.0.0).collect()), session, app }
}

pub(crate) struct PrincipalKey {
    base: (Option<i64>, u64, [u8; 32], Vec<i64>),
    session: Option<graftyard_types::Ulid>,
    /// An App's principal (format 32.8 only), which the base fields cannot tell apart.
    app: Option<Vec<u8>>,
}

impl serde::Serialize for PrincipalKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match (&self.session, &self.app) {
            (_, Some(app)) => (&self.base.0, self.base.1, &self.base.2, &self.base.3, app).serialize(s),
            (None, None) => self.base.serialize(s),
            (Some(id), None) => (&self.base.0, self.base.1, &self.base.2, &self.base.3, id.0).serialize(s),
        }
    }
}

type PlanKey<'a> = (
    &'a ObjectId,
    &'a ObjectId,
    &'a ObjectId,
    &'a crate::pack::PackRef,
    MergeMethod,
    bool,
    &'a TreeDiffDigest,
    &'a str,
);

pub(crate) fn plan_key(p: &MergePlan) -> PlanKey<'_> {
    (&p.base_old, &p.head, &p.commit, p.pack.pack(), p.method, p.up_to_date, &p.verified, &p.engine.0)
}

impl Record for MergeCmd {
    fn encode(&self, out: &mut Vec<u8>) {
        use graftyard_fold::canon::write;
        match self {
            MergeCmd::Merge(m) => {
                write(out, &(0u8, m.n, plan_key(&m.plan), m.expected_head, principal_key(&m.actor)));
                // Only a `REPO_FORMAT_RULES` plan has facts, so every earlier command keeps its bytes.
                if let Some(f) = &m.plan.rules {
                    write(out, f);
                }
            }
            MergeCmd::Queue(q) => write(out, &(1u8, q.op.key(), q.actor.as_ref().map(principal_key))),
            MergeCmd::Land(l) => {
                let plans: Vec<_> = l.plans.iter().map(|(n, p)| (n, plan_key(p))).collect();
                write(out, &(2u8, plans, &l.entry));
            }
            MergeCmd::Cursor(through) => write(out, &(3u8, through)),
        }
    }
}

/// What `MergeCmd::decide` gives: the events and output, or the pull request it refuses and why.
pub type MergeDecision = Result<(SmallVec<[RepoEvent; 4]>, MergeCmdOut), (IssueNumber, MergeError)>;

impl MergeCmd {
    /// The pull request a refusal names.
    fn subject(&self) -> IssueNumber {
        match self {
            MergeCmd::Merge(m) => m.n,
            MergeCmd::Queue(q) => q.op.subject(),
            MergeCmd::Land(l) => l.entry.pr,
            MergeCmd::Cursor(_) => IssueNumber(0),
        }
    }

    /// Decides on `v`. Only a fork head's `Merge` reads its metadata tier, which `meta` says is loaded.
    pub fn decide_on(&self, v: &RepoView<'_>, deps: &[(ChainId, IdentityDep)], meta: bool) -> MergeDecision {
        let n = self.subject();
        match self {
            MergeCmd::Merge(m) => m.decide(v, deps, meta).map(|(e, o)| (e, MergeCmdOut::Merged(o))).map_err(|e| (n, e)),
            MergeCmd::Queue(q) => q.decide(v, deps).map(|e| (e, MergeCmdOut::Queue)).map_err(|e| (n, e)),
            MergeCmd::Land(l) => l.decide(v).map(|(e, o)| (e, MergeCmdOut::Landed(o))),
            MergeCmd::Cursor(through) => {
                let at = crate::tiers::consumer_cursor(v.core(), crate::issues::Consumer::MergeQueue);
                if *through <= at {
                    return Ok((SmallVec::new(), MergeCmdOut::Cursor(at)));
                }
                let ev = RepoEvent::ConsumerCursor { consumer: crate::issues::Consumer::MergeQueue, through: *through };
                Ok((smallvec![ev], MergeCmdOut::Cursor(*through)))
            }
        }
    }
}

impl Command for MergeCmd {
    type Fold = RepoFold;
    type Dep = IdentityDep;
    type Out = MergeCmdOut;
    type Err = (IssueNumber, MergeError);

    /// 32.4, or 32.8 for an App's `Merge` or queue action, whose principal no earlier form carries.
    fn format(&self) -> Format {
        let app = |p: &Principal| matches!(p.actor, Actor::App { .. });
        // An App's principal with a `task` claim encodes the claim, which only 32.12 reads.
        let f = |p: &Principal| {
            if crate::task::claim(p).is_some() {
                crate::repo::REPO_FORMAT_TASKS
            } else {
                crate::repo::REPO_FORMAT_AGENT
            }
        };
        match self {
            // A superset of every earlier form: it carries any principal and a task claim as 32.12 does.
            MergeCmd::Merge(m) if m.plan.rules.is_some() => REPO_FORMAT_RULES,
            MergeCmd::Merge(m) if app(&m.actor) => f(&m.actor),
            MergeCmd::Queue(QueueOp { actor: Some(a), .. }) if app(a) => f(a),
            _ => REPO_FORMAT_V4,
        }
    }

    /// `Merged` touches both tiers (`crate::tiers::tier_of`), so a merge's entry is tagged with both, though `decide`
    /// reads only Core but for a fork head's unrecorded checks.
    fn tiers(&self) -> TierSet {
        match self {
            MergeCmd::Queue(_) | MergeCmd::Cursor(_) => TierSet::CORE,
            MergeCmd::Merge(_) | MergeCmd::Land(_) => TierSet::CORE.union(TierSet::METADATA),
        }
    }

    /// A user's credential chains and the owner's `Authz`; a consumer's command names neither.
    fn deps(&self, fold: &RepoFold) -> SmallVec<[ChainId; 3]> {
        match self {
            MergeCmd::Merge(m) => m.deps(fold.authz_owner(), fold.authz_enterprise()),
            MergeCmd::Queue(QueueOp { actor: Some(a), .. }) => {
                user_deps(a, fold.authz_owner(), fold.authz_enterprise())
            }
            MergeCmd::Queue(_) | MergeCmd::Land(_) | MergeCmd::Cursor(_) => SmallVec::new(),
        }
    }

    fn decide(&self, s: &RepoScratch<'_>, deps: &[(ChainId, IdentityDep)]) -> MergeDecision {
        let empty = MemStore::default();
        let (meta, loaded) = match s.view() {
            Some((_, m)) => (m, true),
            None => (&empty as &dyn Read, false),
        };
        let v = RepoView::new(s.fold().tiers(), s.core(), meta, Timestamp(0));
        self.decide_on(&v, deps, loaded)
    }

    fn replay(&self, events: &[RepoEvent]) -> MergeCmdOut {
        let merged = || {
            events.iter().filter_map(|e| match e {
                RepoEvent::Merged { n, base, .. } => Some((*n, base.new.expect("a merge moves its base"))),
                _ => None,
            })
        };
        match self {
            MergeCmd::Merge(m) => {
                MergeCmdOut::Merged(MergeOut { merge_commit: merged().next().map_or(m.plan.commit, |(_, c)| c) })
            }
            MergeCmd::Queue(_) => MergeCmdOut::Queue,
            MergeCmd::Land(_) => MergeCmdOut::Landed(merged().collect()),
            MergeCmd::Cursor(t) => MergeCmdOut::Cursor(
                events
                    .iter()
                    .find_map(|e| match e {
                        RepoEvent::ConsumerCursor { through, .. } => Some(*through),
                        _ => None,
                    })
                    .unwrap_or(*t),
            ),
        }
    }
}
