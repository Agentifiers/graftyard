//! The repository chain's `Push` command and its ref fold (`design/SHARED.md`, "Refs and pushes"; `design/DESIGN.md`,
//! Shape, "The write path"). A `graftyard_raft::Command`: pure, deciding each update's `expect` against the fold
//! plus the earlier commands of the same entry.
//!
//! The fold holds what M1 needs of the repository's core tier: its refs, and the `RepoSettings` owner that names the
//! owner's `Authz` chain in `deps`. `Genesis` and `Settings` are later work, so a fold is built with its owner.

use std::collections::{BTreeMap, BTreeSet};

use graftyard_fold::{MemStore, Overlay, Read, TierStore, Tiered, Val, fold_digest, has};
use graftyard_identity::stateless::InstallationClaims;
use graftyard_identity::{
    Access, Actor, AppId, AuthzRead, Credential, CredentialRefusal, Decision, IdentityDep, InstallationId, Jti, Kid,
    Own, PermissionSet, Principal, RepoScope, ScopeSet, UserId, WriteAction, check_credential, credential_chains,
};
use graftyard_raft::{Command, Enc, Ev, Fold, Format, LogEntry, Record, Scratch, TierSet};
use graftyard_types::{
    AccountId, ChainId, CredentialShard, Digest, Index, RepoId, RequestId, SiteSet, Tier, Timestamp, Ulid,
};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::agent::{
    AgentGate, AgentMeta, AgentPolicy, AgentRefusal, AgentRule, ChangedPaths, ProtectedHits, Provenance, SessionId,
    Source, TrailerKey,
};
use crate::blob::BlobRef;
use crate::issues::MergeMethod;
use crate::issues::{
    AssetId, AssetRecord, BranchRule, CheckConclusion, CheckRunUpdate, CheckSource, CheckSuiteUpdate, CommentEvent,
    Consumer, HeadSpec, IssueCapture, IssueChange, IssueNumber, LabelEvent, LfsLockEvent, MergeabilityResult,
    PrCapture, ReleaseRecord, RepoReleaseId, RepoSettings, ReviewEvent, StatusUpdate,
};
use crate::key::R2Key;
use crate::merge::{EngineVersion, TreeDiffDigest};
use crate::pack::{Archived, Compacted, PackId, PackRef, Promoted};
use crate::queue::QueueEvent;
use crate::refs::{Atomicity, ObjectId, RefName, RefUpdate};
use crate::tiers::{RepoTiers, get_rec, ref_key, tier_of};

/// The repository chain's command records. Version 2 adds `Push.agent`; an edge sends it only once `FormatsEnable`
/// has enabled it. No registry of family numbers exists yet (`crates/identity` took 0x10 to 0x13), so 0x20 is this
/// crate's choice.
pub const REPO_FORMAT_V1: Format = Format { family: 0x20, version: 1 };
pub const REPO_FORMAT_V2: Format = Format { family: 0x20, version: 2 };
/// Version 7 is version 2 with an installation token's principal: actor tag 2 (`App`) and credential tag 2
/// (`Stateless`, its claims). Versions 3 to 6 are the other repository commands'. An edge sends it only once
/// `FormatsEnable` has enabled it; a push under a stored token or a session keeps version 1 or 2.
pub const REPO_FORMAT_STATELESS: Format = Format { family: 0x20, version: 7 };
/// AM1-WP2's agent layer: a push that carries `validate`'s `provenance`, `protected`, and `changed`, any principal, and
/// the agent events (`Provenance`, `AgentMeta`, `AgentGate`, `AgentPolicy`, tags 27 to 30) and the `Refused` reason
/// `Agent` (tag 7). An edge sends it only once `FormatsEnable` has enabled it, and a command in an earlier format never
/// produces one of those encodings (`Push::decide`, `IssueCmd::decide`).
pub const REPO_FORMAT_AGENT: Format = Format { family: 0x20, version: 8 };
/// AM1-WP3's tasks: the task commands (`crate::task`), their events `TaskCreated` and `TaskUpdated` (tags 31 and 32),
/// and any command whose installation token carries a `task` claim, whose claims encode it. A superset of 32.8: such a
/// push carries `validate`'s outputs as 32.8 does. Versions 10 and 11 are other packages'. An edge sends it only once
/// `FormatsEnable` has enabled it; a command without a task and without a claim never takes it.
pub const REPO_FORMAT_TASKS: Format = Format { family: 0x20, version: 12 };
/// AM3-WP3's Graftyard-run create (`IssueOp::CreateRun`, `crate::task`): a human writer's `POST .../tasks` without
/// `kind`, which a release that reads only up to 32.26 cannot decode. A superset of 32.12: its entry carries
/// `TaskCreated` as 32.12 does, and its command reads the install's `Authz` for the `graftyard-agent` row. Version 27
/// is the parked `raw-inline` marker's (`decisions/DECISIONS.md`), so this is 32.28. An edge sends it only once
/// `FormatsEnable` has enabled it; every other task command keeps 32.12.
pub const REPO_FORMAT_RUNS: Format = Format { family: 0x20, version: 28 };
/// `rest:repos`' create and delete (branch `m3-repos`): `IssueOp::InitRepo` and `IssueOp::DeleteRepo`, and their
/// events `Created` and `Deleted` (tags 33 and 34). Version 13, after AM1-WP3's 12. An edge sends it only once
/// `FormatsEnable` has enabled it.
pub const REPO_FORMAT_REPOS: Format = Format { family: 0x20, version: 13 };
/// AM1-WP4's leases and `PathSet`: the lease commands (`crate::lease`) and their events `LeaseAcquire`, `LeaseRenew`,
/// and `LeaseRelease` (tags 35 to 37), and `PathSet` (38); tags 33 and 34 are 32.13's `Created` and `Deleted`. A
/// superset of 32.12: a push or issue command the edge marks `leases` (`Push::leases`, `IssueCall::leases`) encodes as
/// 32.12 does and may write those events, and a push stores a per-ref `Leased` refusal. Version 13 is another
/// package's. An edge sends it only once `FormatsEnable` has enabled it; a command without the mark never takes it, so
/// every earlier form keeps its bytes.
pub const REPO_FORMAT_LEASES: Format = Format { family: 0x20, version: 14 };
/// AM3-WP3's fork mode (`decisions/DECISIONS.md`, "`fork-mode`"): a push to a workspace fork under a token with a
/// `task` claim carries the base owner's account (`Push::base_owner`), so `deps` reads the base's chain and its
/// owner's `Authz`, and `decide` judges the task, the policy and the leases on the base's rows. Laid out as 32.14,
/// with the base owner after the task claim, and a superset of it: the push may write `PathSet` and store `Leased`. A
/// Graftyard-run create under `agents_workspace: Fork` takes it too (`IssueCall::fork_mode`). Main's highest
/// repository format plus one (`format-order`). An edge sends it only once `FormatsEnable` has enabled it.
pub const REPO_FORMAT_FORK_MODE: Format = Format { family: 0x20, version: 39 };
/// AM3-WP6's audit mark (`Push::audit`): a wrapper around any other push form, laid out as this format, then the
/// inner form's own format (family, version), then one flags byte (bit 0: the request sent
/// `X-Graftyard-Agent-Session`), then the inner form's bytes unchanged. A marked push's entry carries
/// `RepoEvent::Audit` (tag 56, main's last plus one: 55 is AM4-WP2's `InsightVerdict`) after its `Refs`, which the
/// repository `Audit` consumer streams with GHES 3.22's agent fields (`crate::audit`). The lead's number
/// (`format-order`): 32.47 is `crate::merge::REPO_FORMAT_RULES`, and 32.48 to 32.50 are held by AM4-WP2
/// (`crate::insights::REPO_FORMAT_INSIGHTS`), M7-WP12 and M7-WP6. An edge sends it only once `FormatsEnable` has
/// enabled it, so every push without the mark keeps its bytes.
pub const REPO_FORMAT_AUDIT: Format = Format { family: 0x20, version: 55 };
/// `fanout` (`design/DESIGN.md`, Shape, `NetworkLoad` and `fanout`): `RepoEvent::Fanout`, tag 39, which a network
/// group's leader records itself when k changes. No client command carries it, so every earlier form keeps its bytes.
pub const REPO_FORMAT_FANOUT: Format = Format { family: 0x20, version: 15 };
/// `roll-up`: `RepoEvent::Compacted`, tag 47, which only a leader of this release records itself
/// (`crate::log_archive`).
pub const REPO_FORMAT_ROLLUP: Format = Format { family: 0x20, version: 25 };
/// M6-WP2's pushes over SSH: a push whose principal's credential is an SSH key (credential tag 3, its fingerprint).
/// Laid out as 32.8 (the `validate` outputs, any principal), with no task claim and no lease mark: a push over SSH
/// keeps no `PathSet` and stores no `Leased` refusal [inference: leases are AM1-WP4's HTTPS agent path]. An edge sends
/// it only once `FormatsEnable` has enabled it; a push under any other credential never takes it.
pub const REPO_FORMAT_SSH: Format = Format { family: 0x20, version: 26 };
/// M7-WP11's `rest:git` writes (`design/SHARED.md`, `rest:git`): a push with no ref update that carries a pack, the
/// objects a `POST /git/blobs`, `trees`, `commits`, or `tags` wrote, which `decide` records as `Refs` with no update so
/// `packs_of` carries the pack to every shard. Laid out as 32.12 (any principal, its task claim). Before it such a
/// push could not be built (the edge drops a push of no command's pack), and a 32.44 push is never anything else, so
/// every earlier form keeps its bytes. The merge rules' plan fields are `crate::merge::REPO_FORMAT_RULES`'s. An edge
/// sends it only once `FormatsEnable` has enabled it.
pub const REPO_FORMAT_OBJECTS: Format = Format { family: 0x20, version: 44 };
/// BM-5's deliberately unreadable format: a push laid out as 32.2 under any principal 32.2 carries, which no product
/// release reads (`Push::test_format`). Only a test-faults edge sends it (`FORCE_FORMAT`), and only a site built with
/// the `test-format` feature reads it, so a site day onto such a build writes entries the other sites refuse.
pub const REPO_FORMAT_TEST: Format = Format { family: 0x20, version: 0xfff0 };
/// M7-WP13 (`decisions/DECISIONS.md`, "`site-admin`"): `RepoEvent::SiteAdmin` (tag 53), a site admin's issue command
/// (`Actor::SiteAdmin`, `IssueOp::UnlockRepo`, and any write under an unlock), and the finisher's `Lifecycle` undelete.
/// Its tag and version are the next after main's newest when it merged (32.46, `crate::gc::REPO_FORMAT_GC`, tag 52), so no
/// entry of an older format can carry it. A member that cannot read it refuses it before it commits, and the edge sends it only
/// once `FormatsEnable` enabled it.
pub const REPO_FORMAT_SITE_ADMIN: Format = Format { family: 0x20, version: 46 };
/// The format a scratch view (`RepoScratch`, `crate::issue_ops::RepoView`) writes events at: the newest. `decide`
/// sees the entry's format only once its last command is in, and `verify` writes stored entries above `applied` at the
/// checked entry's time, not theirs. Only `promoted_log` depends on the format (F88), and only `check_compacted`
/// reads it in a scratch view: a leader builds a roll from its applied fold, which logs only 32.25 promotions.
pub const SCRATCH_FORMAT: Format = REPO_FORMAT_ROLLUP;

/// At most this many ref updates in one `--atomic` push [guess at GitHub's own limit].
pub const ATOMIC_REFS_MAX: usize = 10_000;

/// The design's `PushOptions`: `git push -o` values, in order.
pub type PushOptions = Vec<Box<str>>;

/// SHARED's `Push`. `actor` is the authenticated caller; `credential()` comes from it. `request` is the edge's id for
/// the client request. `provenance`, `protected`, and `changed` come from the git cache's `validate`. They are empty
/// in formats 1, 2, and 7, which carry them as counts of zero, and only format 8 (`REPO_FORMAT_AGENT`) carries any.
#[derive(Clone, Debug, PartialEq)]
pub struct Push {
    pub updates: Vec<RefUpdate>,
    pub atomicity: Atomicity,
    pub pack: Option<PackRef>,
    pub actor: Principal,
    pub options: PushOptions,
    pub request: RequestId,
    /// The client's `agent=` capability. Format 2 and later.
    pub agent: Option<Box<str>>,
    pub provenance: Vec<Provenance>,
    pub protected: Vec<ProtectedHits>,
    pub changed: Vec<ChangedPaths>,
    /// Format 32.14 (`REPO_FORMAT_LEASES`): the edge enabled it, so the push's entry may carry `PathSet` and a
    /// `Leased` refusal. Not encoded: the format tag carries it.
    pub leases: bool,
    /// Format `REPO_FORMAT_TEST` (BM-5): set only by a test-faults edge, on a push 32.2 could carry. Not encoded: the
    /// format tag carries it.
    pub test_format: bool,
    /// Format 32.39 (`REPO_FORMAT_FORK_MODE`): the base repository's owner, for a push to a workspace fork under a
    /// token with a `task` claim, as the edge read it from the fork's `fork` row and the base's `RepoOwner`.
    /// `decide` checks it against the base's own `settings` row.
    pub base_owner: Option<AccountId>,
    /// Format 32.55 (`REPO_FORMAT_AUDIT`): the edge enabled it, so the push's entry carries `RepoEvent::Audit`. Not
    /// encoded but through 32.55's wrapper, which carries it around the inner form.
    pub audit: Option<AuditMark>,
    /// Format 32.53 (`crate::gc::REPO_FORMAT_GC_GUARD`): the chain index the disk that validated the push had caught
    /// up to (the shard's `x-graft-walked`), which `decide` holds against `crate::gc::expired_at`. Encoded through
    /// 32.53's wrapper around the inner form, inside 32.55's when the push carries both.
    pub walked: Option<Index>,
}

/// What a 32.55 push carries beyond its inner form: whether the request sent `X-Graftyard-Agent-Session`, which
/// marks the actor an agent for audit and grants nothing (`crate::agent::admit_class`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuditMark {
    pub session_header: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RejectReason {
    /// The ref's value is not the push's old value: git prints `fetch first`.
    Stale,
    /// Branch rules are Milestone 2; nothing produces this yet.
    NonFastForward,
    /// `refs/pull/` is the host's: GitHub answers `deny updating a hidden ref`.
    Hidden,
    TooManyRefs,
    /// An `AllOrNothing` push in which another ref failed. Not in the design's `RejectReason`, which has no reason for
    /// the refs that would have passed.
    Atomic,
    /// The name and an existing ref (or another ref of the same push) are a directory and a file of each other, such as
    /// `refs/heads/a` and `refs/heads/a/b`: git's refs cannot hold both, so the shard's repository could not either.
    /// Not in the design's `RejectReason`. Found by git's t5541 #20 (`tests/m1/results/m1-wp6.md`).
    NameConflict,
    /// Every ref of an `AllOrNothing` push in which a ref hit a `NameConflict`: upstream receive-pack finds those only
    /// when it commits the transaction, and then reports `atomic transaction failed` on every ref (t5541 #20).
    AtomicTransaction,
    /// An agent rule (`crate::agent`), with the text that names the allowed prefix or the protected path. Only a
    /// format-8 push stores one; an earlier format's is refused whole (`PushErr::Agent`).
    Agent(AgentRefusal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RefOutcome {
    Ok,
    Rejected(RejectReason),
}

/// One `RefOutcome` per update, in the push's order, with its ref, so `report_status` needs only the `Acked`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushOut {
    pub refs: Vec<(RefName, RefOutcome)>,
}

impl PushOut {
    pub fn outcomes(&self) -> Vec<RefOutcome> {
        self.refs.iter().map(|(_, o)| o.clone()).collect()
    }
}

/// A refusal of the whole command. Nothing is applied and no `request` row is written, so a re-send is decided again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushErr {
    /// 401.
    Unauthorized(CredentialRefusal),
    /// 403 (404 for a private repository is the renderer's call).
    Forbidden,
    /// An atomic push over `ATOMIC_REFS_MAX`. The edge refuses these before `commit`.
    TooManyRefs { got: usize },
    /// The same ref twice in one push.
    Duplicate(RefName),
    /// An agent rule refused a push whose format cannot store a per-ref agent reason, or the push lacks the
    /// `validate` outputs its class needs (`AgentRule::Reclass`). Nothing is applied.
    Agent(AgentRefusal),
    /// GC's push guard (`Push::walked`): the disk that validated the push was behind the chain's newest expiring
    /// `Collect`. A re-send validated after the shard's rehydrate goes through.
    GcBehind { walked: Index, expired: Index },
}

