//! An import's repository half, `{"import": ..}`, repository format 32.56 (M7-WP6; `design/SHARED.md`,
//! `rest:migrations`; `design/DESIGN.md`, Shape, "Chains", `ImportBatch`).
//!
//! `graftyard import ghes` (`crate::migration` maps the archive) sends three steps on each imported repository's chain,
//! each one `RepoEvent::Imported(ImportBatch)`:
//!
//! - **Begin** writes the core `importing` row, the design's `importing` flag, naming the import.
//! - **Items** carries the archive's records as `ImportItem`s: each keeps the archive's issue number, `created_at`,
//!   author (`None` is `ghost`), and legacy id. `decide` assigns every new id from the tier's own cursor, maps the
//!   legacy ids an item names (an issue's labels, a review comment's review and parent) to the new ones, refuses a
//!   number or legacy id already used, and refuses any event outside the import set. `apply` writes each item's event
//!   at its `created`, a merged pull request's merged state with no `Merged` event and no tree-diff check, the
//!   `legacy_id` rows, and the number counter past the largest number.
//! - **Finish** clears `importing`.
//!
//! From 32.59 (`REPO_FORMAT_IMPORT_BLOBS`, F254) an `Items` step also carries the archive's files: an LFS object
//! (`LfsObject`), a release asset (`ReleaseAsset`, its release's legacy id translated) and an issue or comment
//! attachment (`RepoEvent::Attachment`, tag `ATTACHMENT_TAG`), each naming a `BlobRef` the driver placed before the
//! step. `decide` cannot re-check a `BlobRef` (`DurableBlob` is built only by `crate::blob::BlobStore::place`), so it
//! trusts the operator's as it trusts the pack, and refuses only one that names no site. A step that carries none
//! encodes at 32.56, so an import of an archive with no files is the 32.56 one.
//!
//! Every consumer that fires something (`Webhooks`, `ActionsTrigger`, `Notify`, `Email`, `RunOwner`, `PrSync`,
//! `MergeQueue`, `Insights`) matches the event kinds it acts on, and `Imported` is none of them, so an import fires no
//! hook, run or notice. `Search` reads it (`crate::search::docs_for`), and the shard catch-up reads its refs and packs
//! (`RepoEvent::updates`, `crate::repo::packs_of`).
//!
//! Only the operator's import sends it: the command names no credential, and `decide` reads the owner's `Authz` as its
//! one dependency, as the finisher's `crate::lifecycle` does, and accepts it only while that chain names the
//! repository `Live`.

use std::collections::BTreeMap;

use graftyard_fold::Read;
use graftyard_identity::{AuthzFold, IdentityDep, RepoEntry};
use graftyard_raft::{Format, TierSet};
use graftyard_types::{AccountId, ChainId, DbId, RequestId, Tier, Timestamp, Ulid};
use serde::{Deserialize, Serialize};
use smallvec::{SmallVec, smallvec};

use crate::issue_ops::RepoView;
use crate::issues::{
    CommentEvent, CommentId, CommentTarget, IssueChange, IssueNumber, LabelEvent, LabelId, MilestoneEvent, PrState,
    RepoReleaseId, ReviewEvent, ReviewId, ReviewState,
};
use crate::refs::ObjectId;
use crate::repo::{RepoEvent, RepoScratch};
use crate::tiers::{IssueRow, get_rec, id_tier, ids, int, n_key, tier_of};

/// M7-WP6: `RepoEvent::Imported` (tag `IMPORT_TAG`) and `ImportCmd`. Its tag and version are the next after main's
/// newest when it merges (`decisions/DECISIONS.md`, "`format-order`"), so no entry of an older format can carry it.
pub const REPO_FORMAT_IMPORT: Format = Format { family: 0x20, version: 56 };
/// `RepoEvent::Imported`'s wire tag: the next after main's last (`InsightVerdict`, 55).
pub const IMPORT_TAG: u8 = 57;
/// F254: an `Items` step that carries an archive file (`LfsObject`, `ReleaseAsset`, `Attachment`). The next after
/// main's newest when it merged (`decisions/DECISIONS.md`, "`format-order`").
pub const REPO_FORMAT_IMPORT_BLOBS: Format = Format { family: 0x20, version: 59 };
/// `RepoEvent::Attachment`'s wire tag: the next after `Imported` (57).
pub const ATTACHMENT_TAG: u8 = 58;
/// The most items one `Items` step carries [guess: about 300 bytes an item keeps an entry under ENTRY_SOFT].
pub const IMPORT_ITEMS_MAX: usize = 256;

/// Wire tags: postcard by position, JSON by name (`crates/git/tests/wire_tags.golden`). Add a variant only at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportStep {
    Begin,
    Items,
    Finish,
}

/// The design's `ImportBatch`, plus the step, which says whether it begins, carries, or ends its import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportBatch {
    pub import: Ulid,
    pub step: ImportStep,
    pub items: Vec<ImportItem>,
}

/// The design's `ImportItem`. `author` is the imported account, `Some(GHOST)` when the archive names a user who was
/// not imported (F255), or `None` when the archive names none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportItem {
    pub event: RepoEvent,
    pub legacy: i64,
    pub created: Timestamp,
    pub author: Option<AccountId>,
    pub merged: Option<ImportMerged>,
}

/// A merged pull request's merge commit, when, and who merged it: `None` for `ghost`, which the merged state records as
/// `GHOST` [inference: `PrState::Merged` names a user, and the archive may name none].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportMerged {
    pub commit: ObjectId,
    pub at: Timestamp,
    pub by: Option<AccountId>,
}

/// The account an imported record names when the archive's user was not imported: GHES's `ghost` (F255). `Ids` never
/// assigns 0 (`graftyard_identity::ids`, `no_block_holds_the_id_0`), so no account is mistaken for it; REST renders
/// GHES's `ghost` user object for it, which stays distinct from a `None` author (an App's, F160), rendered `null`.
pub const GHOST: AccountId = AccountId(DbId(0));

/// What a `legacy_id` row maps. The key's first column is the variant's position: add one only at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LegacyKind {
    /// An issue or pull request, by its number; the row holds its new id.
    Issue,
    /// An issue comment (`#issuecomment-N`).
    Comment,
    /// A pull request review comment (`#discussion_rN`).
    ReviewComment,
    /// A pull request review (`#pullrequestreview-N`).
    Review,
    Release,
    Label,
    Milestone,
    Hook,
    Rule,
    /// A release asset (32.59).
    Asset,
    /// An issue or comment attachment (32.59), by its position in the archive's `attachments` files [inference: the
    /// archive's attachment record carries no id].
    Attachment,
}

/// `RepoEvent::Attachment`'s payload: a file attached to issue or pull request `n`, or to comment `comment` on it, from
/// an import's archive. The metadata `attachment` row, keyed by its blob's oid and its id, which
/// `/<owner>/<repo>/files/<sha256>/<name>` serves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: DbId,
    pub n: IssueNumber,
    pub comment: Option<CommentId>,
    pub name: Box<str>,
    pub content_type: Box<str>,
    pub blob: crate::blob::BlobRef,
    pub uploader: Option<AccountId>,
}

/// `POST` of one import step, from `graftyard import ghes` through the import route (`graftyard import send`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportCmd {
    pub batch: ImportBatch,
    pub request: RequestId,
}

/// Wire tags: JSON by name (`crates/git/tests/wire_tags.golden`). Add a variant only at the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportErr {
    /// The host did not pass the owner's `Authz` fold: fail closed.
    NotRead,
    /// The owner's chain does not name the repository `Live`.
    NotLive,
    /// The repository is deleted.
    Gone,
    /// `Begin` while another import runs on the repository.
    Importing,
    /// `Items` or `Finish` for an import that is not running.
    NotImporting,
    /// An issue, pull request or milestone number the repository already uses.
    NumberUsed(u32),
    /// An event outside the import set, a legacy id imported twice or never imported, or too many items.
    Invalid(Box<str>),
    /// The tier holds no free id: the host leases a block and re-sends.
    NeedIdBlock,
    /// The member's metadata tier is still loading.
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportOut {
    /// Items the step wrote; 0 for a `Begin` or `Finish`, or a re-sent `Begin` that found its import running.
    pub items: u32,
    pub changed: bool,
}