/// Wire tags: postcard stores and sends the variants by position, JSON by name (`crates/git/tests/wire_tags.golden`).
/// Add a variant only at the end: never insert, remove, reorder, or rename one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepoEvent {
    /// SHARED's `Refs { push, actor, updates, pack }`: one push's applied updates and the pack that carries their
    /// objects. `push` is its request id, and `actor` the account, which is all the fold reads of the `Actor`.
    Refs {
        push: RequestId,
        actor: Option<AccountId>,
        updates: Vec<RefUpdate>,
        pack: Option<PackRef>,
    },
    /// The refs one push's `decide` refused, each with its reason, so a re-send answered from the push's `request`
    /// row reports that reason (`Push::replay`) and not `Stale`. It changes no ref, and a consumer of `Refs` skips it.
    /// Not in SHARED's event list; found by git's t5541 #20 (`tests/m1/results/m1-wp8.md`).
    Refused {
        push: RequestId,
        refs: Vec<(RefName, RejectReason)>,
    },
    /// The design's `EntryBody::Promoted`: the objects of every inline pack in `from..=to` packed into one stored pack
    /// by the network's home shard, committed by the leader in an entry of its own with no request
    /// (`graftyard_raft::Member::record`). Ranges follow each other from index 1, and the pack is always stored.
    Promoted(Promoted),
    /// The design's `EntryBody::Archived`: the entries `from..=to` are in the archive object `key`, put create-only in
    /// two buckets, so members truncate their logs through `to` once they can HEAD it in two. It never runs past the
    /// last `Promoted`, and ranges follow each other from index 1.
    Archived(Archived),
    // Milestone 2 (`design/SHARED.md`, "Event types" and "Issues and pull requests"). Tags 4 onward, in this order;
    // each payload encodes by `graftyard_fold::canon`. `crate::tiers::tier_of` gives each its tiers.
    IssueOpened {
        n: IssueNumber,
        capture: IssueCapture,
    },
    PrOpened {
        n: IssueNumber,
        head: HeadSpec,
        base: RefName,
        capture: PrCapture,
    },
    PrClosed {
        n: IssueNumber,
        final_head: ObjectId,
    },
    IssueChanged {
        n: IssueNumber,
        change: IssueChange,
        actor: Option<AccountId>,
    },
    Comment(CommentEvent),
    Review(ReviewEvent),
    Labels(LabelEvent),
    Rule(BranchRule),
    Settings(RepoSettings),
    /// A required conclusion for `sha`. `conclusion: None` is a queued or in-progress run or a pending status, so a
    /// re-run blocks a merge again. For one (sha, name, source), the highest `version` wins.
    RequiredCheck {
        sha: ObjectId,
        name: Box<str>,
        source: CheckSource,
        version: u64,
        conclusion: Option<CheckConclusion>,
    },
    CheckRun(CheckRunUpdate),
    CheckSuite(CheckSuiteUpdate),
    Status(StatusUpdate),
    /// Metadata, plus Core when `tag` is set: publishing a release whose tag does not exist creates the tag in the same
    /// entry. `record: None` deletes the release.
    Release {
        id: RepoReleaseId,
        record: Option<ReleaseRecord>,
        tag: Option<RefUpdate>,
        actor: Option<AccountId>,
    },
    /// Metadata. Committed by the upload after the bytes are a `DurableBlob`. `asset: None` deletes it.
    ReleaseAsset {
        release: RepoReleaseId,
        id: AssetId,
        asset: Option<AssetRecord>,
        actor: Option<AccountId>,
    },
    /// Metadata. Committed by the LFS `verify` action after the bytes are a `DurableBlob`; the batch API answers a
    /// download from these rows.
    LfsObject {
        blob: BlobRef,
        actor: Option<AccountId>,
    },
    /// Metadata [inference: SHARED's `RepoEvent` lists `LfsLock` but its `tier_of` names no tier; a lock gates no git
    /// operation here, since the server does not refuse a push to a locked path, so Core does not need it].
    LfsLock(LfsLockEvent),
    /// Core. One lazy test merge of pull request `n` (SHARED, "Event types"): `apply` records the `Mergeability` and
    /// moves `refs/pull/N/merge` to the merge commit, or deletes it on a conflict. `pack` holds the merge commit's
    /// objects, so every shard can serve the ref.
    TestMerged {
        n: IssueNumber,
        base: ObjectId,
        head: ObjectId,
        result: MergeabilityResult,
        pack: Option<PackRef>,
    },
    /// Core. A consumer's cursor on this chain: every event at or below `through` is handled. It commits in the same
    /// entry as the work it covers (`crate::prsync`), so the position is the group's and survives a leader change.
    /// Not in SHARED's event list, which names cursors but no event that moves one [inference].
    ConsumerCursor {
        consumer: Consumer,
        through: Index,
    },
    /// Both tiers. SHARED's `Merged`: pull request `n` merged at `head`, `base` moving the base branch from the
    /// pre-merge tip to the merge commit, `also` the head branch's deletion. `by` is who merged, which `PrState::Merged`
    /// records [inference: SHARED's `Merged` has no actor field, but its `PrState::Merged` names one] (M2-WP3,
    /// `crate::merge`).
    Merged {
        n: IssueNumber,
        base: RefUpdate,
        head: ObjectId,
        method: MergeMethod,
        also: Vec<RefUpdate>,
        pack: Option<PackRef>,
        verified: TreeDiffDigest,
        engine: EngineVersion,
        by: UserId,
    },
    /// Core. SHARED's `Queue`: the merge queue's events (`crate::queue`).
    Queue(QueueEvent),
    /// Core. An outside collaborator's permission, or `None` to remove it (M3-WP3). Never written for a current
    /// member of an org owner: that is a `Grant` on the org's `Authz` chain.
    Collaborator {
        who: AccountId,
        permission: Option<graftyard_identity::RepoPermission>,
    },
    /// Core. An invitation to become an outside collaborator. Accepting it appends `Collaborator` in the same entry.
    Invitation(graftyard_identity::InvitationEvent),
    // AM1-WP2, format 32.8: tags 27 to 30.
    /// Metadata. The provenance of a format-8 push's applied refs, in the push's entry (`crate::agent::link`).
    Provenance {
        push: RequestId,
        list: Vec<Provenance>,
    },
    /// Core. Pull request `n` was opened by an `AgentApp`'s credential, in the `PrOpened`'s entry. It keeps
    /// `AgentMeta.app` (all of it) in the core `agent_meta` row beside `pull_head`, so `Merge` reads it.
    AgentMeta {
        n: IssueNumber,
        meta: AgentMeta,
    },
    /// Core, in the APPROVE review's entry.
    AgentGate(AgentGate),
    /// Core. The repository's agent policy, whole.
    AgentPolicy(AgentPolicy),
    // AM1-WP3, format 32.12: tags 31 and 32.
    /// Core and Metadata, as `PrOpened`: the task's core row and its metadata row (`crate::task`).
    TaskCreated(crate::task::AgentTask),
    /// Core, always, because the core row keeps when the task last changed (TASK_IDLE), and Metadata too when it sets
    /// `pr` or `summary`. `state` is a new state the task's App set, a cancel, or a derived state (`Cancelled` after
    /// its installation went, `TimedOut` after TASK_IDLE) that the task's next command records.
    TaskUpdated {
        session: SessionId,
        state: Option<crate::task::TaskApiState>,
        pr: Option<IssueNumber>,
        summary: Option<Box<str>>,
        actor: crate::task::TaskActor,
    },
    // Format 32.13 (`crate::issue_ops::call::REPO_FORMAT_REPOS`): tags 33 and 34.
    /// Core. The repository was created over REST or GraphQL (`IssueOp::InitRepo`), in the entry that writes its first
    /// `Settings`: the core `created` row keeps the entry's time, which GHES's `created_at` reads. Not in SHARED's
    /// event list, which has no creation time for a repository [inference].
    Created {
        actor: Option<AccountId>,
    },
    /// Core. SHARED's `Deleted { retain_until, actor }`: the repository was deleted and is kept until `retain_until`.
    /// The core `deleted` row then refuses every client write on the chain.
    Deleted {
        retain_until: Timestamp,
        actor: Option<AccountId>,
    },
    // AM1-WP4, format 32.14: tags 35 to 38 (33 and 34 are 32.13's `Created` and `Deleted`).
    /// Core. `granted` is the entry's `at`. `plan` is the draft pull request whose `graftyard-plan` block declared it
    /// (the design's `plan_block: bool`, with the number its liveness reads).
    LeaseAcquire {
        lease: crate::lease::Lease,
        plan: Option<IssueNumber>,
    },
    /// Core. Changes only `expires`.
    LeaseRenew {
        id: crate::lease::LeaseId,
        expires: Timestamp,
    },
    /// Core.
    LeaseRelease {
        ids: SmallVec<[crate::lease::LeaseId; 4]>,
        by: crate::lease::ActorId,
    },
    /// Metadata, in the push's entry: one row per ref, deleted when the ref's pull request closes.
    PathSet(crate::agent::PathSet),
    // Format 32.15 (`REPO_FORMAT_FANOUT`): tag 39.
    /// Core. The k both warm sites hold for the network (`crate::shard::fanout`), committed by the network group's
    /// leader in an entry of its own with no request, only when k changes. Its core `fanout` row is what a shard's
    /// `ranges` read answers.
    Fanout {
        k: u8,
    },
    // M4-WP1, format 32.16 (`crate::hooks::REPO_FORMAT_HOOKS`): tags 40 and 41.
    /// Core. SHARED's `Hook { id, record, actor }`, plus `created`, which `decide` sets for a hook that had no row,
    /// so the `Webhooks` consumer pings a new hook and not an edited one. `record: None` deletes it.
    Hook {
        id: crate::hooks::HookId,
        record: Option<crate::hooks::HookRecord>,
        actor: Option<AccountId>,
        created: bool,
    },
    /// Core. The `Webhooks` consumer's `HookCursor` on this chain, written only by `HookCursorCmd`.
    HookCursor(crate::hooks::HookCursor),
    // M4-WP2, format 32.19 (`crate::watch::REPO_FORMAT_WATCH`): tag 42.
    /// Metadata. The `Counts` consumer's watcher rows (`crate::watch`), each newer than the row it replaces.
    Watchers(Vec<crate::watch::WatcherUpdate>),
    // Format 32.20 (`crate::split::REPO_FORMAT_SPLIT`): tag 43.
    /// A metadata split's steps (`crate::split`), which only the parent's or the child's leader records itself.
    Split(crate::split::SplitEntry),
    // M4-WP3, format 32.23 (`crate::secrets::REPO_FORMAT_SECRETS`): tags 44 and 45.
    /// Core. SHARED's repository or environment secret: the sealed bytes the client sent. `record: None` deletes it.
    ActionsSecret {
        scope: graftyard_identity::sealed::SecretScope,
        name: graftyard_identity::sealed::ActionsName,
        record: Option<graftyard_identity::sealed::SecretRecord>,
        actor: Option<AccountId>,
    },
    /// Core. SHARED's repository or environment variable. `record: None` deletes it.
    ActionsVariable {
        scope: graftyard_identity::sealed::SecretScope,
        name: graftyard_identity::sealed::ActionsName,
        record: Option<graftyard_identity::sealed::VariableRecord>,
        actor: Option<AccountId>,
    },
    // R24, format 32.24 (`crate::workflow_job::REPO_FORMAT_WORKFLOW_JOB`): tag 46.
    /// Metadata. One Actions job's `workflow_job` step, which `RunOwner` appends (`crate::workflow_job`).
    WorkflowJob(crate::workflow_job::WorkflowJobUpdate),
    // roll-up, format 32.25 (`REPO_FORMAT_ROLLUP`): tag 47.
    /// Core. A roll of the chain's oldest consecutive promoted packs (`crate::pack::Compacted`), committed by the
    /// leader in an entry of its own; `verify` checks it against the fold's `promoted_log`.
    Compacted(crate::pack::Compacted),
    // F20, format 32.30 (`crate::issue_ops::call::REPO_FORMAT_ASSIGN`): tag 48.
    /// Metadata. The agent block's `Assigned`: issue `n`'s assignees after it opened, each an account or an App's bot
    /// account (`AppId::bot`). `actor` is who changed them, an App's bot for an installation token.
    Assigned {
        n: IssueNumber,
        add: SmallVec<[AccountId; 2]>,
        remove: SmallVec<[AccountId; 2]>,
        actor: Option<AccountId>,
    },
    // AM3-WP3's host pause, format 32.33 (`crate::issue_ops::call::REPO_FORMAT_HOST_PAUSE`): tag 49.
    /// Core and Metadata. The agent block's `TaskResumed`: a writer's `Assign` that adds the controller's bot clears a
    /// paused Graftyard-run task of the issue in the same command, so the task reads `queued` (Core) and its `snapshot`
    /// is the index the entry follows (Metadata).
    TaskResumed {
        session: SessionId,
        snapshot: graftyard_types::Index,
    },
    // AM3-WP2a, format 32.34 (`crate::issue_ops::call::REPO_FORMAT_FORKS`): tag 50.
    /// Core. SHARED's `Genesis { owner, network, name, fork_of }`: the chain's first event for a fork, appended by
    /// whoever first touches it after `ForkAdded` (`design/SHARED.md`, "Multi-chain operations", Fork). `fork_of` is
    /// the repository forked and the index of its chain the fork was cut at. A root's chain is created by `InitRepo`
    /// and holds no `Genesis` row; a `Genesis` whose network is the chain's own id writes nothing.
    Genesis {
        owner: AccountId,
        network: graftyard_types::NetworkId,
        name: graftyard_identity::RepoName,
        fork_of: Option<(RepoId, Index)>,
    },
    // Milestones, format 32.37 (`crate::issue_ops::call::REPO_FORMAT_MILESTONES`): tag 51.
    /// Metadata. A milestone defined or deleted, or an issue's milestone set (`crate::tiers`, the `milestone`,
    /// `issue_milestone` and `milestone_issue` tables).
    Milestones(crate::issues::MilestoneEvent),
    // M7-WP12's object GC (`crate::gc::REPO_FORMAT_GC`): tag 52.
    /// Core. GC's start on this chain, which turns on `ref_log`, or one GC run (`crate::gc`), committed by the leader in
    /// an entry of its own.
    Gc(crate::gc::GcEvent),
    // M7-WP13, format 32.46 (`REPO_FORMAT_SITE_ADMIN`): tag 53, in merge order (the next after main's last).
    /// Core. A site admin's audited action on the repository, naming the admin and why (`design/SHARED.md`, "Identity
    /// and tokens", `SiteAdmin`): an `Unlock` until `until`, a `Bypass` write under it, in the same entry as the write,
    /// with the unlock's reason and `until`, or an `Undelete`, which clears the chain's `Deleted` tombstone. Each is a
    /// row of `site_admin_log`, and an `Unlock` the admin's `site_unlock` row.
    SiteAdmin {
        admin: AccountId,
        action: crate::issues::SiteAdminAction,
        reason: Box<str>,
        until: Option<Timestamp>,
    },
    // M7-WP11's merge rules, format `crate::merge::REPO_FORMAT_RULES`: tag 54.
    /// Core. Who pushed pull request `n`'s head `head`, from the push's `Refs`, which `PrSync` recorded while `head`
    /// was still the head (`crate::prsync::PrSync::pushers`). The last-push rule reads it (`pull_pusher`).
    LastPush {
        n: crate::issues::IssueNumber,
        head: crate::refs::ObjectId,
        pusher: Option<AccountId>,
    },
    // AM4-WP2, format `crate::insights::REPO_FORMAT_INSIGHTS`: tag `crate::insights::INSIGHT_TAG`.
    /// Core. One ref's `InsightVerdict` row; its check runs and labels ride the same entry as their own events.
    InsightVerdict(crate::insights::InsightVerdict),
    // AM3-WP6, format 32.55 (`REPO_FORMAT_AUDIT`): tag 56, in merge order.
    /// Core, log-only: the fold writes no row. Who a marked push's `Refs` was, as GHES 3.22's audit log names it
    /// (`crate::audit`), right after that `Refs` in the same entry.
    Audit(crate::audit::AuditActor),
    // M7-WP6, format `crate::import::REPO_FORMAT_IMPORT`: tag `crate::import::IMPORT_TAG`.
    /// Both tiers. The design's `EntryBody::Imported(ImportBatch)`, as a repository event like `Split` and `Promoted`:
    /// one step of an import (`crate::import`). Its items' events apply at their `created`, and no consumer that fires
    /// a hook, run or notice acts on it.
    Imported(crate::import::ImportBatch),
    // F254, format `crate::import::REPO_FORMAT_IMPORT_BLOBS`: tag `crate::import::ATTACHMENT_TAG`.
    /// Metadata. A file attached to an issue, a pull request, or a comment on one, which only an import's `Items` step
    /// carries (`crate::import::Attachment`).
    Attachment(crate::import::Attachment),
}

impl RepoEvent {
    /// The ref updates the event applies, in order: a `Refs`'s, a `Release`'s tag, a `Merged`'s base and then `also`,
    /// a `Queue` event's queue refs, an import's items' refs, and none for a `Refused`.
    pub fn updates(&self) -> Vec<&RefUpdate> {
        match self {
            RepoEvent::Refs { updates, .. } => updates.iter().collect(),
            RepoEvent::Imported(b) => b.items.iter().flat_map(|i| i.event.updates()).collect(),
            RepoEvent::Release { tag: Some(t), .. } => vec![t],
            RepoEvent::Merged { base, also, .. } => std::iter::once(base).chain(also).collect(),
            RepoEvent::Queue(q) => q.refs().iter().collect(),
            _ => Vec::new(),
        }
    }

    /// Every ref the event sets (`Some`) or deletes (`None`) in the core tier's `ref` table, in the order `apply`
    /// writes them: `updates`, and a `TestMerged`'s `refs/pull/{n}/merge`. What a git cache shard's catch-up applies
    /// from the entries it reads, so it never reads the whole ref set to stay current.
    pub fn ref_changes(&self) -> Vec<(RefName, Option<ObjectId>)> {
        match self {
            RepoEvent::TestMerged { n, result, .. } => vec![(
                crate::tiers::merge_ref(*n),
                match result {
                    crate::issues::MergeabilityResult::Clean { merge } => Some(*merge),
                    crate::issues::MergeabilityResult::Conflict { .. } => None,
                },
            )],
            _ => self.updates().into_iter().map(|u| (u.name.clone(), u.new)).collect(),
        }
    }
}

/// An entry's ref changes in order, as `LogPacks::refs` carries them: name and new oid in hex, `None` for a delete.
pub fn entry_ref_changes(evs: &[RepoEvent]) -> Vec<(String, Option<String>)> {
    evs.iter().flat_map(RepoEvent::ref_changes).map(|(n, o)| (n.display(), o.map(|o| o.hex()))).collect()
}

/// The most refs one paged ref read answers (`RepoFold::refs_page`, `crate::group::refs_read`): about 80 bytes of JSON
/// a ref, so a page stays under 1 MB whatever the repository's ref count. `repo:65536` holds 571,872 refs, and its
/// whole set in one reply ran the leader out of memory (`tests/m3/results/wire-fix.md`).
pub const REFS_PAGE_MAX: usize = 10_000;

/// The repository chain's fold: its two tiers (`design/SHARED.md`, "Folds"; `crate::tiers`). The core tier's `ref`
/// table is the only copy of the refs: `Push` decides on it and a `fresh` read answers from it, so a push and a pull
/// request's head read one source. `repo` and `owner` are what every member knows without the log; the owner names the
/// `Authz` chain in `deps` until a `Settings` entry names another.
///
/// The tiers are stores the fold owns: `MemStore` in tests, and in a site member handles on its SQLite tables, which
/// clone as handles on the same tables (`graftyard_fold::TierStore`). Until the metadata tier is `loaded`, the fold
/// applies the core tier alone, and a core request never waits for the metadata tier.
#[derive(Clone, Debug)]
pub struct RepoFold {
    pub repo: Option<RepoId>,
    pub owner: Option<AccountId>,
    pub core: Box<dyn TierStore>,
    pub meta: Box<dyn TierStore>,
    /// The repository's metadata child group (`ChainId::RepoMeta`, `crate::split`), not the repository's own chain.
    pub child: bool,
}