/// The import running on the repository, from the core `importing` row.
pub fn importing(core: &(impl Read + ?Sized)) -> Option<Ulid> {
    get_rec(core, "importing", &[])
}

/// The new id an archive id maps to, from the metadata `legacy_id` row.
pub fn legacy_id(meta: &(impl Read + ?Sized), kind: LegacyKind, legacy: i64) -> Option<DbId> {
    get_rec(meta, "legacy_id", &[int(kind as i64), int(legacy)])
}

/// The issue or pull request number an item's event opens.
pub fn number(ev: &RepoEvent) -> Option<IssueNumber> {
    match ev {
        RepoEvent::IssueOpened { n, .. } | RepoEvent::PrOpened { n, .. } => Some(*n),
        _ => None,
    }
}

/// The kind and id of what an item's event creates, which its `legacy_id` row maps.
pub fn own(ev: &RepoEvent) -> Option<(LegacyKind, DbId)> {
    match ev {
        RepoEvent::IssueOpened { capture, .. } => Some((LegacyKind::Issue, capture.id)),
        RepoEvent::PrOpened { capture, .. } => Some((LegacyKind::Issue, capture.issue.id)),
        RepoEvent::Comment(CommentEvent::Created { id, on, .. }) => {
            let k = if matches!(on, CommentTarget::Review { .. }) {
                LegacyKind::ReviewComment
            } else {
                LegacyKind::Comment
            };
            Some((k, id.0))
        }
        RepoEvent::Review(ReviewEvent::Submitted { id, .. }) => Some((LegacyKind::Review, id.0)),
        RepoEvent::Release { id, .. } => Some((LegacyKind::Release, id.0)),
        RepoEvent::Labels(LabelEvent::Defined { id, .. }) => Some((LegacyKind::Label, id.0)),
        RepoEvent::Milestones(MilestoneEvent::Defined { id, .. }) => Some((LegacyKind::Milestone, *id)),
        RepoEvent::Hook { id, .. } => Some((LegacyKind::Hook, id.0)),
        RepoEvent::Rule(r) => Some((LegacyKind::Rule, r.id)),
        RepoEvent::ReleaseAsset { id, .. } => Some((LegacyKind::Asset, id.0)),
        RepoEvent::Attachment(a) => Some((LegacyKind::Attachment, a.id)),
        _ => None,
    }
}

fn set_own(ev: &mut RepoEvent, new: DbId) {
    match ev {
        RepoEvent::IssueOpened { capture, .. } => capture.id = new,
        RepoEvent::PrOpened { capture, .. } => capture.issue.id = new,
        RepoEvent::Comment(CommentEvent::Created { id, .. }) => *id = CommentId(new),
        RepoEvent::Review(ReviewEvent::Submitted { id, .. }) => *id = ReviewId(new),
        RepoEvent::Release { id, .. } => id.0 = new,
        RepoEvent::Labels(LabelEvent::Defined { id, .. }) => *id = LabelId(new),
        RepoEvent::Milestones(MilestoneEvent::Defined { id, .. }) => *id = new,
        RepoEvent::Hook { id, .. } => id.0 = new,
        RepoEvent::Rule(r) => r.id = new,
        RepoEvent::ReleaseAsset { id, .. } => id.0 = new,
        RepoEvent::Attachment(a) => a.id = new,
        _ => {}
    }
}

/// The item's author on every field of its event that names one, so the event and the item never disagree.
fn set_author(ev: &mut RepoEvent, a: Option<AccountId>) {
    match ev {
        RepoEvent::Refs { actor, .. }
        | RepoEvent::IssueChanged { actor, .. }
        | RepoEvent::Hook { actor, .. }
        | RepoEvent::Milestones(MilestoneEvent::Defined { actor, .. } | MilestoneEvent::Set { actor, .. }) => {
            *actor = a
        }
        RepoEvent::IssueOpened { capture, .. } => capture.author = a,
        RepoEvent::PrOpened { capture, .. } => capture.issue.author = a,
        RepoEvent::Comment(CommentEvent::Created { author, .. }) => *author = a,
        RepoEvent::Review(ReviewEvent::Submitted { reviewer, .. }) => *reviewer = a,
        RepoEvent::Release { record, actor, .. } => {
            *actor = a;
            if let Some(r) = record {
                r.author = a;
            }
        }
        RepoEvent::ReleaseAsset { actor, .. } | RepoEvent::LfsObject { actor, .. } => *actor = a,
        RepoEvent::Attachment(x) => x.uploader = a,
        _ => {}
    }
}

/// Whether the event is one an import may carry: the import-only set (`ImportIssue`, `ImportPull`, `ImportComment`,
/// `ImportReview`, `ImportLabel`, `ImportRelease`), with the refs, milestones, branch protections, webhooks, and
/// closes the archive also holds.
fn importable(ev: &RepoEvent) -> bool {
    match ev {
        RepoEvent::Refs { .. } | RepoEvent::IssueOpened { .. } | RepoEvent::PrClosed { .. } => true,
        RepoEvent::Settings(_) => true,
        RepoEvent::PrOpened { capture, .. } => matches!(capture.state, PrState::Open { .. }),
        RepoEvent::IssueChanged { change: IssueChange::State { open: false, .. }, .. } => true,
        RepoEvent::Comment(CommentEvent::Created { .. }) | RepoEvent::Labels(LabelEvent::Defined { .. }) => true,
        RepoEvent::Review(ReviewEvent::Submitted { state, .. }) => *state != ReviewState::Pending,
        RepoEvent::Rule(r) => r.protection.is_some(),
        RepoEvent::Release { record: Some(_), tag: None, .. } => true,
        RepoEvent::Hook { record: Some(_), created: false, .. } => true,
        RepoEvent::Milestones(MilestoneEvent::Defined { .. } | MilestoneEvent::Set { .. }) => true,
        RepoEvent::LfsObject { .. } | RepoEvent::ReleaseAsset { asset: Some(_), .. } | RepoEvent::Attachment(_) => true,
        _ => false,
    }
}

/// The blob an item's event names: an archive file, which only a 32.59 step carries.
pub fn blob_of(ev: &RepoEvent) -> Option<&crate::blob::BlobRef> {
    match ev {
        RepoEvent::LfsObject { blob, .. } => Some(blob),
        RepoEvent::ReleaseAsset { asset: Some(a), .. } => Some(&a.blob),
        RepoEvent::Attachment(a) => Some(&a.blob),
        _ => None,
    }
}

/// `blob_of`, to fill in: the import route sets an unplaced blob's sites from the buckets that hold it.
pub fn blob_of_mut(ev: &mut RepoEvent) -> Option<&mut crate::blob::BlobRef> {
    match ev {
        RepoEvent::LfsObject { blob, .. } => Some(blob),
        RepoEvent::ReleaseAsset { asset: Some(a), .. } => Some(&mut a.blob),
        RepoEvent::Attachment(a) => Some(&mut a.blob),
        _ => None,
    }
}

/// An item's references to earlier imported records, from archive ids to new ones.
fn translate(ev: &mut RepoEvent, map: &dyn Fn(LegacyKind, i64) -> Option<DbId>) -> Result<(), ImportErr> {
    let get = |k: LegacyKind, l: DbId| {
        map(k, l.0).ok_or_else(|| ImportErr::Invalid(format!("{k:?} {} was never imported", l.0).into()))
    };
    match ev {
        RepoEvent::IssueOpened { capture, .. }
        | RepoEvent::PrOpened { capture: crate::issues::PrCapture { issue: capture, .. }, .. } => {
            for l in capture.labels.iter_mut() {
                *l = LabelId(get(LegacyKind::Label, l.0)?);
            }
        }
        RepoEvent::ReleaseAsset { release, .. } => *release = RepoReleaseId(get(LegacyKind::Release, release.0)?),
        RepoEvent::Attachment(a) => {
            if let Some(c) = &mut a.comment {
                *c = CommentId(get(LegacyKind::Comment, c.0)?);
            }
        }
        RepoEvent::Comment(CommentEvent::Created { on, reply_to, .. }) => {
            let kind = match on {
                CommentTarget::Review { review, .. } => {
                    if let Some(r) = review {
                        *r = ReviewId(get(LegacyKind::Review, r.0)?);
                    }
                    LegacyKind::ReviewComment
                }
                _ => LegacyKind::Comment,
            };
            if let Some(c) = reply_to {
                *c = CommentId(get(kind, c.0)?);
            }
        }
        _ => {}
    }
    Ok(())
}