impl Default for RepoFold {
    fn default() -> RepoFold {
        RepoFold {
            repo: None,
            owner: None,
            core: Box::new(MemStore::of(crate::tiers::CORE)),
            meta: Box::new(MemStore::of(crate::tiers::METADATA)),
            child: false,
        }
    }
}

/// Two folds are equal when their tiers hold the same rows: the same `fold_digest` per tier.
impl PartialEq for RepoFold {
    fn eq(&self, o: &RepoFold) -> bool {
        let meta = |f: &RepoFold| f.meta.loaded().then(|| fold_digest(&*f.meta, Tier::Metadata));
        (self.repo, self.owner, self.child) == (o.repo, o.owner, o.child)
            && fold_digest(&*self.core, Tier::Core) == fold_digest(&*o.core, Tier::Core)
            && meta(self) == meta(o)
    }
}

impl RepoFold {
    pub fn new(repo: RepoId, owner: AccountId) -> RepoFold {
        RepoFold { repo: Some(repo), owner: Some(owner), ..RepoFold::default() }
    }

    /// A fold over tiers a host holds.
    pub fn with_tiers(
        repo: Option<RepoId>,
        owner: Option<AccountId>,
        core: Box<dyn TierStore>,
        meta: Box<dyn TierStore>,
    ) -> RepoFold {
        RepoFold { repo, owner, core, meta, child: false }
    }

    /// The tiers' chain-specific half. A fold with no repository (the CLI's latency probe) uses repository 0.
    pub fn tiers(&self) -> RepoTiers {
        RepoTiers {
            repo: self.repo.unwrap_or(RepoId(graftyard_types::DbId(0))),
            owner: self.owner.unwrap_or(AccountId(graftyard_types::DbId(0))),
        }
    }

    pub fn get(&self, name: &RefName) -> Option<ObjectId> {
        get_rec(&*self.core, "ref", &[ref_key(name)])
    }

    /// Every ref, in name order.
    pub fn refs(&self) -> Vec<(RefName, ObjectId)> {
        self.core
            .prefix("ref", &[])
            .into_iter()
            .filter_map(|(k, v)| match (k.first(), v.first()) {
                (Some(Val::Blob(n)), Some(Val::Blob(o))) => {
                    Some((RefName::parse(n).ok()?, postcard::from_bytes(o).ok()?))
                }
                _ => None,
            })
            .collect()
    }

    /// One page of a paged ref read: at most `limit` refs whose names start with `prefix`, in name order, after the
    /// name `after` (from the first when `None`), and whether more follow. It reads at most `limit + 2` rows of the
    /// core tier, so its cost does not grow with the repository's ref count.
    pub fn refs_page(&self, prefix: &[u8], after: Option<&[u8]>, limit: usize) -> (Vec<(RefName, ObjectId)>, bool) {
        let start = match after {
            Some(a) if a >= prefix => a,
            _ => prefix,
        };
        let rows = self.core.scan("ref", &[Val::Blob(start.into())], limit + 2);
        let mut refs = rows
            .into_iter()
            .filter_map(|(k, v)| match (k.first(), v.first()) {
                (Some(Val::Blob(n)), Some(Val::Blob(o))) => Some((n.clone(), o.clone())),
                _ => None,
            })
            .filter(|(n, _)| Some(&**n) != after)
            .take_while(|(n, _)| n.starts_with(prefix))
            .filter_map(|(n, o)| Some((RefName::parse(&n).ok()?, postcard::from_bytes(&o).ok()?)));
        let page: Vec<(RefName, ObjectId)> = refs.by_ref().take(limit).collect();
        (page, refs.next().is_some())
    }

    /// Whether the core tier holds more than `max` refs, read in at most `max + 1` rows.
    pub fn refs_over(&self, max: usize) -> bool {
        self.core.scan("ref", &[], max + 1).len() > max
    }

    pub fn promoted(&self) -> Option<Promoted> {
        get_rec(&*self.core, "promoted", &[])
    }

    pub fn promoted_from(&self, from: Index) -> Option<Promoted> {
        get_rec(&*self.core, "promoted_log", &[Val::Int(from.0 as i64)])
    }

    /// Every committed roll, in the order of the promotion ranges it consumed.
    pub fn compactions(&self) -> Vec<Compacted> {
        compactions(&*self.core)
    }

    /// Every promoted pack a committed roll consumed.
    pub fn consumed(&self) -> BTreeSet<PackId> {
        self.compactions().into_iter().flat_map(|c| c.consumed).collect()
    }

    /// The end of the newest committed roll's range, or 0 before any roll.
    pub fn rolled_to(&self) -> Index {
        Index(self.compactions().into_iter().map(|c| c.to.0).max().unwrap_or(0))
    }

    pub fn archived(&self) -> Option<Archived> {
        get_rec(&*self.core, "archived", &[])
    }

    /// The owner whose `Authz` chain gates the repository: `RepoSettings.owner` once a `Settings` entry committed.
    pub fn authz_owner(&self) -> Option<AccountId> {
        get_rec::<RepoSettings>(&*self.core, "settings", &[]).map(|s| s.owner).or(self.owner)
    }

    /// The enterprise whose `Authz` chain `deps` also reads: `RepoSettings.enterprise`, none before a `Settings`.
    pub fn authz_enterprise(&self) -> Option<AccountId> {
        get_rec::<RepoSettings>(&*self.core, "settings", &[]).and_then(|s| s.enterprise)
    }

    /// The first index still in the chain's log (`ChainLog::first_index`).
    /// The k the group's leader last committed for the network (`RepoEvent::Fanout`), 1 before any.
    pub fn fanout_k(&self) -> u8 {
        get_rec::<u8>(&*self.core, "fanout", &[]).unwrap_or(1)
    }

    pub fn first_index(&self) -> Index {
        Index(self.archived().map_or(0, |a| a.to.0) + 1)
    }

    /// Applies one committed entry to the core tier, and to the metadata tier when it is loaded. A tier refuses an
    /// entry that does not follow its own `applied`; that is a host bug, so it panics as `GroupFold::apply` does.
    pub fn apply_core(&mut self, e: &LogEntry<RepoEvent>) {
        let t = self.tiers();
        graftyard_fold::apply(&t, &mut *self.core, Tier::Core, e).expect("core tier applies the next entry");
    }

    /// A metadata child's tier is its parent's snapshot, restored once (`crate::split`): no entry of its own log
    /// writes it.
    pub fn apply_meta(&mut self, e: &LogEntry<RepoEvent>) {
        let t = self.tiers();
        if self.meta.loaded() && !self.child {
            graftyard_fold::apply(&t, &mut *self.meta, Tier::Metadata, e)
                .expect("metadata tier applies the next entry");
        }
    }
}

/// Every roll in `core`, including any written earlier in the entry when `core` is a scratch overlay.
fn compactions(core: &(impl Read + ?Sized)) -> Vec<Compacted> {
    core.scan("compacted", &[], usize::MAX)
        .into_iter()
        .map(|(_, row)| match row.first() {
            Some(Val::Blob(b)) => postcard::from_bytes(b).expect("a fold row this release wrote"),
            _ => panic!("row compacted has no record"),
        })
        .collect()
}

/// The chain's stored pack set a GC run may consume: its promotions no roll consumed, its rolls' produced packs, the
/// last `Collect`'s live pack and its cruft generations, minus every pack an earlier `Collect` consumed.
pub fn gc_packs(core: &(impl Read + ?Sized)) -> Vec<PackId> {
    let rolls = compactions(core);
    let consumed: BTreeSet<PackId> = rolls.iter().flat_map(|c| c.consumed.iter().copied()).collect();
    let promoted = core.scan("promoted_log", &[], usize::MAX).into_iter().filter_map(|(_, row)| match row.first() {
        Some(Val::Blob(b)) => postcard::from_bytes::<Promoted>(b).ok()?.pack.stored_id(),
        _ => None,
    });
    let produced = rolls.iter().filter_map(|c| c.produced.stored_id());
    let live = crate::gc::last(core).and_then(|(p, _, _)| p.stored_id());
    let cruft = crate::gc::cruft(core).into_iter().filter_map(|(_, r)| r.pack.stored_id());
    let mut out: Vec<PackId> = promoted
        .chain(produced)
        .chain(live)
        .chain(cruft)
        .filter(|id| !consumed.contains(id) && !crate::gc::gone(core, *id))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `verify`'s rule for a roll: it consumes at least the two oldest unconsumed promotions, in order, and replaces
/// exactly their combined range with one stored pack.
fn check_compacted(core: &(impl Read + ?Sized), c: &Compacted) -> Result<(), Box<str>> {
    if !matches!(c.produced, PackRef::Stored { .. }) {
        return Err("a rolled pack is always stored".into());
    }
    if c.consumed.len() < 2 {
        return Err("a roll consumes at least two promotions".into());
    }
    let rolled_to = compactions(core).into_iter().map(|q| q.to.0).max().unwrap_or(0);
    let from = Index(rolled_to + 1);
    if c.from != from {
        return Err(format!("a roll starts right after the last roll, at {from:?}").into());
    }
    let mut at = c.from;
    let mut last_to = Index(0);
    for id in &c.consumed {
        let Some(p) = get_rec::<Promoted>(core, "promoted_log", &[Val::Int(at.0 as i64)]) else {
            return Err(format!("no committed promotion starts at {at:?}").into());
        };
        if p.pack.stored_id() != Some(*id) {
            return Err(format!("pack {id} is not the promotion at {at:?}").into());
        }
        last_to = p.to;
        at = Index(p.to.0 + 1);
    }
    if last_to != c.to {
        return Err(format!("the roll's range ends at {last_to:?}, not {:?}; it must be {last_to:?}", c.to).into());
    }
    // Starting after the last roll and walking consecutive promotions means no consumed pack can be consumed twice.
    Ok(())
}

/// `verify`'s rule for a `Promoted` after `prev`: the range starts right after the previous one (at 1 for the first),
/// is not empty, and names a stored pack.
fn check_promoted(prev: Option<&Promoted>, p: &Promoted) -> Result<(), Box<str>> {
    let from = Index(prev.map_or(0, |q| q.to.0) + 1);
    if p.from != from || p.to < p.from {
        return Err(format!("promoted {:?}..={:?} where the next range starts at {from:?}", p.from, p.to).into());
    }
    if !matches!(p.pack, PackRef::Stored { .. }) {
        return Err("a promoted pack is always stored".into());
    }
    Ok(())
}

/// `verify`'s rule for an `Archived` after `prev` with `promoted` the last promotion: the range starts right after
/// the previous one, ends at or before the last promotion's `to`, and its key is the `Archive` key of this chain,
/// range, and digest. Stricter than the design, which lets a range that names no inline pack go without `Promoted`
/// [inference]: the fold cannot see the range's entries, so every archived range must be promoted first. An
/// `Archived` whose key is a `Snapshot` of this chain names a snapshot of one tier at `to`, from 0, with no ordering
/// against the log's archive ranges.
fn check_archived(
    repo: Option<RepoId>,
    prev: Option<&Archived>,
    promoted: Option<&Promoted>,
    a: &Archived,
) -> Result<(), Box<str>> {
    if let R2Key::Snapshot { chain, from, to, digest, .. } = &a.key {
        if repo.map(ChainId::Repo) != Some(*chain) || *from != Index(0) || *to != a.to || *digest != a.digest {
            return Err(format!("snapshot key {} does not name this chain at {:?} from 0", a.key, a.to).into());
        }
        return Ok(());
    }
    let from = Index(prev.map_or(0, |q| q.to.0) + 1);
    if a.from != from || a.to < a.from {
        return Err(format!("archived {:?}..={:?} where the next range starts at {from:?}", a.from, a.to).into());
    }
    if promoted.is_none_or(|p| a.to > p.to) {
        return Err(format!("archived through {:?} past the last promotion", a.to).into());
    }
    let key = repo.map(|r| R2Key::Archive { chain: ChainId::Repo(r), from: a.from, to: a.to, digest: a.digest });
    if key.as_ref() != Some(&a.key) {
        return Err(format!("archive key {} does not name this chain, range, and digest", a.key).into());
    }
    if a.to_at < a.from_at {
        return Err("archived range ends before it starts".into());
    }
    Ok(())
}

/// The fold at `applied` with an entry's earlier events written on top, by the same code `apply` runs: what `decide`
/// and `verify` read. Only the tiers the entry's tag names are written, as only those apply it; `check` refuses an
/// event whose tiers the tag leaves out. `check` reads only the core tier, so a follower whose metadata tier is still
/// loading verifies as any other; a command whose `decide` reads the metadata tier finds `view()` empty then.
pub struct RepoScratch<'a> {
    base: &'a RepoFold,
    tag: TierSet,
    at: Timestamp,
    /// The leader's count of the deciding command's actor's committed writes in the last `DEMOTE_WINDOW`
    /// (`Scratch::set_actor_writes`), for a Graftyard-run create's demoted-actor rule; 0 when none was set.
    actor_writes: u32,
    /// The entry's format (`Scratch::set_format`): `None` until `verify` or a recording host sets it.
    format: Option<graftyard_raft::Format>,
    core: Overlay<'a, dyn Read + 'a>,
    meta: Option<Overlay<'a, dyn Read + 'a>>,
}

impl RepoScratch<'_> {
    /// The core tier with the entry's earlier events on top.
    pub fn core(&self) -> &dyn Read {
        &self.core
    }

    pub fn get(&self, name: &RefName) -> Option<ObjectId> {
        get_rec(&self.core, "ref", &[ref_key(name)])
    }

    pub fn fold(&self) -> &RepoFold {
        self.base
    }

    /// The entry's time: the leader's `now` when it decides, the entry's `at` when a follower verifies.
    pub fn at(&self) -> Timestamp {
        self.at
    }

    /// The deciding command's actor's committed writes in the last `DEMOTE_WINDOW`, as the leader set it.
    pub fn actor_writes(&self) -> u32 {
        self.actor_writes
    }

    /// The index the fold has applied, which this entry follows: what a task's `snapshot` records.
    pub fn applied(&self) -> graftyard_types::Index {
        graftyard_fold::meta(&*self.base.core).applied
    }

    /// The owner whose `Authz` chain gates the repository, with the entry's earlier `Settings` on top.
    pub fn authz_owner(&self) -> Option<AccountId> {
        get_rec::<RepoSettings>(&self.core, "settings", &[]).map(|s| s.owner).or(self.base.owner)
    }

    /// Both tiers as `IssueCmd::decide` reads them. `None` while the metadata tier is not loaded.
    pub fn view(&self) -> Option<(&dyn Read, &dyn Read)> {
        Some((&self.core, self.meta.as_ref()?))
    }

    /// The refs, in the fold or written earlier in the entry, that `name` is a directory or a file of.
    pub fn conflicts(&self, name: &RefName) -> Vec<RefName> {
        let b = name.as_bytes();
        let mut out: Vec<RefName> = Vec::new();
        let mut consider = |n: &RefName| {
            if dir_or_file(name, n) && self.get(n).is_some() && !out.contains(n) {
                out.push(n.clone());
            }
        };
        // Its parents: each prefix that ends before a '/'.
        for (i, _) in b.iter().enumerate().filter(|(_, c)| **c == b'/') {
            if let Ok(p) = RefName::parse(&b[..i]) {
                consider(&p);
            }
        }
        // Its children: refs under "name/". Ref keys are blobs, which sort by bytes, so they are one run from "name/".
        let mut dir = b.to_vec();
        dir.push(b'/');
        let mut from = vec![Val::Blob(dir.clone().into())];
        // Few refs sit under a name, often none, so the scan reads a few rows at a time: one large read here costs
        // every push in an entry a copy of the rows the entry wrote after it (BF-20).
        loop {
            let batch = self.core.scan("ref", &from, 8);
            let full = batch.len() == 8;
            for (k, _) in &batch {
                let Some(Val::Blob(n)) = k.first() else { continue };
                if !n.starts_with(&dir) {
                    return out;
                }
                if let Ok(n) = RefName::parse(n) {
                    consider(&n);
                }
            }
            match batch.last() {
                Some((k, _)) if full => {
                    let Some(Val::Blob(n)) = k.first() else { return out };
                    // The next key after `n`: `n` followed by a zero byte.
                    let mut next = n.to_vec();
                    next.push(0);
                    from = vec![Val::Blob(next.into())];
                }
                _ => return out,
            }
        }
    }
}

/// Whether one name is a proper path prefix of the other at a '/': `refs/heads/a` and `refs/heads/a/b`.
pub fn dir_or_file(a: &RefName, b: &RefName) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    long.len() > short.len() && long.starts_with(short) && long[short.len()] == b'/'
}