fn used(meta: &dyn Read, n: IssueNumber) -> bool {
    get_rec::<IssueRow>(meta, "issue", &[n_key(n)]).is_some()
}

/// Whether the owner's chain names `repo` `Live`.
fn live(authz: &AuthzFold, repo: graftyard_types::RepoId) -> bool {
    authz.names.values().any(|e| matches!(e, RepoEntry::Live { repo: r, .. } if *r == repo))
}

impl ImportCmd {
    /// 32.59 for a step that carries an archive file, else 32.56.
    pub fn format(&self) -> Format {
        if self.batch.items.iter().any(|i| blob_of(&i.event).is_some()) {
            REPO_FORMAT_IMPORT_BLOBS
        } else {
            REPO_FORMAT_IMPORT
        }
    }

    pub fn tiers(&self) -> TierSet {
        TierSet::CORE.union(TierSet::METADATA)
    }

    /// The owner's `Authz`, which authorizes the import.
    pub fn deps(&self, fold: &crate::repo::RepoFold) -> SmallVec<[ChainId; 3]> {
        fold.authz_owner().map(ChainId::Authz).into_iter().collect()
    }

    pub fn decide(
        &self,
        s: &RepoScratch<'_>,
        deps: &[(ChainId, IdentityDep)],
    ) -> Result<(SmallVec<[RepoEvent; 4]>, ImportOut), ImportErr> {
        let owner = s.authz_owner().ok_or(ImportErr::NotRead)?;
        let authz = deps
            .iter()
            .find_map(|(c, d)| match (c, d) {
                (ChainId::Authz(o), IdentityDep::Authz(f)) if *o == owner && f.owner == Some(owner) => Some(f),
                _ => None,
            })
            .ok_or(ImportErr::NotRead)?;
        let repo = s.fold().repo.ok_or(ImportErr::NotLive)?;
        if crate::tiers::deleted(s.core()).is_some() {
            return Err(ImportErr::Gone);
        }
        if !live(authz, repo) {
            return Err(ImportErr::NotLive);
        }
        let b = &self.batch;
        let running = importing(s.core());
        match b.step {
            ImportStep::Begin if running == Some(b.import) => {
                return Ok((SmallVec::new(), ImportOut { items: 0, changed: false }));
            }
            ImportStep::Begin if running.is_some() => return Err(ImportErr::Importing),
            ImportStep::Begin => {}
            ImportStep::Items | ImportStep::Finish if running != Some(b.import) => return Err(ImportErr::NotImporting),
            ImportStep::Items | ImportStep::Finish => {}
        }
        if (b.step != ImportStep::Items && !b.items.is_empty()) || b.items.len() > IMPORT_ITEMS_MAX {
            return Err(ImportErr::Invalid("only an Items step carries items, at most IMPORT_ITEMS_MAX".into()));
        }
        let (core, meta) = s.view().ok_or(ImportErr::Unavailable)?;
        let mut v = RepoView::new(s.fold().tiers(), core, meta, s.at());
        let mut local: BTreeMap<(LegacyKind, i64), DbId> = BTreeMap::new();
        let mut items = Vec::with_capacity(b.items.len());
        for it in &b.items {
            let mut ev = it.event.clone();
            if !importable(&ev) {
                return Err(ImportErr::Invalid("an event outside the import set".into()));
            }
            if it.merged.is_some() && !matches!(ev, RepoEvent::PrOpened { .. }) {
                return Err(ImportErr::Invalid("only a pull request is merged".into()));
            }
            if let Some(n) = number(&ev)
                && (n.0 == 0 || used(v.meta(), n))
            {
                return Err(ImportErr::NumberUsed(n.0));
            }
            if blob_of(&ev).is_some_and(|b| b.sites.is_empty()) {
                return Err(ImportErr::Invalid("a file the driver did not place: its blob names no site".into()));
            }
            let names = match &ev {
                RepoEvent::PrClosed { n, .. } | RepoEvent::IssueChanged { n, .. } => Some(*n),
                RepoEvent::Attachment(a) => Some(a.n),
                RepoEvent::Milestones(MilestoneEvent::Set { issue, .. }) => Some(*issue),
                _ => None,
            };
            if names.is_some_and(|n| !used(v.meta(), n)) {
                return Err(ImportErr::Invalid("a close or milestone names no imported issue".into()));
            }
            if let RepoEvent::Release { record: Some(r), .. } = &ev
                && crate::tiers::release_by_tag(v.meta(), &r.tag).is_some()
            {
                return Err(ImportErr::Invalid("a release's tag already has a release".into()));
            }
            if let RepoEvent::Hook { record: Some(h), .. } = &ev
                && !(h.url.0.starts_with("https://") || h.url.0.starts_with("http://"))
            {
                return Err(ImportErr::Invalid("a hook URL is http or https".into()));
            }
            if let RepoEvent::Milestones(MilestoneEvent::Defined { n, .. }) = &ev
                && (*n == 0 || crate::tiers::milestone(v.meta(), *n).is_some())
            {
                return Err(ImportErr::NumberUsed(*n));
            }
            translate(&mut ev, &|k, l| local.get(&(k, l)).copied().or_else(|| legacy_id(v.meta(), k, l)))?;
            match &mut ev {
                // The import replaces whatever the repository holds: each ref expects its value now.
                RepoEvent::Refs { updates, .. } => {
                    for u in updates.iter_mut() {
                        u.expect = v.ref_value(&u.name);
                    }
                }
                // The archive's repository record: the owner and enterprise stay the chain's.
                RepoEvent::Settings(new) => {
                    let cur = v.settings().ok_or(ImportErr::Invalid("the repository has no settings yet".into()))?;
                    new.owner = cur.owner;
                    new.enterprise = cur.enterprise;
                    if new.merge_methods.is_empty() {
                        new.merge_methods = cur.merge_methods.clone();
                    }
                    new.check_retention_days = cur.check_retention_days;
                }
                _ => {}
            }
            set_author(&mut ev, it.author);
            if let Some((k, _)) = own(&ev) {
                if local.contains_key(&(k, it.legacy)) || legacy_id(v.meta(), k, it.legacy).is_some() {
                    return Err(ImportErr::Invalid(format!("{k:?} {} imported twice", it.legacy).into()));
                }
                let cursor = if id_tier(tier_of(&ev)) == Tier::Core { ids(v.core()) } else { ids(v.meta()) };
                let id = cursor.peek().ok_or(ImportErr::NeedIdBlock)?;
                set_own(&mut ev, id);
                local.insert((k, it.legacy), id);
            }
            v.apply(&ev);
            items.push(ImportItem { event: ev, ..it.clone() });
        }
        let out = ImportOut { items: items.len() as u32, changed: true };
        Ok((smallvec![RepoEvent::Imported(ImportBatch { import: b.import, step: b.step, items })], out))
    }

    /// The output for a re-sent step, from the events its first commit stored.
    pub fn replay(&self, events: &[RepoEvent]) -> ImportOut {
        events
            .iter()
            .find_map(|e| match e {
                RepoEvent::Imported(b) => Some(ImportOut { items: b.items.len() as u32, changed: true }),
                _ => None,
            })
            .unwrap_or(ImportOut { items: 0, changed: false })
    }
}

/// The JSON an `ImportCmd` crosses the binding as: `format` first, so a member that does not read the step's format
/// (32.56, or 32.59 for a step with files) refuses it without reading the rest.
#[derive(Serialize, Deserialize)]
struct Wire {
    format: (u16, u16),
    batch: ImportBatch,
    request: RequestId,
}

impl Serialize for ImportCmd {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let f = self.format();
        Wire { format: (f.family, f.version), batch: self.batch.clone(), request: self.request }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for ImportCmd {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<ImportCmd, D::Error> {
        let w = Wire::deserialize(d)?;
        let cmd = ImportCmd { batch: w.batch, request: w.request };
        let f = cmd.format();
        if w.format != (f.family, f.version) {
            return Err(serde::de::Error::custom(format!(
                "import command format {}.{} is not one this release reads for this step",
                w.format.0, w.format.1
            )));
        }
        Ok(cmd)
    }
}

impl graftyard_raft::Record for ImportCmd {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(0x49);
        graftyard_fold::canon::write(out, &(&self.batch, self.request));
    }
}