impl Scratch for RepoScratch<'_> {
    type Event = RepoEvent;

    fn set_actor_writes(&mut self, n: u32) {
        self.actor_writes = n;
    }

    fn set_format(&mut self, format: graftyard_raft::Format) {
        self.format = Some(format);
    }

    /// `ExtendLeases` on the core tier, as `RepoTiers::on_extend` applies it.
    fn extend(&mut self, x: graftyard_raft::ExtendLeases) {
        if has(self.tag, Tier::Core) {
            crate::lease::extend(&mut self.core, x.since, x.by);
        }
    }

    /// Writes the event into the tiers the entry's tag names, as `apply` will.
    fn apply(&mut self, ev: &RepoEvent) {
        let (t, set) = (self.base.tiers(), tier_of(ev));
        if has(set, Tier::Core) && has(self.tag, Tier::Core) {
            t.write(ev, Tier::Core, self.at, SCRATCH_FORMAT, &mut self.core);
        }
        if let Some(m) = self.meta.as_mut()
            && has(set, Tier::Metadata)
            && has(self.tag, Tier::Metadata)
        {
            t.write(ev, Tier::Metadata, self.at, SCRATCH_FORMAT, m);
        }
    }

    /// `verify`'s replay: the entry's tag covers the event's tiers, each update's `expect` holds against the running
    /// state, and `Promoted` and `Archived` follow the last committed ranges. An entry whose order or base differs
    /// from the follower's fold is refused. Only the core tier is read, so a member whose metadata tier is not loaded
    /// verifies the same.
    fn check(&self, ev: &RepoEvent) -> Result<(), Box<str>> {
        let needs = tier_of(ev);
        if needs.0 & !self.tag.0 != 0 {
            return Err(format!("the entry is tagged {:?} but the event needs {needs:?}", self.tag).into());
        }
        let promoted: Option<Promoted> = get_rec(&self.core, "promoted", &[]);
        let updates = match ev {
            RepoEvent::Refs { .. } | RepoEvent::Merged { .. } | RepoEvent::Queue(_) | RepoEvent::Imported(_) => {
                ev.updates()
            }
            RepoEvent::Promoted(p) => return check_promoted(promoted.as_ref(), p),
            RepoEvent::Compacted(c) => return check_compacted(&self.core, c),
            RepoEvent::Gc(g) => return crate::gc::check(&self.core, g, self.at, self.format, &gc_packs(&self.core)),
            RepoEvent::Archived(a) => {
                let prev: Option<Archived> = get_rec(&self.core, "archived", &[]);
                return check_archived(self.base.repo, prev.as_ref(), promoted.as_ref(), a);
            }
            RepoEvent::Split(x) => return crate::split::check(&self.core, self.base.repo, self.base.child, x),
            // A network never changes, and the edge keeps what it learned at any age (`crate::tiers::fork`), so a
            // second `Genesis` may repeat the fork's network but never name another.
            RepoEvent::Genesis { network, .. } => {
                return match crate::tiers::fork(&self.core) {
                    Some(f) if f.network != *network => {
                        Err(format!("the fork's network is {:?}, the Genesis names {network:?}", f.network).into())
                    }
                    // A detached fork's network is its own (`crate::lifecycle`, `Detach`), and only 32.58 writes one.
                    None if Some(network.root()) == self.base.repo
                        && self.format.is_some_and(|f| f.version < crate::lifecycle::REPO_FORMAT_DETACH.version) =>
                    {
                        Err(format!("a Genesis on the chain's own network needs 32.58, the entry is {:?}", self.format)
                            .into())
                    }
                    _ => Ok(()),
                };
            }
            _ => return Ok(()),
        };
        let mut seen: BTreeMap<&RefName, Option<ObjectId>> = BTreeMap::new();
        for u in updates {
            let have = seen.get(&u.name).copied().unwrap_or_else(|| self.get(&u.name));
            if have != u.expect {
                return Err(format!("{:?} is {:?}, the event expects {:?}", u.name, have, u.expect).into());
            }
            seen.insert(&u.name, u.new);
        }
        Ok(())
    }
}

impl Fold for RepoFold {
    type Event = RepoEvent;
    type Scratch<'a> = RepoScratch<'a>;

    fn scratch(&self) -> RepoScratch<'_> {
        self.scratch_at(Timestamp(0), TierSet(u8::MAX))
    }

    fn scratch_at(&self, at: Timestamp, tiers: TierSet) -> RepoScratch<'_> {
        RepoScratch {
            base: self,
            tag: tiers,
            at,
            actor_writes: 0,
            format: None,
            core: Overlay::new(&self.core as &dyn Read),
            meta: self.meta.loaded().then(|| Overlay::new(&self.meta as &dyn Read)),
        }
    }

    /// Never called: a tiered fold applies whole entries (`apply_entry`), which carry the index, `prev`, time, and tag
    /// a tier checks and stamps.
    fn apply(&mut self, _ev: &RepoEvent) {
        unreachable!("RepoFold applies whole entries")
    }

    fn apply_entry(&mut self, e: &LogEntry<RepoEvent>) {
        self.apply_core(e);
        self.apply_meta(e);
    }

    fn tiers(ev: &RepoEvent) -> TierSet {
        tier_of(ev)
    }

    /// A `request` row keeps a push's `Refs` without its inline pack's bytes: `Push::replay` reads only the refs,
    /// and the sweeper's `RequestSource` only stored packs (`packs_of`), while the bytes stay in the log entry. Two
    /// days of 1 MB inline packs in every member's memory ran its isolate out of memory (F45).
    fn row_event(ev: &RepoEvent) -> RepoEvent {
        match ev {
            RepoEvent::Refs { push, actor, updates, pack: Some(PackRef::Inline(_)) } => {
                RepoEvent::Refs { push: *push, actor: *actor, updates: updates.clone(), pack: None }
            }
            // An import's git step carries an inline pack too, which no `ImportCmd::replay` reads.
            RepoEvent::Imported(b) => {
                let mut b = b.clone();
                for it in &mut b.items {
                    it.event = Self::row_event(&it.event);
                }
                RepoEvent::Imported(b)
            }
            other => other.clone(),
        }
    }

    /// One mark per write command, on the event that command is for, so DEMOTE_PER_MIN counts commands and not
    /// events: a push's `Refs` (not its `Provenance` or `PathSet`), a pull request's `PrOpened` (not its `AgentMeta`
    /// or plan lease), a review's `Review` (not its `AgentGate`), a check run's `CheckRun` and a status's `Status` (not
    /// their `RequiredCheck`), a creation's `Created` (not its `Settings`). Events with no actor mark nothing, and nor
    /// do the task API's (`TaskCreated`, `TaskUpdated`), which DEMOTE_PER_MIN excludes (DESIGN, Shape, "Agent load
    /// and agent safety"). `push` is a `Refs` that moved a client ref: PrSync's `refs/pull/` moves are host work. Lease
    /// renews and releases carry no actor or ride another command (a plan edit, a task's end), so only a lease API
    /// acquire marks. `Merged` marks `by`, which for a queue landing is the enqueuer, so a queued pull request counts
    /// twice for its enqueuer (enqueue and landing) [inference: the event does not say which path merged it]. A `Refs`
    /// names only a user's account, so an App's own push counts for `hot` but not toward its App's DEMOTE_PER_MIN.
    fn write_mark(ev: &RepoEvent) -> Option<graftyard_raft::admit::WriteMark> {
        use crate::issues::{CommentEvent as C, LabelEvent, LfsLockEvent, ReviewEvent as R};
        use graftyard_identity::InvitationEvent as I;
        use graftyard_raft::admit::{ActorKey, WriteMark};
        // `ActorKey` as `group::AdmitWire::of` keys it: a user's account id, or an App's id with the top bit set.
        let account = |a: AccountId| Some(ActorKey(a.0.0 as u64));
        let app = |a: AppId| Some(ActorKey(1 << 63 | a.0.0 as u64));
        let by = |a: &Option<AccountId>| a.and_then(account);
        let actor = match ev {
            RepoEvent::Refs { actor, updates, .. } => {
                let push = !updates.iter().all(|u| u.name.starts_with("refs/pull/"));
                return Some(WriteMark { actor: by(actor), push });
            }
            RepoEvent::IssueOpened { capture, .. } => by(&capture.author),
            RepoEvent::PrOpened { capture, .. } => by(&capture.issue.author),
            RepoEvent::IssueChanged { actor, .. }
            | RepoEvent::Release { actor, .. }
            | RepoEvent::ReleaseAsset { actor, .. }
            | RepoEvent::LfsObject { actor, .. }
            | RepoEvent::Created { actor }
            | RepoEvent::Deleted { actor, .. }
            | RepoEvent::Hook { actor, .. }
            | RepoEvent::ActionsSecret { actor, .. }
            | RepoEvent::ActionsVariable { actor, .. } => by(actor),
            RepoEvent::Milestones(
                crate::issues::MilestoneEvent::Defined { actor, .. } | crate::issues::MilestoneEvent::Set { actor, .. },
            ) => by(actor),
            RepoEvent::Assigned { actor: Some(a), .. } => match AppId::of_bot(*a) {
                Some(x) => app(x),
                None => account(*a),
            },
            RepoEvent::Comment(
                C::Created { author: a, .. } | C::Edited { actor: a, .. } | C::Deleted { actor: a, .. },
            )
            | RepoEvent::Comment(C::Resolved { actor: a, .. })
            | RepoEvent::Review(
                R::Submitted { reviewer: a, .. }
                | R::Dismissed { actor: a, .. }
                | R::Requested { actor: a, .. }
                | R::SingleComment { reviewer: a, .. },
            )
            | RepoEvent::Labels(LabelEvent::Applied { actor: a, .. })
            | RepoEvent::LfsLock(LfsLockEvent::Deleted { actor: a, .. })
            | RepoEvent::Invitation(I::Sent { inviter: a, .. } | I::Cancelled { actor: a, .. }) => by(a),
            RepoEvent::LfsLock(LfsLockEvent::Created { owner, .. }) => account(*owner),
            // An App's status names its bot account (`AppId::bot`, format 32.29), which counts toward its App.
            RepoEvent::Status(s) => match graftyard_identity::AppId::of_bot(s.creator) {
                Some(a) => app(a),
                None => account(s.creator),
            },
            RepoEvent::CheckRun(c) => app(c.app),
            RepoEvent::CheckSuite(c) => app(c.app),
            RepoEvent::Merged { by: u, .. } | RepoEvent::Queue(QueueEvent::Enqueued { actor: u, .. }) => account(u.0),
            RepoEvent::LeaseAcquire { lease, plan: None } => match lease.holder.actor {
                crate::lease::ActorId::User(u) => account(u.0),
                crate::lease::ActorId::App { app: a, .. } => app(a),
            },
            _ => None,
        };
        actor.map(|a| WriteMark { actor: Some(a), push: false })
    }
}

/// The ref namespaces a push may not write: `refs/pull/`, and the host-owned `refs/graftyard/` (`agent::HOST_REFS`),
/// whose only writer is `graftyard-workspace` appending its live task's session log, and no task exists before
/// AM1-WP3, so every update there is refused as GitHub refuses a hidden ref.
pub fn hidden(name: &RefName) -> bool {
    name.starts_with("refs/pull/") || name.starts_with(crate::agent::HOST_REFS)
}

/// `authorize_write` for a push, over the owner's and the enterprise's `Authz` folds the leader read and the core
/// tier's collaborator rows: an admin, a `Write` grant, a team's, the org's base permission, or a `Collaborator` row.
fn may_write(actor: &Principal, s: &RepoScratch<'_>, deps: &[(ChainId, IdentityDep)]) -> bool {
    let (Some(repo), Some(owner)) = (s.fold().repo, s.authz_owner()) else { return false };
    if crate::tiers::deleted(s.core()).is_some() {
        return false;
    }
    let access = crate::issue_ops::Access { repo, owner, core: s.core() };
    let folds = authz_folds(deps);
    graftyard_identity::authorize_write(actor, WriteAction::Push, &folds, &access) == Decision::Allow
        && graftyard_identity::token_allows(
            stored_fields(actor, deps),
            &[("contents", graftyard_identity::Access::Write)],
            &access,
        ) == Decision::Allow
}

/// A stored token's optional fields (a `github_pat_`'s or `ghu_`'s scope), from its `Tokens` row the leader read as
/// a dependency of this entry.
pub(crate) fn stored_fields<'d>(
    actor: &Principal,
    deps: &'d [(ChainId, IdentityDep)],
) -> Option<&'d graftyard_identity::TokenFields> {
    let graftyard_identity::Credential::Stored(hash) = &actor.credential else { return None };
    let shard = ChainId::Tokens(graftyard_identity::shard_of_hash(hash));
    deps.iter().find_map(|(c, d)| match d {
        IdentityDep::Tokens(t) if *c == shard => graftyard_identity::TokensRead::fields(t, hash),
        _ => None,
    })
}

/// A stored token's kind and App, from its `Tokens` row the leader read as a dependency of this entry.
fn stored_token(actor: &Principal, deps: &[(ChainId, IdentityDep)]) -> Option<crate::audit::TokenSeen> {
    let graftyard_identity::Credential::Stored(hash) = &actor.credential else { return None };
    let shard = ChainId::Tokens(graftyard_identity::shard_of_hash(hash));
    deps.iter().find_map(|(c, d)| match d {
        IdentityDep::Tokens(t) if *c == shard => {
            let row = graftyard_identity::TokensRead::token(t, hash)?;
            let app = graftyard_identity::TokensRead::fields(t, hash).and_then(|f| f.app);
            Some(crate::audit::TokenSeen { kind: row.kind, app })
        }
        _ => None,
    })
}

/// Whether the update would need a branch rule's bypass: a deletion a rule forbids, or a push a rule restricts and
/// allows only because it lists the App. The fold cannot see a non-fast-forward, which `validate` would report.
fn needs_bypass(
    s: &RepoScratch<'_>,
    name: &RefName,
    expect: Option<ObjectId>,
    new: Option<ObjectId>,
    app: AppId,
) -> bool {
    crate::merge::rules_over(s.core(), name).iter().filter_map(|r| r.protection.as_ref()).any(|p| {
        let deletes = new.is_none() && expect.is_some() && !p.deletions;
        let listed = p.push.as_ref().is_some_and(|l| l.contains(&crate::issues::Pusher::App(app)));
        deletes || listed
    })
}

/// Every `Authz` fold among the deps: identity's `permission` takes the owner's and the enterprise's by owner id.
pub(crate) fn authz_folds(deps: &[(ChainId, IdentityDep)]) -> SmallVec<[&dyn AuthzRead; 2]> {
    deps.iter()
        .filter_map(|(c, d)| match (c, d) {
            (ChainId::Authz(o), IdentityDep::Authz(f)) if f.owner() == Some(*o) => Some(f as &dyn AuthzRead),
            _ => None,
        })
        .collect()
}

/// An App's command also reads the install's own `Authz(Genesis.account)` chain, which holds the `AgentApp` rows.
pub(crate) fn with_install(d: &mut SmallVec<[ChainId; 3]>, actor: &Principal) {
    let install = ChainId::Authz(graftyard_identity::install_account());
    // A site admin's command reads it too, where the admin role is (`graftyard_identity::site_admin`).
    if matches!(actor.actor, Actor::App { .. } | Actor::SiteAdmin(_)) && !d.contains(&install) {
        d.push(install);
    }
}

/// The install's own `Authz` fold among the deps.
pub(crate) fn install_authz(deps: &[(ChainId, IdentityDep)]) -> Option<&dyn AuthzRead> {
    crate::agent::install_fold(deps, |d| match d {
        IdentityDep::Authz(f) => Some(f as &dyn AuthzRead),
        _ => None,
    })
}

/// The `Authz` chains a user command on the repository reads: the owner's, and the enterprise's, both from
/// `RepoSettings` once a `Settings` entry committed, so a transfer or an enterprise change moves them by entry.
pub(crate) fn authz_chains(owner: Option<AccountId>, enterprise: Option<AccountId>) -> impl Iterator<Item = ChainId> {
    owner.into_iter().chain(enterprise).map(ChainId::Authz)
}

/// The core tables a workspace fork's `decide` reads on its base (`fork-mode`): the settings, the agent policy, the
/// tasks, and the leases. Core only: `base_rows` reads them from the core tier, where a metadata table panics on a
/// site member (F203: `agent_task_meta` here made every base's `dep` read panic hosted).
pub const BASE_TABLES: [&str; 12] = [
    "settings",
    "agent_policy",
    "agent_task",
    "agent_task_open",
    "lease",
    "lease_by_app",
    "lease_by_holder",
    "lease_by_session",
    "lease_exclusive",
    "lease_expiry",
    "lease_plan",
    "lease_seq",
];

/// What a repository chain's `dep` read answers: `BASE_TABLES`' rows of its core tier, never the whole fold.
pub fn base_rows(fold: &RepoFold) -> Option<graftyard_identity::BaseRows> {
    let repo = fold.repo?;
    let mut rows: std::collections::BTreeMap<String, std::collections::BTreeMap<_, _>> = BASE_TABLES
        .iter()
        .map(|t| ((*t).to_owned(), Read::prefix(&*fold.core, t, &[]).into_iter().collect()))
        .filter(|(_, r): &(String, std::collections::BTreeMap<_, _>)| !r.is_empty())
        .collect();
    // F229's network GC reads a member's GC state, and a fork's push the root's, through this same dep
    // (`crate::gc::GcDep`). A map, so a reader of an older release ignores the table; deps are never stored.
    let gc = crate::gc::GcDep::of(&*fold.core);
    let row = vec![Val::Blob(postcard::to_allocvec(&gc).expect("a GC dep encodes").into())];
    rows.insert("gc_dep".to_owned(), std::iter::once((Vec::new(), row)).collect());
    Some(graftyard_identity::BaseRows { repo, rows })
}

/// A fork's root, when the fork has GC on: the chain its push guard and `GcCmd::Seen` read (F229).
fn gc_root(core: &(impl Read + ?Sized)) -> Option<RepoId> {
    crate::gc::start(core)?;
    let f = crate::tiers::fork(core)?;
    f.fork_of?;
    Some(f.network.root())
}

impl Push {
    /// GC's push guard (`decisions/DECISIONS.md`, "`object-gc`", the push side): a push that names an object (a pack,
    /// or an update to a new value), validated on a disk that had not caught up to the chain's newest expiring
    /// `Collect`, may name an object that run expired, which that disk still held. Refused whole, so the client sends
    /// it again once the shard has rehydrated past the run. A push in a form without `walked` counts as 0. No
    /// committed entry can meet the rule before an expiring `Collect` commits, and only a leader of this release
    /// records one (`crate::gc::expired_at` is the activation point); a follower's `verify` checks events, never
    /// `walked`.
    ///
    /// On a fork with GC on (F229, `network-gc`), `walked` is the disk's cursor on the **root** chain, and the bound is
    /// `crate::gc::fork_guard`: the root's newest expiring network run as the root dep read it, or this fork's own
    /// `Seen` of the root, whichever is higher. A fork never commits an expiring `Collect` of its own (`gc::plan`), so
    /// its own `expired_at` is always `None`, and no committed fork push was judged against another meaning of
    /// `walked`. A root dep that could not be read bounds by the `Seen` alone: a push it lets through on a stale disk
    /// committed before the member's next `Seen`, and the confirming run's walk, which follows that `Seen`, rescues
    /// what it reaches.
    fn walked_past_gc(&self, core: &dyn Read, deps: &[(ChainId, IdentityDep)]) -> Result<(), PushErr> {
        let names = self.pack.is_some() || self.updates.iter().any(|u| u.new.is_some());
        let walked = self.walked.unwrap_or_default();
        let bound = match gc_root(core) {
            Some(root) => {
                let dep = deps.iter().find_map(|(c, d)| match d {
                    IdentityDep::Repo(b) if *c == ChainId::Repo(root) && b.repo == root => crate::gc::GcDep::read(b),
                    _ => None,
                });
                crate::gc::fork_guard(core, dep.as_ref())
            }
            None => crate::gc::expired_at(core),
        };
        match bound {
            Some(expired) if names && walked < expired => Err(PushErr::GcBehind { walked, expired }),
            _ => Ok(()),
        }
    }

    /// Whether the push's entry may carry `PathSet` and store `Leased`: 32.14, and 32.39, its superset.
    fn lease_mark(&self) -> bool {
        matches!(self.inner_format(), REPO_FORMAT_LEASES | REPO_FORMAT_FORK_MODE)
    }

    /// For a fork push in 32.39 (`fork-mode`): the base's rows and its owner's `Authz`, both read once for this entry.
    /// The base is the fork's `fork_of`, and the rows' own `settings` must name the owner the edge sent, so a wrong or
    /// unread base refuses as a missing dependency and is never decided on the fork's own rows. `None` for any other
    /// push.
    fn base<'d>(
        &self,
        s: &RepoScratch<'_>,
        deps: &'d [(ChainId, IdentityDep)],
    ) -> Result<Option<(&'d graftyard_identity::BaseRows, &'d dyn AuthzRead)>, PushErr> {
        let Some(owner) = self.base_owner else { return Ok(None) };
        let not_read = |c| Err(PushErr::Unauthorized(CredentialRefusal::NotRead(c)));
        let me = ChainId::Repo(s.fold().repo.unwrap_or(RepoId(graftyard_types::DbId(0))));
        let Some((base, _)) = crate::tiers::fork(s.core()).and_then(|f| f.fork_of) else { return not_read(me) };
        let chain = ChainId::Repo(base);
        let rows = deps.iter().find_map(|(c, d)| match d {
            IdentityDep::Repo(r) if *c == chain && r.repo == base => Some(r),
            _ => None,
        });
        let Some(rows) = rows.filter(|r| get_rec::<RepoSettings>(*r, "settings", &[]).map(|x| x.owner) == Some(owner))
        else {
            return not_read(chain);
        };
        match authz_folds(deps).into_iter().find(|a| a.owner() == Some(owner)) {
            Some(a) => Ok(Some((rows, a))),
            None => not_read(ChainId::Authz(owner)),
        }
    }

    /// The form the push takes without the audit mark, which 32.55 wraps: 32.53 when it carries `walked`, else its
    /// inner form.
    pub fn guard_format(&self) -> Format {
        if self.walked.is_some() { crate::gc::REPO_FORMAT_GC_GUARD } else { self.inner_format() }
    }

    /// The one form the push takes with neither wrapper: what 32.53, or 32.55 alone, wraps.
    pub fn inner_format(&self) -> Format {
        let stateless =
            matches!(self.actor.credential, Credential::Stateless(_)) || matches!(self.actor.actor, Actor::App { .. });
        if self.objects_only() {
            REPO_FORMAT_OBJECTS
        } else if matches!(self.actor.credential, Credential::Ssh(_)) {
            REPO_FORMAT_SSH
        } else if self.base_owner.is_some() {
            REPO_FORMAT_FORK_MODE
        } else if self.leases && self.validated() {
            REPO_FORMAT_LEASES
        } else if crate::task::claim(&self.actor).is_some() {
            REPO_FORMAT_TASKS
        } else if self.validated() {
            REPO_FORMAT_AGENT
        } else if stateless {
            REPO_FORMAT_STATELESS
        } else if self.test_format {
            REPO_FORMAT_TEST
        } else if self.agent.is_some() {
            REPO_FORMAT_V2
        } else {
            REPO_FORMAT_V1
        }
    }

    /// A `rest:git` object write (format 32.44): no ref update, and a pack.
    pub fn objects_only(&self) -> bool {
        self.updates.is_empty() && self.pack.is_some()
    }

    /// Whether the push carries any `validate` output, which only format 8 encodes.
    pub fn validated(&self) -> bool {
        !(self.provenance.is_empty() && self.protected.is_empty() && self.changed.is_empty())
    }

    /// The agent rules for an `Agent` pusher, on each update that passed the host-owned and stale checks, in the
    /// design's order. A format-8 push gets a per-ref `RejectReason::Agent`; an earlier format cannot store one, so
    /// the whole push is refused. A protected-path check needs `validate`'s output for the ref: without it the push is
    /// refused `Reclass`, so the edge reads the install's rows again and re-sends with them.
    /// Last, under `AgentsExclusive` (`lease`): an update whose `changed` paths overlap another holder's live
    /// Exclusive lease is refused `Leased`, per ref in format 32.14 and whole in an earlier one, whose entries cannot
    /// carry the new rule.
    #[allow(clippy::too_many_arguments)]
    fn agent_rules(
        &self,
        s: &RepoScratch<'_>,
        rows: &dyn Read,
        a: &crate::agent::AgentActor,
        install: Option<&dyn AuthzRead>,
        session_ref: Option<&RefName>,
        lease: Option<&crate::lease::LeaseView<'_>>,
        refs: &mut [RefOutcome],
    ) -> Result<(), PushErr> {
        let holder = crate::lease::ActorId::of(&self.actor).map(|actor| crate::lease::LeaseHolder {
            actor,
            app: Some(a.app),
            session: a.task.clone(),
        });
        let extra = crate::tiers::agent_policy(rows).extra_paths;
        for (u, r) in self.updates.iter().zip(refs.iter_mut()) {
            if *r != RefOutcome::Ok || Some(&u.name) == session_ref {
                continue;
            }
            let bypass = needs_bypass(s, &u.name, u.expect, u.new, a.app);
            let mut why = crate::agent::refuse_update(install, a, &u.name, u.new, &self.protected, bypass);
            let changed = self.changed.iter().find(|c| c.refname == u.name);
            if why.is_none() && u.new.is_some() && changed.is_none() {
                why = Some(AgentRefusal::of(AgentRule::Reclass));
            }
            // The edge's `protected` used the policy it read, which may predate this entry (`agent-rows-cache`):
            // the fold's own `extra_paths` binds here, so a policy that committed before this entry refuses at once.
            if why.is_none()
                && u.new.is_some()
                && let Some(c) = changed
                && let Some(p) = crate::agent::protected_now(c, &extra)
            {
                let text = format!("refused: {p} is a protected path; agents may not change it");
                why = Some(AgentRefusal::new(AgentRule::Protected, text));
            }
            if why.is_none()
                && let (Some(v), Some(c), Some(h)) = (lease, changed, holder.as_ref())
            {
                let globs: Vec<&str> = c.paths.iter().map(|p| &**p).collect();
                why = crate::agent::leased(&v.exclusive_conflicts(&globs, h));
            }
            let per_ref = match why.as_ref().map(|w| w.rule) {
                Some(AgentRule::Leased) => self.lease_mark(),
                Some(AgentRule::Reclass) | None => false,
                Some(_) => per_ref_agent(self.inner_format()),
            };
            match why {
                None => {}
                Some(w) if per_ref => *r = RefOutcome::Rejected(RejectReason::Agent(w)),
                Some(w) => return Err(PushErr::Agent(w)),
            }
        }
        Ok(())
    }

    /// The `PathSet` rows of a 32.14 push: one per applied create or move that `validate` gave `changed` for, with
    /// the ref's open pull request and the paths of the live leases of the pusher's task, or of the pusher.
    fn path_sets(
        &self,
        s: &RepoScratch<'_>,
        lease: Option<&crate::lease::LeaseView<'_>>,
        applied: &[RefUpdate],
    ) -> Vec<crate::agent::PathSet> {
        if !self.lease_mark() {
            return Vec::new();
        }
        let planned: Vec<Box<str>> = match (lease, crate::lease::ActorId::of(&self.actor)) {
            (Some(v), Some(actor)) => {
                let task = crate::task::claim(&self.actor);
                let mut p: Vec<Box<str>> = v
                    .live()
                    .into_iter()
                    .filter(|r| match task {
                        Some(t) => r.lease.holder.session.as_ref() == Some(t),
                        None => r.lease.holder.actor == actor,
                    })
                    .flat_map(|r| r.lease.scope.paths.into_iter().map(|g| Box::from(g.as_str())))
                    .collect();
                p.sort();
                p.dedup();
                p
            }
            _ => Vec::new(),
        };
        let repo = s.fold().repo;
        applied
            .iter()
            .filter_map(|u| {
                let head = u.new?;
                let c = self.changed.iter().find(|c| c.refname == u.name)?;
                let pr = repo.and_then(|r| crate::tiers::pulls_from(s.core(), r, &u.name).into_iter().next());
                Some(crate::agent::PathSet {
                    refname: u.name.clone(),
                    pr,
                    head,
                    merge_base: None,
                    paths: c.paths.clone(),
                    planned: planned.clone(),
                    truncated: c.truncated,
                })
            })
            .collect()
    }

    /// `rows` holds the task and policy rows the agent rules and the session links read: the repository's own, or the
    /// base's for a fork push (`fork-mode`).
    fn decide_refs(
        &self,
        s: &RepoScratch<'_>,
        rows: &dyn Read,
        agent: Option<(&crate::agent::AgentActor, Option<&dyn AuthzRead>)>,
        session_ref: Option<&RefName>,
        lease: Option<&crate::lease::LeaseView<'_>>,
    ) -> Result<(SmallVec<[RepoEvent; 4]>, PushOut), PushErr> {
        if self.atomicity == Atomicity::AllOrNothing && self.updates.len() > ATOMIC_REFS_MAX {
            return Err(PushErr::TooManyRefs { got: self.updates.len() });
        }
        let mut names = std::collections::BTreeSet::new();
        for u in &self.updates {
            if !names.insert(&u.name) {
                return Err(PushErr::Duplicate(u.name.clone()));
            }
        }
        let mut refs: Vec<RefOutcome> = self
            .updates
            .iter()
            .map(|u| {
                if hidden(&u.name) {
                    RefOutcome::Rejected(RejectReason::Hidden)
                } else if s.get(&u.name) != u.expect {
                    RefOutcome::Rejected(RejectReason::Stale)
                } else {
                    RefOutcome::Ok
                }
            })
            .collect();
        // The one write under `refs/graftyard/`: `graftyard-workspace` creating or moving its live task's session ref
        // from the tip it names. Deletion runs only through a retention command. That a move is a fast-forward is
        // `validate`'s to report, as for any non-fast-forward the fold cannot see.
        if let Some(own) = session_ref {
            for (u, r) in self.updates.iter().zip(refs.iter_mut()) {
                if u.name == *own && u.new.is_some() && s.get(&u.name) == u.expect {
                    *r = RefOutcome::Ok;
                }
            }
        }
        if let Some((a, install)) = agent {
            let enforce = lease
                .filter(|v| crate::tiers::agent_policy(v.core).leases == crate::agent::LeaseEnforce::AgentsExclusive);
            self.agent_rules(s, rows, a, install, session_ref, enforce, &mut refs)?;
        }
        // A create whose name is a directory or a file of a ref that stays: one of this push's other passing updates,
        // or a fold ref this push does not delete.
        let after = |n: &RefName, refs: &[RefOutcome]| -> bool {
            match self.updates.iter().zip(refs).find(|(u, r)| &u.name == n && **r == RefOutcome::Ok) {
                Some((u, _)) => u.new.is_some(),
                None => s.get(n).is_some(),
            }
        };
        // Against the outcomes before this pass, so two creates that conflict with each other are both refused.
        let checked = refs.clone();
        for (i, u) in self.updates.iter().enumerate() {
            if checked[i] != RefOutcome::Ok || u.new.is_none() || s.get(&u.name).is_some() {
                continue;
            }
            let clash = s.conflicts(&u.name).iter().any(|n| after(n, &checked))
                || self.updates.iter().enumerate().any(|(j, v)| {
                    j != i && checked[j] == RefOutcome::Ok && v.new.is_some() && dir_or_file(&u.name, &v.name)
                });
            if clash {
                refs[i] = RefOutcome::Rejected(RejectReason::NameConflict);
            }
        }
        let failed = refs.iter().any(|r| *r != RefOutcome::Ok);
        let conflict = refs.contains(&RefOutcome::Rejected(RejectReason::NameConflict));
        let refs = if conflict && self.atomicity == Atomicity::AllOrNothing {
            vec![RefOutcome::Rejected(RejectReason::AtomicTransaction); refs.len()]
        } else if failed && self.atomicity == Atomicity::AllOrNothing {
            refs.into_iter()
                .map(|r| if r == RefOutcome::Ok { RefOutcome::Rejected(RejectReason::Atomic) } else { r })
                .collect()
        } else {
            refs
        };
        let applied: Vec<RefUpdate> =
            self.updates.iter().zip(&refs).filter(|(_, r)| **r == RefOutcome::Ok).map(|(u, _)| u.clone()).collect();
        let refs = PushOut { refs: self.updates.iter().map(|u| u.name.clone()).zip(refs).collect() };
        let refused: Vec<(RefName, RejectReason)> = refs
            .refs
            .iter()
            .filter_map(|(n, o)| match o {
                RefOutcome::Rejected(r) => Some((n.clone(), r.clone())),
                RefOutcome::Ok => None,
            })
            .collect();
        let mut events = SmallVec::new();
        // A 32.44 object write moves no ref: its `Refs` carries only the pack, so every shard's catch-up ingests it.
        if self.objects_only() {
            let account = self.actor.actor.user().map(|u| u.0);
            events.push(RepoEvent::Refs {
                push: self.request,
                actor: account,
                updates: Vec::new(),
                pack: self.pack.clone(),
            });
        }
        if !applied.is_empty() {
            let account = self.actor.actor.user().map(|u| u.0);
            // A pack with zero objects names nothing, and a push of deletes alone has none.
            let pack = if applied.iter().all(|u| u.new.is_none()) { None } else { self.pack.clone() };
            // Provenance of the refs the push moved, as `validate` gave it. A `Session` is kept only when the pusher is
            // an App's installation and the session is a task of that App here, live or final, or its token's live
            // task. A `Session` the edge linked (`crate::agent::link`) that no such task names is dropped, and every
            // other trailer stays `Claimed` (`crate::agent::unlinked`).
            let moved: Vec<Provenance> =
                self.provenance.iter().filter(|p| applied.iter().any(|u| u.name == p.refname)).cloned().collect();
            let own = match self.actor.actor {
                Actor::App { app, .. } => crate::task::own_sessions(
                    rows,
                    app,
                    agent.and_then(|(a, _)| a.task.as_ref()),
                    crate::agent::named_sessions(&moved),
                ),
                _ => Vec::new(),
            };
            let list = crate::agent::unlinked(&moved, &own);
            let path_sets = self.path_sets(s, lease, &applied);
            events.push(RepoEvent::Refs { push: self.request, actor: account, updates: applied, pack });
            if !list.is_empty() {
                events.push(RepoEvent::Provenance { push: self.request, list });
            }
            events.extend(path_sets.into_iter().map(RepoEvent::PathSet));
        }
        if !refused.is_empty() {
            events.push(RepoEvent::Refused { push: self.request, refs: refused });
        }
        Ok((events, refs))
    }

    /// The command's canonical encoding with no pack: what `COMMAND_MAX` measures for "the ref updates alone".
    pub fn encoded_len_without_pack(&self) -> usize {
        let mut v = Vec::new();
        self.encode_with(&mut v, None);
        v.len()
    }

    fn encode_with(&self, out: &mut Vec<u8>, pack: Option<&PackRef>) {
        let mut e = Enc(out);
        // 32.55's wrapper: the form it wraps (32.53 or the inner form) and the flags, then that form's bytes.
        if let Some(m) = self.audit {
            let inner = self.guard_format();
            e.u16(inner.family);
            e.u16(inner.version);
            e.u8(u8::from(m.session_header));
        }
        // 32.53's wrapper: the inner form's format and `walked`, then the inner form's bytes as they are unwrapped.
        if let Some(w) = self.walked {
            let inner = self.inner_format();
            e.u16(inner.family);
            e.u16(inner.version);
            e.u64(w.0);
        }
        e.u8(match self.atomicity {
            Atomicity::AllOrNothing => 0,
            Atomicity::PerRef => 1,
        });
        e.count(self.updates.len());
        for u in &self.updates {
            e.bytes(u.name.as_bytes());
            e.option(u.expect.as_ref(), |e, o| e.0.extend_from_slice(&o.0));
            e.option(u.new.as_ref(), |e, o| e.0.extend_from_slice(&o.0));
        }
        e.option(pack, encode_pack);
        encode_principal(&mut e, &self.actor);
        if [REPO_FORMAT_TASKS, REPO_FORMAT_LEASES, REPO_FORMAT_FORK_MODE, REPO_FORMAT_OBJECTS]
            .contains(&self.inner_format())
        {
            encode_task_claim(&mut e, &self.actor);
        }
        if let Some(o) = self.base_owner {
            e.u64(o.0.0 as u64);
        }
        e.count(self.options.len());
        for o in &self.options {
            e.str(o);
        }
        e.u128(self.request.0.0);
        // provenance, protected, changed: counts of zero below format 8, which `format()` picks when any is not empty.
        encode_validated(&mut e, self);
        if self.inner_format() != REPO_FORMAT_V1 {
            e.option(self.agent.as_ref(), |e, a| e.str(a));
        }
    }

    /// The bytes a member decodes: the format, then the canonical encoding.
    pub fn to_wire(&self) -> Vec<u8> {
        let f = self.format();
        let mut out = Vec::with_capacity(64 + self.updates.len() * 64);
        out.extend_from_slice(&f.family.to_be_bytes());
        out.extend_from_slice(&f.version.to_be_bytes());
        self.encode(&mut out);
        out
    }

    /// Decodes `to_wire` bytes in any format this release reads. `Err(Some(format))` names a format it does not.
    /// 32.55 wraps one other form: its inner format and flags, then that form's bytes, decoded as they are alone.
    /// 32.53 wraps one unwrapped form the same way, with `walked` in place of the flags, alone or inside 32.55.
    pub fn from_wire(b: &[u8]) -> Result<Push, WireError> {
        let mut d = Dec(b);
        let format = Format { family: d.u16()?, version: d.u16()? };
        if format != REPO_FORMAT_AUDIT {
            return Push::decode_guarded(format, d);
        }
        let inner = Format { family: d.u16()?, version: d.u16()? };
        if inner == REPO_FORMAT_AUDIT {
            return Err(WireError::Malformed("32.55 wraps 32.55"));
        }
        let session_header = match d.u8()? {
            0 => false,
            1 => true,
            _ => return Err(WireError::Malformed("audit flags")),
        };
        let mut push = Push::decode_guarded(inner, d)?;
        push.audit = Some(AuditMark { session_header });
        Ok(push)
    }

    /// A form 32.55 may wrap: 32.53 around an unwrapped form, or an unwrapped form.
    fn decode_guarded(format: Format, mut d: Dec) -> Result<Push, WireError> {
        if format != crate::gc::REPO_FORMAT_GC_GUARD {
            return Push::decode_form(format, d);
        }
        let inner = Format { family: d.u16()?, version: d.u16()? };
        if inner == REPO_FORMAT_AUDIT || inner == crate::gc::REPO_FORMAT_GC_GUARD {
            return Err(WireError::Malformed("32.53 wraps only an unwrapped form"));
        }
        let walked = Index(d.u64()?);
        let mut push = Push::decode_form(inner, d)?;
        push.walked = Some(walked);
        Ok(push)
    }

    /// One unmarked form's bytes after its format.
    fn decode_form(format: Format, mut d: Dec) -> Result<Push, WireError> {
        let reads = [
            REPO_FORMAT_V1,
            REPO_FORMAT_V2,
            REPO_FORMAT_STATELESS,
            REPO_FORMAT_AGENT,
            REPO_FORMAT_TASKS,
            REPO_FORMAT_LEASES,
            REPO_FORMAT_SSH,
            REPO_FORMAT_TEST,
            REPO_FORMAT_FORK_MODE,
            REPO_FORMAT_OBJECTS,
        ];
        if !reads.contains(&format) {
            return Err(WireError::Format(format));
        }
        let atomicity = match d.u8()? {
            0 => Atomicity::AllOrNothing,
            1 => Atomicity::PerRef,
            _ => return Err(WireError::Malformed("atomicity")),
        };
        let n = d.u32()? as usize;
        let mut updates = Vec::with_capacity(n.min(1 << 16));
        for _ in 0..n {
            let name = RefName::parse(d.bytes()?).map_err(|_| WireError::Malformed("ref name"))?;
            let expect = d.option(|d| d.oid())?;
            let new = d.option(|d| d.oid())?;
            updates.push(RefUpdate { name, expect, new });
        }
        let pack = d.option(decode_pack)?;
        let stateless = [
            REPO_FORMAT_STATELESS,
            REPO_FORMAT_AGENT,
            REPO_FORMAT_TASKS,
            REPO_FORMAT_LEASES,
            REPO_FORMAT_FORK_MODE,
            REPO_FORMAT_OBJECTS,
        ];
        let mut actor = if format == REPO_FORMAT_SSH {
            decode_ssh_principal(&mut d)?
        } else {
            decode_principal(&mut d, stateless.contains(&format))?
        };
        if [REPO_FORMAT_TASKS, REPO_FORMAT_LEASES, REPO_FORMAT_FORK_MODE, REPO_FORMAT_OBJECTS].contains(&format) {
            decode_task_claim(&mut d, &mut actor)?;
        }
        let base_owner = if format == REPO_FORMAT_FORK_MODE {
            Some(AccountId(graftyard_types::DbId(d.u64()? as i64)))
        } else {
            None
        };
        let n = d.u32()? as usize;
        let mut options = Vec::with_capacity(n.min(1 << 10));
        for _ in 0..n {
            options.push(d.str()?.into());
        }
        let request = RequestId(Ulid(d.u128()?));
        let (provenance, protected, changed) = if per_ref_agent(format) {
            decode_validated(&mut d)?
        } else {
            for _ in 0..3 {
                if d.u32()? != 0 {
                    return Err(WireError::Malformed("validate output is empty below format 8"));
                }
            }
            (Vec::new(), Vec::new(), Vec::new())
        };
        let agent = if format != REPO_FORMAT_V1 { d.option(|d| d.str().map(Into::into))? } else { None };
        if !d.0.is_empty() {
            return Err(WireError::Malformed("trailing bytes"));
        }
        let leases = format == REPO_FORMAT_LEASES || format == REPO_FORMAT_FORK_MODE;
        let test_format = format == REPO_FORMAT_TEST;
        let push = Push {
            updates,
            atomicity,
            pack,
            actor,
            options,
            request,
            agent,
            provenance,
            protected,
            changed,
            leases,
            test_format,
            base_owner,
            audit: None,
            walked: None,
        };
        // One form per command, so its digest is one: a format that does not match the command is malformed.
        if push.format() != format {
            return Err(WireError::Malformed("format does not match the command"));
        }
        Ok(push)
    }
}

fn encode_pack(e: &mut Enc, p: &PackRef) {
    match p {
        PackRef::Inline(b) => {
            e.u8(0);
            e.bytes(b);
        }
        PackRef::Stored { id, checksum, bytes, sites } => {
            e.u8(1);
            e.u128(id.0.0);
            e.0.extend_from_slice(&checksum.0);
            e.u64(*bytes);
            e.u64(sites.0);
        }
    }
}

fn encode_ref(e: &mut Enc, r: &RefName) {
    e.bytes(r.as_bytes());
}

fn encode_session(e: &mut Enc, s: &SessionId) {
    match s {
        SessionId::Run(u) => {
            e.u8(0);
            e.u128(*u);
        }
        SessionId::External { app, name } => {
            e.u8(1);
            e.u64(app.0.0 as u64);
            e.str(name);
        }
    }
}

/// `validate`'s three outputs: counts of zero unless the push is format 8.
fn encode_validated(e: &mut Enc, p: &Push) {
    e.count(p.provenance.len());
    for v in &p.provenance {
        e.0.extend_from_slice(&v.commit.0);
        encode_ref(e, &v.refname);
        e.count(v.sources.len());
        for s in &v.sources {
            match s {
                Source::Claimed { key, value } => {
                    e.u8(0);
                    e.u8(*key as u8);
                    e.str(value);
                }
                Source::AiNote { note } => {
                    e.u8(1);
                    e.0.extend_from_slice(&note.0);
                }
                Source::Session(id) => {
                    e.u8(2);
                    encode_session(e, id);
                }
            }
        }
    }
    e.count(p.protected.len());
    for h in &p.protected {
        encode_ref(e, &h.refname);
        e.count(h.paths.len());
        for x in &h.paths {
            e.str(x);
        }
    }
    e.count(p.changed.len());
    for c in &p.changed {
        encode_ref(e, &c.refname);
        e.count(c.paths.len());
        for x in &c.paths {
            e.str(x);
        }
        e.u8(u8::from(c.truncated));
    }
}

type Validated = (Vec<Provenance>, Vec<ProtectedHits>, Vec<ChangedPaths>);

fn decode_validated(d: &mut Dec) -> Result<Validated, WireError> {
    let refname = |d: &mut Dec| RefName::parse(d.bytes()?).map_err(|_| WireError::Malformed("ref name"));
    let paths = |d: &mut Dec| -> Result<Vec<Box<str>>, WireError> {
        let n = d.u32()? as usize;
        let mut out = Vec::with_capacity(n.min(crate::agent::PATHS_MAX));
        for _ in 0..n {
            out.push(d.str()?.into());
        }
        Ok(out)
    };
    let n = d.u32()? as usize;
    let mut provenance = Vec::with_capacity(n.min(1 << 10));
    for _ in 0..n {
        let commit = d.oid()?;
        let refname = refname(d)?;
        let k = d.u32()? as usize;
        let mut sources = SmallVec::new();
        for _ in 0..k {
            sources.push(match d.u8()? {
                0 => {
                    let key = match d.u8()? {
                        0 => TrailerKey::GraftyardSession,
                        1 => TrailerKey::ClaudeSession,
                        2 => TrailerKey::AmpThreadId,
                        3 => TrailerKey::CoAuthoredBy,
                        4 => TrailerKey::AssistedBy,
                        _ => return Err(WireError::Malformed("trailer key")),
                    };
                    Source::Claimed { key, value: d.str()?.into() }
                }
                1 => Source::AiNote { note: d.oid()? },
                2 => Source::Session(decode_session(d)?),
                _ => return Err(WireError::Malformed("source tag")),
            });
        }
        provenance.push(Provenance { commit, refname, sources });
    }
    let n = d.u32()? as usize;
    let mut protected = Vec::with_capacity(n.min(1 << 10));
    for _ in 0..n {
        let refname = refname(d)?;
        protected.push(ProtectedHits { refname, paths: paths(d)?.into_iter().collect() });
    }
    let n = d.u32()? as usize;
    let mut changed = Vec::with_capacity(n.min(1 << 10));
    for _ in 0..n {
        let refname = refname(d)?;
        let p = paths(d)?;
        let truncated = match d.u8()? {
            0 => false,
            1 => true,
            _ => return Err(WireError::Malformed("truncated flag")),
        };
        changed.push(ChangedPaths { refname, paths: p, truncated });
    }
    Ok((provenance, protected, changed))
}

fn encode_principal(e: &mut Enc, p: &Principal) {
    match p.actor {
        // Only a 32.46 issue command carries a site admin, in its JSON form; in this form it is its user, with no bypass.
        Actor::User(u) | Actor::SiteAdmin(u) => {
            e.u8(0);
            e.u64(u.0.0.0 as u64);
        }
        Actor::Anonymous => e.u8(1),
        Actor::App { app, installation } => {
            e.u8(2);
            e.u64(app.0.0 as u64);
            e.u64(installation.0.0 as u64);
        }
    }
    e.u64(p.scopes.0);
    match &p.credential {
        Credential::Stored(h) => {
            e.u8(0);
            e.0.extend_from_slice(h);
        }
        Credential::Session(s) => {
            e.u8(1);
            e.u128(s.0.0);
        }
        Credential::Stateless(c) => {
            e.u8(2);
            encode_claims(e, c);
        }
        Credential::Ssh(f) => {
            e.u8(3);
            e.0.extend_from_slice(&f.0);
        }
    }
    e.count(p.sso_orgs.len());
    for o in &p.sso_orgs {
        e.u64(o.0.0.0 as u64);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("format {0:?} is not one this release reads")]
    Format(Format),
    #[error("malformed push record: {0}")]
    Malformed(&'static str),
}

struct Dec<'a>(&'a [u8]);

impl<'a> Dec<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        if self.0.len() < n {
            return Err(WireError::Malformed("truncated"));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().expect("2")))
    }
    fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().expect("4")))
    }
    fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().expect("8")))
    }
    fn u128(&mut self) -> Result<u128, WireError> {
        Ok(u128::from_be_bytes(self.take(16)?.try_into().expect("16")))
    }
    fn bytes(&mut self) -> Result<&'a [u8], WireError> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn str(&mut self) -> Result<&'a str, WireError> {
        std::str::from_utf8(self.bytes()?).map_err(|_| WireError::Malformed("utf-8"))
    }
    fn oid(&mut self) -> Result<ObjectId, WireError> {
        Ok(ObjectId(self.take(20)?.try_into().expect("20")))
    }
    fn option<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T, WireError>) -> Result<Option<T>, WireError> {
        match self.u8()? {
            0 => Ok(None),
            1 => f(self).map(Some),
            _ => Err(WireError::Malformed("option tag")),
        }
    }
}

fn decode_pack(d: &mut Dec) -> Result<PackRef, WireError> {
    match d.u8()? {
        0 => Ok(PackRef::Inline(d.bytes()?.to_vec())),
        1 => Ok(PackRef::Stored {
            id: PackId(Ulid(d.u128()?)),
            checksum: Digest(d.take(32)?.try_into().expect("32")),
            bytes: d.u64()?,
            sites: SiteSet(d.u64()?),
        }),
        _ => Err(WireError::Malformed("pack tag")),
    }
}

/// An installation token's claims, in `Enc`'s canonical form: the token text is not carried, only what it proved.
fn encode_claims(e: &mut Enc, c: &InstallationClaims) {
    e.u64(c.app.0.0 as u64);
    e.u64(c.installation.0.0 as u64);
    match &c.repos {
        RepoScope::All => e.u8(0),
        RepoScope::Selected(r) => {
            e.u8(1);
            e.count(r.len());
            for r in r {
                e.u64(r.0.0 as u64);
            }
        }
    }
    e.count(c.permissions.0.len());
    for (k, a) in &c.permissions.0 {
        e.str(k);
        e.u8(*a as u8);
    }
    e.u128(c.jti.0.0);
    e.u64(c.iat.0);
    e.u64(c.exp.0);
    e.u32(c.kid.0);
}

fn decode_claims(d: &mut Dec) -> Result<InstallationClaims, WireError> {
    let db = |v: u64| graftyard_types::DbId(v as i64);
    let app = AppId(db(d.u64()?));
    let installation = InstallationId(db(d.u64()?));
    let repos = match d.u8()? {
        0 => RepoScope::All,
        1 => {
            let n = d.u32()? as usize;
            let mut r = SmallVec::new();
            for _ in 0..n {
                r.push(RepoId(db(d.u64()?)));
            }
            RepoScope::Selected(r)
        }
        _ => return Err(WireError::Malformed("repository scope tag")),
    };
    let n = d.u32()? as usize;
    let mut permissions = BTreeMap::new();
    for _ in 0..n {
        let k: Box<str> = d.str()?.into();
        let a = match d.u8()? {
            0 => Access::Read,
            1 => Access::Write,
            2 => Access::Admin,
            _ => return Err(WireError::Malformed("access tag")),
        };
        permissions.insert(k, a);
    }
    Ok(InstallationClaims {
        app,
        installation,
        repos,
        permissions: PermissionSet(permissions),
        jti: Jti(Ulid(d.u128()?)),
        iat: Timestamp(d.u64()?),
        exp: Timestamp(d.u64()?),
        kid: Kid(d.u32()?),
        // Carried after the principal, in format 32.12 only (`decode_task_claim`).
        task: None,
    })
}

/// A principal in the push encoding's canonical form, App actors and installation claims included: what a format-8
/// issue command carries for an App, whose JSON form has only an account. A `task` claim (format 32.12) follows it,
/// only when set, so a principal without one keeps format 8's bytes.
pub fn principal_bytes(p: &Principal) -> Vec<u8> {
    let mut out = Vec::new();
    encode_principal(&mut Enc(&mut out), p);
    if crate::task::claim(p).is_some() {
        encode_task_claim(&mut Enc(&mut out), p);
    }
    out
}

pub fn principal_from_bytes(b: &[u8]) -> Result<Principal, WireError> {
    let mut d = Dec(b);
    let mut p = decode_principal(&mut d, true)?;
    // Only a push carries an SSH key's principal (format 32.26).
    if matches!(p.credential, Credential::Ssh(_)) {
        return Err(WireError::Malformed("an SSH key's principal outside a push"));
    }
    if !d.0.is_empty() {
        decode_task_claim(&mut d, &mut p)?;
        if crate::task::claim(&p).is_none() {
            return Err(WireError::Malformed("a trailing task claim is set"));
        }
    }
    if !d.0.is_empty() {
        return Err(WireError::Malformed("trailing bytes"));
    }
    Ok(p)
}

/// An installation token's `task` claim, after its principal in format 32.12: an option of the session.
fn encode_task_claim(e: &mut Enc, p: &Principal) {
    e.option(crate::task::claim(p), encode_session);
}

fn decode_task_claim(d: &mut Dec, p: &mut Principal) -> Result<(), WireError> {
    let task = d.option(decode_session)?;
    match &mut p.credential {
        Credential::Stateless(c) => c.task = task,
        _ if task.is_some() => {
            return Err(WireError::Malformed("a task claim on a token that is not an installation's"));
        }
        _ => {}
    }
    Ok(())
}

fn decode_session(d: &mut Dec) -> Result<SessionId, WireError> {
    match d.u8()? {
        0 => Ok(SessionId::Run(d.u128()?)),
        1 => Ok(SessionId::External { app: AppId(graftyard_types::DbId(d.u64()? as i64)), name: d.str()?.into() }),
        _ => Err(WireError::Malformed("session tag")),
    }
}

/// Whether a push of `format` stores a per-ref agent refusal: 32.8 and its supersets 32.12 and 32.14.
fn per_ref_agent(format: Format) -> bool {
    format == REPO_FORMAT_AGENT
        || format == REPO_FORMAT_TASKS
        || format == REPO_FORMAT_LEASES
        || format == REPO_FORMAT_FORK_MODE
        || format == REPO_FORMAT_SSH
}

/// A format-32.26 principal: a user's, with credential tag 3 and the key's fingerprint. Any other actor or credential
/// is malformed there, so a push over SSH has one encoding.
fn decode_ssh_principal(d: &mut Dec) -> Result<Principal, WireError> {
    let p = decode_principal(d, false)?;
    match (p.actor, &p.credential) {
        (Actor::User(_), Credential::Ssh(_)) => Ok(p),
        _ => Err(WireError::Malformed("format 32.26 carries a user's SSH key")),
    }
}

fn decode_principal(d: &mut Dec, stateless: bool) -> Result<Principal, WireError> {
    let actor = match d.u8()? {
        0 => Actor::User(UserId(AccountId(graftyard_types::DbId(d.u64()? as i64)))),
        1 => Actor::Anonymous,
        2 if stateless => {
            let app = AppId(graftyard_types::DbId(d.u64()? as i64));
            Actor::App { app, installation: InstallationId(graftyard_types::DbId(d.u64()? as i64)) }
        }
        _ => return Err(WireError::Malformed("actor tag")),
    };
    let scopes = ScopeSet(d.u64()?);
    let credential = match d.u8()? {
        0 => Credential::Stored(d.take(32)?.try_into().expect("32")),
        1 => Credential::Session(graftyard_identity::WebSessionId(graftyard_types::Ulid(d.u128()?))),
        2 if stateless => Credential::Stateless(Box::new(decode_claims(d)?)),
        3 => Credential::Ssh(graftyard_identity::Fingerprint(d.take(32)?.try_into().expect("32"))),
        _ => return Err(WireError::Malformed("credential tag")),
    };
    let n = d.u32()? as usize;
    // Read every org the encoder wrote; only the reservation is capped, and `take` refuses a count past the buffer.
    let mut sso_orgs = SmallVec::with_capacity(n.min(64));
    for _ in 0..n {
        sso_orgs.push(graftyard_identity::OrgId(AccountId(graftyard_types::DbId(d.u64()? as i64))));
    }
    Ok(Principal { actor, scopes, credential, sso_orgs })
}

/// A push's serde form is the base64 of `to_wire`, so a member's JSON `cmd` carries the format explicitly and a field
/// a release does not know is never dropped silently. Deserializing a format this release does not read fails with
/// `WireError::Format`'s message; a host answers `Unsupported` for it (`group::decode_commit`).
impl Serialize for Push {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::pack::b64::encode(&self.to_wire()))
    }
}

impl<'de> Deserialize<'de> for Push {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Push, D::Error> {
        let s = String::deserialize(d)?;
        let b = crate::pack::b64::decode(&s).ok_or_else(|| serde::de::Error::custom("push is not base64"))?;
        Push::from_wire(&b).map_err(serde::de::Error::custom)
    }
}

impl Record for Push {
    fn encode(&self, out: &mut Vec<u8>) {
        self.encode_with(out, self.pack.as_ref());
    }
}

impl Record for RepoEvent {
    fn encode(&self, out: &mut Vec<u8>) {
        let mut e = Enc(out);
        let (push, actor, updates, pack) = match self {
            RepoEvent::Refs { push, actor, updates, pack } => (push, actor, updates, pack),
            RepoEvent::Promoted(p) => {
                e.u8(2);
                e.u64(p.from.0);
                e.u64(p.to.0);
                encode_pack(&mut e, &p.pack);
                return;
            }
            RepoEvent::Archived(a) => {
                e.u8(3);
                e.str(&a.key.to_string());
                e.u64(a.from.0);
                e.u64(a.to.0);
                e.u64(a.from_at.0);
                e.u64(a.to_at.0);
                e.0.extend_from_slice(&a.digest.0);
                return;
            }
            RepoEvent::Refused { push, refs } => {
                e.u8(1);
                e.u128(push.0.0);
                e.count(refs.len());
                for (n, r) in refs {
                    e.bytes(n.as_bytes());
                    e.u8(reason_tag(r));
                    if let RejectReason::Agent(a) = r {
                        graftyard_fold::canon::write(e.0, a);
                    }
                }
                return;
            }
            RepoEvent::IssueOpened { n, capture } => return tagged(out, 4, &(n, capture)),
            RepoEvent::PrOpened { n, head, base, capture } => return tagged(out, 5, &(n, head, base, capture)),
            RepoEvent::PrClosed { n, final_head } => return tagged(out, 6, &(n, final_head)),
            RepoEvent::IssueChanged { n, change, actor } => return tagged(out, 7, &(n, change, actor)),
            RepoEvent::Comment(c) => return tagged(out, 8, c),
            RepoEvent::Review(r) => return tagged(out, 9, r),
            RepoEvent::Labels(l) => return tagged(out, 10, l),
            RepoEvent::Rule(r) => return tagged(out, 11, r),
            RepoEvent::Settings(s) => return tagged(out, 12, s),
            RepoEvent::RequiredCheck { sha, name, source, version, conclusion } => {
                return tagged(out, 13, &(sha, name, source, version, conclusion));
            }
            RepoEvent::CheckRun(c) => return tagged(out, 14, c),
            RepoEvent::CheckSuite(c) => return tagged(out, 15, c),
            RepoEvent::Status(st) => return tagged(out, 16, st),
            RepoEvent::Release { id, record, tag, actor } => return tagged(out, 17, &(id, record, tag, actor)),
            RepoEvent::ReleaseAsset { release, id, asset, actor } => {
                return tagged(out, 18, &(release, id, asset, actor));
            }
            RepoEvent::LfsObject { blob, actor } => return tagged(out, 19, &(blob, actor)),
            RepoEvent::LfsLock(l) => return tagged(out, 20, l),
            RepoEvent::TestMerged { n, base, head, result, pack } => {
                return tagged(out, 21, &(n, base, head, result, pack));
            }
            RepoEvent::ConsumerCursor { consumer, through } => return tagged(out, 22, &(consumer, through)),
            // Tags 21 and 22 are M2-WP5's `TestMerged` and `ConsumerCursor`.
            RepoEvent::Merged { n, base, head, method, also, pack, verified, engine, by } => {
                return tagged(out, 23, &(n, base, head, method, also, pack, verified, engine, by));
            }
            RepoEvent::Queue(q) => return tagged(out, 24, q),
            // M3-WP3: tags 25 and 26.
            RepoEvent::Collaborator { who, permission } => return tagged(out, 25, &(who, permission)),
            RepoEvent::Invitation(i) => return tagged(out, 26, i),
            // AM1-WP2: tags 27 to 30.
            RepoEvent::Provenance { push, list } => return tagged(out, 27, &(push, list)),
            RepoEvent::AgentMeta { n, meta } => return tagged(out, 28, &(n, meta)),
            RepoEvent::AgentGate(g) => return tagged(out, 29, g),
            RepoEvent::AgentPolicy(p) => return tagged(out, 30, p),
            // AM1-WP3: tags 31 and 32.
            RepoEvent::TaskCreated(t) => return tagged(out, 31, t),
            RepoEvent::TaskUpdated { session, state, pr, summary, actor } => {
                return tagged(out, 32, &(session, state, pr, summary, actor));
            }
            // Format 32.13: tags 33 and 34.
            RepoEvent::Created { actor } => return tagged(out, 33, actor),
            RepoEvent::Deleted { retain_until, actor } => return tagged(out, 34, &(retain_until, actor)),
            // AM1-WP4: tags 35 to 38.
            RepoEvent::LeaseAcquire { lease, plan } => return tagged(out, 35, &(lease, plan)),
            RepoEvent::LeaseRenew { id, expires } => return tagged(out, 36, &(id, expires)),
            RepoEvent::LeaseRelease { ids, by } => return tagged(out, 37, &(ids, by)),
            RepoEvent::PathSet(p) => return tagged(out, 38, p),
            // Format 32.15: tag 39.
            RepoEvent::Fanout { k } => return tagged(out, 39, k),
            // M4-WP1, 32.16: tags 40 and 41.
            RepoEvent::Hook { id, record, actor, created } => return tagged(out, 40, &(id, record, actor, created)),
            RepoEvent::HookCursor(c) => return tagged(out, 41, c),
            // M4-WP2, 32.19: tag 42.
            RepoEvent::Watchers(u) => return tagged(out, 42, u),
            RepoEvent::Split(x) => return tagged(out, 43, x),
            // M4-WP3, 32.23: tags 44 and 45.
            RepoEvent::ActionsSecret { scope, name, record, actor } => {
                return tagged(out, 44, &(scope, name, record, actor));
            }
            RepoEvent::ActionsVariable { scope, name, record, actor } => {
                return tagged(out, 45, &(scope, name, record, actor));
            }
            // R24, 32.24: tag 46.
            RepoEvent::WorkflowJob(u) => return tagged(out, 46, u),
            RepoEvent::Compacted(c) => return tagged(out, 47, c),
            // F20, 32.30: tag 48.
            RepoEvent::Assigned { n, add, remove, actor } => return tagged(out, 48, &(n, add, remove, actor)),
            // AM3-WP3's host pause, 32.33: tag 49.
            RepoEvent::TaskResumed { session, snapshot } => return tagged(out, 49, &(session, snapshot)),
            // AM3-WP2a, 32.34: tag 50.
            RepoEvent::Genesis { owner, network, name, fork_of } => {
                return tagged(out, 50, &(owner, network, name, fork_of));
            }
            // Milestones, 32.37: tag 51.
            RepoEvent::Milestones(m) => return tagged(out, 51, m),
            // M7-WP12, `REPO_FORMAT_GC`: tag 52.
            RepoEvent::Gc(g) => return tagged(out, 52, g),
            // M7-WP13, 32.46: tag 53.
            RepoEvent::SiteAdmin { admin, action, reason, until } => {
                return tagged(out, 53, &(admin, action, reason, until));
            }
            // M7-WP11, `crate::merge::REPO_FORMAT_RULES`: tag 54.
            RepoEvent::LastPush { n, head, pusher } => return tagged(out, 54, &(n, head, pusher)),
            // AM4-WP2.
            RepoEvent::InsightVerdict(v) => return tagged(out, crate::insights::INSIGHT_TAG, v),
            // AM3-WP6, 32.55: tag 56.
            RepoEvent::Audit(a) => return tagged(out, 56, a),
            // M7-WP6.
            RepoEvent::Imported(b) => return tagged(out, crate::import::IMPORT_TAG, b),
            // F254.
            RepoEvent::Attachment(x) => return tagged(out, crate::import::ATTACHMENT_TAG, x),
        };
        e.u8(0);
        e.u128(push.0.0);
        e.option(actor.as_ref(), |e, a| e.u64(a.0.0 as u64));
        e.count(updates.len());
        for u in updates {
            e.bytes(u.name.as_bytes());
            e.option(u.expect.as_ref(), |e, o| e.0.extend_from_slice(&o.0));
            e.option(u.new.as_ref(), |e, o| e.0.extend_from_slice(&o.0));
        }
        e.option(pack.as_ref(), encode_pack);
    }
}

/// A Milestone 2 event's bytes: its fixed tag, then its payload by the canonical rule.
fn tagged<T: Serialize + ?Sized>(out: &mut Vec<u8>, tag: u8, payload: &T) {
    out.push(tag);
    graftyard_fold::canon::write(out, payload);
}

impl Command for Push {
    type Fold = RepoFold;
    type Dep = IdentityDep;
    type Out = PushOut;
    type Err = PushErr;

    /// 32.55 whenever the push carries the audit mark, else the form it would wrap (`Push::guard_format`).
    fn format(&self) -> Format {
        if self.audit.is_some() { REPO_FORMAT_AUDIT } else { self.guard_format() }
    }
    /// Core, and Metadata too when the push carries provenance, whose `Provenance` event is a Metadata row, or is
    /// 32.14 with `changed` paths, whose `PathSet` is.
    fn tiers(&self) -> TierSet {
        let path_set = self.lease_mark() && !self.changed.is_empty();
        if self.provenance.is_empty() && !path_set { TierSet::CORE } else { TierSet::CORE.union(TierSet::METADATA) }
    }
    /// The actor's `Account` and token rows, and the owner's and enterprise's `Authz`, named by the fold's
    /// `RepoSettings`.
    /// A fork push in format 32.39 also reads the base's chain (the fork's `fork_of`) and the base owner's `Authz`
    /// (`fork-mode`). A 32.55 push under a stored token reads the install's `Authz` too, whose `AgentApp` rows say
    /// whether a user-to-server token's App makes the push an agent's (`crate::audit::actor`).
    fn deps(&self, fold: &RepoFold) -> SmallVec<[ChainId; 3]> {
        let mut d = credential_chains(&self.actor.credential_shard(), None);
        d.extend(authz_chains(fold.authz_owner(), fold.authz_enterprise()));
        with_install(&mut d, &self.actor);
        let install = ChainId::Authz(graftyard_identity::install_account());
        if self.audit.is_some() && matches!(self.actor.credential, Credential::Stored(_)) && !d.contains(&install) {
            d.push(install);
        }
        // A fork with GC on reads its root for GC's guard (F229, `walked_past_gc`).
        if let Some(root) = gc_root(&*fold.core)
            && !d.contains(&ChainId::Repo(root))
        {
            d.push(ChainId::Repo(root));
        }
        if let (Some(owner), Some((base, _))) =
            (self.base_owner, crate::tiers::fork(&*fold.core).and_then(|f| f.fork_of))
        {
            for c in [ChainId::Repo(base), ChainId::Authz(owner)] {
                if !d.contains(&c) {
                    d.push(c);
                }
            }
        }
        d
    }
    fn decide(
        &self,
        s: &RepoScratch<'_>,
        deps: &[(ChainId, IdentityDep)],
    ) -> Result<(SmallVec<[RepoEvent; 4]>, PushOut), PushErr> {
        let cred: CredentialShard = self.actor.credential_shard();
        // A push names its account and its token, so the leader re-reads both; an installation token names its `jti`.
        if cred.key.is_none() || (cred.account.is_none() && !matches!(self.actor.actor, Actor::App { .. })) {
            return Err(PushErr::Unauthorized(CredentialRefusal::NoToken));
        }
        check_credential(&cred, Own::Other, deps).map_err(PushErr::Unauthorized)?;
        if !may_write(&self.actor, s, deps) {
            return Err(PushErr::Forbidden);
        }
        self.walked_past_gc(s.core(), deps)?;
        // The class from the install's rows this entry read, never the edge's: an unflagged App is not an `Agent` in
        // the first decision after the unflag commits (LF-2).
        let install = install_authz(deps);
        // The rows the task, policy and lease checks read: the repository's own, or for a fork push in 32.39 the
        // base's, with the base's id and its owner's `Authz` (`fork-mode`).
        let (rows, owner, repo): (&dyn Read, _, _) = match self.base(s, deps)? {
            Some((b, owner)) => (b, Some(owner), Some(b.repo)),
            None => {
                let owner = authz_folds(deps).into_iter().find(|a| a.owner().is_some() && a.owner() == s.authz_owner());
                (s.core(), owner, s.fold().repo)
            }
        };
        // The lease rows the `AgentsExclusive` check and `PathSet.planned` read, at the entry's time.
        let view = match (owner, repo) {
            (Some(owner), Some(repo)) => Some(crate::lease::LeaseView { core: rows, owner, repo, at: s.at() }),
            _ => None,
        };
        let (verified, decided) = match crate::agent::actor_kind(&self.actor, install) {
            crate::agent::ActorKind::Agent(mut a) => {
                // A token's `task` claim binds it to that task while the task reads live here (AM1-WP3): its prefix
                // and its requester. A claim on a task that reads cancelled, timed out, or paused binds nothing.
                if let (Some(t), Some(owner)) = (crate::task::claim(&self.actor), owner)
                    && let Some(repo) = repo
                    && let Some(row) = crate::task::live_run_task(rows, owner, install, repo, s.at(), a.app, t)
                {
                    a.task = Some(t.clone());
                    a.requester = row.requester;
                }
                let session_ref = a.task.as_ref().filter(|_| crate::task::is_workspace(install, a.app)).and_then(|t| {
                    RefName::parse(format!("{}{}", crate::agent::SESSION_REFS, t.text()).as_bytes()).ok()
                });
                let d = self.decide_refs(s, rows, Some((&a, install)), session_ref.as_ref(), view.as_ref());
                (a.task, d)
            }
            // Humans, bots, `Graftyard MCP`, and user tokens are never refused by a lease, but their 32.14 pushes
            // still write `PathSet`.
            _ => (None, self.decide_refs(s, rows, None, None, view.as_ref())),
        };
        let (mut events, out) = decided?;
        // 32.55: who the push was, right after its `Refs`, from this command and the folds this entry read.
        if let Some(mark) = self.audit
            && let Some(i) = events.iter().position(|e| matches!(e, RepoEvent::Refs { .. }))
        {
            let token = stored_token(&self.actor, deps);
            let a = crate::audit::actor(self, mark, install, token, verified.as_ref());
            events.insert(i + 1, RepoEvent::Audit(a));
        }
        Ok((events, out))
    }
    /// Each ref as the first decide answered it: `Ok` if a stored `Refs` applied it, else the reason a stored
    /// `Refused` gives. A ref in neither (a row with no `Refused`) is reported `Stale`.
    fn replay(&self, events: &[RepoEvent]) -> PushOut {
        let mut was: BTreeMap<&RefName, RefOutcome> = BTreeMap::new();
        for ev in events {
            match ev {
                RepoEvent::Refs { updates, .. } => was.extend(updates.iter().map(|u| (&u.name, RefOutcome::Ok))),
                RepoEvent::Refused { refs, .. } => {
                    was.extend(refs.iter().map(|(n, r)| (n, RefOutcome::Rejected(r.clone()))))
                }
                _ => {}
            }
        }
        PushOut {
            refs: self
                .updates
                .iter()
                .map(|u| {
                    (u.name.clone(), was.get(&u.name).cloned().unwrap_or(RefOutcome::Rejected(RejectReason::Stale)))
                })
                .collect(),
        }
    }
}

/// A reason's byte in `RepoEvent::Refused`'s canonical encoding, fixed per reason so that reordering the enum cannot
/// change a digest.
fn reason_tag(r: &RejectReason) -> u8 {
    match r {
        RejectReason::Stale => 0,
        RejectReason::NonFastForward => 1,
        RejectReason::Hidden => 2,
        RejectReason::TooManyRefs => 3,
        RejectReason::Atomic => 4,
        RejectReason::NameConflict => 5,
        RejectReason::AtomicTransaction => 6,
        RejectReason::Agent(_) => 7,
    }
}

/// Every pack the events name, for the shard's `IngestCursor` catch-up: an import's items' too.
pub fn packs_of(events: &[Ev<Push>]) -> Vec<PackRef> {
    events
        .iter()
        .flat_map(|ev| match ev {
            RepoEvent::Refs { pack, .. } | RepoEvent::TestMerged { pack, .. } | RepoEvent::Merged { pack, .. } => {
                pack.clone().into_iter().collect()
            }
            RepoEvent::Queue(QueueEvent::GroupBuilt { pack, .. }) => pack.clone().into_iter().collect(),
            RepoEvent::Imported(b) => {
                let items: Vec<RepoEvent> = b.items.iter().map(|i| i.event.clone()).collect();
                packs_of(&items)
            }
            _ => Vec::new(),
        })
        .collect()
}

/// Every stored pack a repository entry names, with its checksum and length: `packs_of`, and a promotion's or a roll's
/// own pack. What a copy of the install owes (the vault, the lifeboat).
pub fn stored_packs(events: &[Ev<Push>]) -> Vec<(crate::pack::PackId, graftyard_types::Digest, u64)> {
    let mut all = packs_of(events);
    for ev in events {
        match ev {
            RepoEvent::Promoted(p) => all.push(p.pack.clone()),
            RepoEvent::Compacted(c) => all.push(c.produced.clone()),
            RepoEvent::Gc(crate::gc::GcEvent::Collect(c)) => {
                all.extend(std::iter::once(c.live.clone()).chain(c.cruft.clone()))
            }
            _ => {}
        }
    }
    all.into_iter()
        .filter_map(|p| match p {
            PackRef::Stored { id, checksum, bytes, .. } => Some((id, checksum, bytes)),
            PackRef::Inline(_) => None,
        })
        .collect()
}

/// What a repository member commits: a client's `Push`, a consumer's `PrSync` (`crate::prsync`), or an issue, pull
/// request, release, or LFS command from the edge (`crate::issue_ops::call`). A push keeps its wire form, the base64
/// of `Push::to_wire`, so an edge that sends only pushes is unchanged; a sync is `{"prSync": ..}`, which only a member
/// whose release reads `REPO_FORMAT_V3` decodes, and an issue command `{"issue": ..}`, which names its format first, as
/// does a merge command `{"merge": ..}` (32.4) and the transfer's `Settings`, `{"transfer": ..}` (32.10).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum RepoCmd {
    Push(Push),
    Sync(crate::prsync::PrSync),
    Issue(Box<crate::issue_ops::call::IssueCall>),
    /// A merge or merge-queue command (`crate::merge_call`), `{"merge": ..}`, format 32.4.
    Merge(Box<crate::merge_call::MergeCall>),
    /// The transfer's own `Settings` (`crate::transfer`), `{"transfer": ..}`, format 32.10: only a finisher sends it.
    Transfer(crate::transfer::TransferSettings),
    /// The `Webhooks` consumer's cursor (`crate::hooks`), `{"hookCursor": ..}`, format 32.16.
    HookCursor(crate::hooks::HookCursorCmd),
    /// A create's or a delete's finisher step (`crate::lifecycle`), `{"lifecycle": ..}`, format 32.17 (F59).
    Lifecycle(crate::lifecycle::Lifecycle),
    /// The `Counts` consumer's watcher rows (`crate::watch`), `{"counts": ..}`, format 32.19.
    Counts(crate::watch::CountsCmd),
    /// `Notify`'s or `Search`'s cursor (`crate::watch`), `{"consumerCursor": ..}`, format 32.19.
    ConsumerCursor(crate::watch::ConsumerCursorCmd),
    /// `RunOwner`'s check suite, check runs, and required checks (`crate::run_checks`), `{"runChecks": ..}`,
    /// format 32.21.
    RunChecks(crate::run_checks::RunChecksCmd),
    /// A site admin's unlock (`crate::site_admin`), `{"siteAdmin": ..}`, format 32.46.
    SiteAdmin(crate::site_admin::SiteAdminCmd),
    /// One step of an import (`crate::import`), `{"import": ..}`, format `crate::import::REPO_FORMAT_IMPORT`.
    Import(crate::import::ImportCmd),
    /// F229's network GC (`crate::gc::GcCmd`), `{"gc": ..}`, format `crate::gc::REPO_FORMAT_GC_NETWORK`: only a
    /// leader of this release sends it.
    Gc(crate::gc::GcCmd),
}

#[derive(Clone, Debug, PartialEq)]
pub enum RepoOut {
    Push(PushOut),
    Sync(crate::prsync::SyncOut),
    Issue(crate::issue_ops::call::IssueCallOut),
    Merge(crate::merge_call::MergeCallOut),
    Transfer(crate::transfer::TransferOut),
    HookCursor(crate::hooks::HookCursorOut),
    Lifecycle(crate::lifecycle::LifecycleOut),
    Counts(crate::watch::CountsOut),
    RunChecks(crate::run_checks::RunChecksOut),
    /// A site admin's unlock committed.
    SiteAdmin,
    Import(crate::import::ImportOut),
    /// A `GcCmd` committed.
    Gc,
}

/// An issue command's refusal carries its render request too, so the member renders the client's error reply.
#[derive(Clone, Debug, PartialEq)]
pub enum RepoErr {
    Push(PushErr),
    Issue { err: crate::issue_ops::IssueErr, render: serde_json::Value },
    Merge { n: crate::issues::IssueNumber, err: crate::merge::MergeError, render: serde_json::Value },
    Transfer(crate::transfer::TransferErr),
    Lifecycle(crate::lifecycle::LifecycleErr),
    SiteAdmin(crate::site_admin::SiteAdminErr),
    Import(crate::import::ImportErr),
    Gc(crate::gc::GcErr),
}

impl crate::smart::PushOutOf for RepoOut {
    fn push_out(&self) -> Option<&PushOut> {
        match self {
            RepoOut::Push(p) => Some(p),
            RepoOut::Sync(_)
            | RepoOut::Issue(_)
            | RepoOut::Merge(_)
            | RepoOut::Transfer(_)
            | RepoOut::HookCursor(_)
            | RepoOut::Lifecycle(_)
            | RepoOut::Counts(_)
            | RepoOut::RunChecks(_)
            | RepoOut::SiteAdmin
            | RepoOut::Import(_)
            | RepoOut::Gc => None,
        }
    }
}

impl Serialize for RepoCmd {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        enum Tagged<'a> {
            PrSync(&'a crate::prsync::PrSync),
            Issue(&'a crate::issue_ops::call::IssueCall),
            Merge(&'a crate::merge_call::MergeCall),
            Transfer(&'a crate::transfer::TransferSettings),
            HookCursor(&'a crate::hooks::HookCursorCmd),
            Lifecycle(&'a crate::lifecycle::Lifecycle),
            Counts(&'a crate::watch::CountsCmd),
            ConsumerCursor(&'a crate::watch::ConsumerCursorCmd),
            RunChecks(&'a crate::run_checks::RunChecksCmd),
            SiteAdmin(&'a crate::site_admin::SiteAdminCmd),
            Import(&'a crate::import::ImportCmd),
            Gc(&'a crate::gc::GcCmd),
        }
        match self {
            RepoCmd::Push(p) => p.serialize(s),
            RepoCmd::Sync(c) => Tagged::PrSync(c).serialize(s),
            RepoCmd::Issue(c) => Tagged::Issue(c).serialize(s),
            RepoCmd::Merge(c) => Tagged::Merge(c).serialize(s),
            RepoCmd::Transfer(c) => Tagged::Transfer(c).serialize(s),
            RepoCmd::HookCursor(c) => Tagged::HookCursor(c).serialize(s),
            RepoCmd::Lifecycle(c) => Tagged::Lifecycle(c).serialize(s),
            RepoCmd::Counts(c) => Tagged::Counts(c).serialize(s),
            RepoCmd::ConsumerCursor(c) => Tagged::ConsumerCursor(c).serialize(s),
            RepoCmd::RunChecks(c) => Tagged::RunChecks(c).serialize(s),
            RepoCmd::SiteAdmin(c) => Tagged::SiteAdmin(c).serialize(s),
            RepoCmd::Import(c) => Tagged::Import(c).serialize(s),
            RepoCmd::Gc(c) => Tagged::Gc(c).serialize(s),
        }
    }
}

/// An issue command's own error is kept, so a format this release does not read says so.
impl<'de> Deserialize<'de> for RepoCmd {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<RepoCmd, D::Error> {
        use serde::de::Error;
        let v = serde_json::Value::deserialize(d)?;
        let one = |k: &str| v.as_object().filter(|m| m.len() == 1).and_then(|m| m.get(k)).cloned();
        if v.is_string() {
            serde_json::from_value(v).map(RepoCmd::Push).map_err(D::Error::custom)
        } else if let Some(c) = one("prSync") {
            serde_json::from_value(c).map(RepoCmd::Sync).map_err(D::Error::custom)
        } else if let Some(c) = one("issue") {
            serde_json::from_value(c).map(|c| RepoCmd::Issue(Box::new(c))).map_err(D::Error::custom)
        } else if let Some(c) = one("merge") {
            serde_json::from_value(c).map(|c| RepoCmd::Merge(Box::new(c))).map_err(D::Error::custom)
        } else if let Some(c) = one("transfer") {
            serde_json::from_value(c).map(RepoCmd::Transfer).map_err(D::Error::custom)
        } else if let Some(c) = one("hookCursor") {
            serde_json::from_value(c).map(RepoCmd::HookCursor).map_err(D::Error::custom)
        } else if let Some(c) = one("lifecycle") {
            serde_json::from_value(c).map(RepoCmd::Lifecycle).map_err(D::Error::custom)
        } else if let Some(c) = one("counts") {
            serde_json::from_value(c).map(RepoCmd::Counts).map_err(D::Error::custom)
        } else if let Some(c) = one("consumerCursor") {
            serde_json::from_value(c).map(RepoCmd::ConsumerCursor).map_err(D::Error::custom)
        } else if let Some(c) = one("runChecks") {
            serde_json::from_value(c).map(RepoCmd::RunChecks).map_err(D::Error::custom)
        } else if let Some(c) = one("siteAdmin") {
            serde_json::from_value(c).map(RepoCmd::SiteAdmin).map_err(D::Error::custom)
        } else if let Some(c) = one("import") {
            serde_json::from_value(c).map(RepoCmd::Import).map_err(D::Error::custom)
        } else if let Some(c) = one("gc") {
            serde_json::from_value(c).map(RepoCmd::Gc).map_err(D::Error::custom)
        } else {
            Err(D::Error::custom("not a repository command"))
        }
    }
}

impl Record for RepoCmd {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            RepoCmd::Push(p) => p.encode(out),
            RepoCmd::Sync(c) => c.encode(out),
            RepoCmd::Issue(c) => out.extend(serde_json::to_vec(c).expect("an issue command encodes")),
            RepoCmd::Merge(c) => c.cmd.encode(out),
            RepoCmd::Transfer(c) => c.encode(out),
            RepoCmd::HookCursor(c) => c.encode(out),
            RepoCmd::Lifecycle(c) => c.encode(out),
            RepoCmd::Counts(c) => c.encode(out),
            RepoCmd::ConsumerCursor(c) => c.encode(out),
            RepoCmd::RunChecks(c) => c.encode(out),
            RepoCmd::SiteAdmin(c) => c.encode(out),
            RepoCmd::Import(c) => c.encode(out),
            RepoCmd::Gc(c) => c.encode(out),
        }
    }
}

impl RepoCmd {
    /// What the committing leader's marker puts read after an `Acked` (`workers/site`, `Family::after_ok`), or `None`
    /// when they put nothing: a push's stored pack ref, without any inline bytes, and the blob an issue command's
    /// member confirmed, without its reply render. A leader host keeps this with each open ticket in place of the
    /// whole command, which held each render and inline pack a second time beside the core's copy
    /// (`tests/m0/results/admitted-bytes.md`).
    pub fn marked(&self) -> Option<RepoCmd> {
        match self {
            RepoCmd::Push(p) if matches!(p.pack, Some(PackRef::Stored { .. })) => Some(RepoCmd::Push(p.clone())),
            RepoCmd::Issue(c) if c.confirmed.is_some() => {
                let op = c.op.clone();
                let mut slim =
                    crate::issue_ops::call::IssueCall::new(op, c.actor.clone(), c.request, serde_json::Value::Null);
                slim.confirmed = c.confirmed;
                Some(RepoCmd::Issue(Box::new(slim)))
            }
            _ => None,
        }
    }
}

impl Command for RepoCmd {
    type Fold = RepoFold;
    type Dep = IdentityDep;
    type Out = RepoOut;
    type Err = RepoErr;

    fn format(&self) -> Format {
        match self {
            RepoCmd::Push(p) => p.format(),
            RepoCmd::Sync(c) => c.format(),
            RepoCmd::Issue(c) => c.format(),
            RepoCmd::Merge(c) => c.cmd.format(),
            RepoCmd::Transfer(c) => c.format(),
            RepoCmd::HookCursor(_) => crate::hooks::REPO_FORMAT_HOOKS,
            RepoCmd::Lifecycle(c) => c.format(),
            RepoCmd::Counts(_) => crate::watch::REPO_FORMAT_WATCH,
            RepoCmd::ConsumerCursor(c) => c.format(),
            RepoCmd::RunChecks(c) => c.format(),
            RepoCmd::SiteAdmin(c) => c.format(),
            RepoCmd::Import(c) => c.format(),
            RepoCmd::Gc(_) => crate::gc::REPO_FORMAT_GC_NETWORK,
        }
    }
    fn tiers(&self) -> TierSet {
        match self {
            RepoCmd::Push(p) => p.tiers(),
            RepoCmd::Sync(_) => TierSet::CORE,
            RepoCmd::Issue(c) => c.tiers(),
            RepoCmd::Merge(c) => c.cmd.tiers(),
            RepoCmd::Transfer(c) => c.tiers(),
            RepoCmd::HookCursor(c) => c.tiers(),
            RepoCmd::Lifecycle(c) => c.tiers(),
            RepoCmd::Counts(c) => c.tiers(),
            RepoCmd::ConsumerCursor(_) => TierSet::CORE,
            RepoCmd::RunChecks(c) => c.tiers(),
            RepoCmd::SiteAdmin(c) => c.tiers(),
            RepoCmd::Import(c) => c.tiers(),
            RepoCmd::Gc(_) => TierSet::CORE,
        }
    }
    /// A Graftyard-run create reads its user's committed writes: a demoted actor may not create one.
    fn actor(&self) -> Option<graftyard_raft::admit::ActorKey> {
        match self {
            RepoCmd::Issue(c) => c.demote_actor(),
            _ => None,
        }
    }
    fn deps(&self, fold: &RepoFold) -> SmallVec<[ChainId; 3]> {
        match self {
            RepoCmd::Push(p) => p.deps(fold),
            RepoCmd::Sync(_) => SmallVec::new(),
            RepoCmd::Issue(c) => c.deps(fold),
            RepoCmd::Merge(c) => c.cmd.deps(fold),
            RepoCmd::Transfer(c) => c.deps(),
            RepoCmd::HookCursor(_) => SmallVec::new(),
            RepoCmd::Lifecycle(c) => c.deps(fold),
            RepoCmd::Counts(_) | RepoCmd::ConsumerCursor(_) | RepoCmd::RunChecks(_) => SmallVec::new(),
            RepoCmd::SiteAdmin(c) => c.deps(),
            RepoCmd::Import(c) => c.deps(fold),
            RepoCmd::Gc(c) => c.deps(fold),
        }
    }
    fn decide(
        &self,
        s: &RepoScratch<'_>,
        deps: &[(ChainId, IdentityDep)],
    ) -> Result<(SmallVec<[RepoEvent; 4]>, RepoOut), RepoErr> {
        match self {
            RepoCmd::Push(p) => p.decide(s, deps).map(|(e, o)| (e, RepoOut::Push(o))).map_err(RepoErr::Push),
            RepoCmd::Sync(c) => {
                let (e, o) = c.decide_sync(s);
                Ok((e, RepoOut::Sync(o)))
            }
            RepoCmd::Issue(c) => c
                .decide(s, deps)
                .map(|(e, o)| (e, RepoOut::Issue(o)))
                .map_err(|err| RepoErr::Issue { err, render: c.render.clone() }),
            RepoCmd::Merge(c) => c
                .cmd
                .decide(s, deps)
                .map(|(e, out)| (e, RepoOut::Merge(crate::merge_call::MergeCallOut { out, render: c.render.clone() })))
                .map_err(|(n, err)| RepoErr::Merge { n, err, render: c.render.clone() }),
            RepoCmd::Transfer(c) => {
                c.decide(s, deps).map(|(e, o)| (e, RepoOut::Transfer(o))).map_err(RepoErr::Transfer)
            }
            RepoCmd::HookCursor(c) => {
                let (e, o) = c.decide(s);
                Ok((e, RepoOut::HookCursor(o)))
            }
            RepoCmd::Lifecycle(c) => {
                c.decide(s, deps).map(|(e, o)| (e, RepoOut::Lifecycle(o))).map_err(RepoErr::Lifecycle)
            }
            RepoCmd::Counts(c) => {
                let (e, o) = c.decide(s);
                Ok((e, RepoOut::Counts(o)))
            }
            RepoCmd::ConsumerCursor(c) => {
                let (e, o) = c.decide(s);
                Ok((e, RepoOut::Counts(o)))
            }
            RepoCmd::RunChecks(c) => {
                let (e, o) = c.decide(s);
                Ok((e, RepoOut::RunChecks(o)))
            }
            RepoCmd::SiteAdmin(c) => {
                c.decide(s, deps).map(|(e, ())| (e, RepoOut::SiteAdmin)).map_err(RepoErr::SiteAdmin)
            }
            RepoCmd::Import(c) => c.decide(s, deps).map(|(e, o)| (e, RepoOut::Import(o))).map_err(RepoErr::Import),
            RepoCmd::Gc(c) => c.decide(s, deps).map(|e| (e, RepoOut::Gc)).map_err(RepoErr::Gc),
        }
    }
    fn replay(&self, events: &[RepoEvent]) -> RepoOut {
        match self {
            RepoCmd::Push(p) => RepoOut::Push(p.replay(events)),
            RepoCmd::Sync(c) => RepoOut::Sync(Command::replay(c, events)),
            RepoCmd::Issue(c) => RepoOut::Issue(c.replay(events)),
            RepoCmd::Merge(c) => {
                RepoOut::Merge(crate::merge_call::MergeCallOut { out: c.cmd.replay(events), render: c.render.clone() })
            }
            RepoCmd::Transfer(c) => RepoOut::Transfer(c.replay(events)),
            RepoCmd::HookCursor(c) => RepoOut::HookCursor(c.replay(events)),
            RepoCmd::Lifecycle(c) => RepoOut::Lifecycle(c.replay(events)),
            RepoCmd::Counts(c) => RepoOut::Counts(c.replay(events)),
            RepoCmd::ConsumerCursor(c) => RepoOut::Counts(c.replay(events)),
            RepoCmd::RunChecks(c) => RepoOut::RunChecks(c.replay(events)),
            RepoCmd::SiteAdmin(_) => RepoOut::SiteAdmin,
            RepoCmd::Import(c) => RepoOut::Import(c.replay(events)),
            RepoCmd::Gc(_) => RepoOut::Gc,
        }
    }
    /// An issue command without its `render`, the reply the leader renders from its `&Acked`, which no event stores:
    /// over m3org's Authz fold it was 10,262 to 10,426 of a command's 10.8 KB, and the rest, 538 to 635 bytes, is about
    /// what its events store (LM-1 round 15b, `tests/am1/results/lm1-memory.md` on `lm1-memory`). A merge's `encode`
    /// already leaves its render out.
    fn stored_len(&self) -> usize {
        match self {
            // The command encodes as JSON, so `"render": null` in place of the render is the bare command's length.
            RepoCmd::Issue(c) => {
                let render = serde_json::to_vec(&c.render).map_or(0, |v| v.len());
                self.encoded_len() - render.saturating_sub(4)
            }
            _ => self.encoded_len(),
        }
    }
}
