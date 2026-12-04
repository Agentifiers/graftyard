//! A `ghe-migrator` archive's records, as `graftyard import ghes` maps them into one repository's import steps
//! (`crate::import`), and the same records read back from an imported repository, which is the `rest:migrations`
//! round trip's export half (`design/SHARED.md`, `rest:migrations`; M7-WP6).
//!
//! The format is GitHub's documented `ghe-migrator` archive [inference: GitHub documents the files and the record types,
//! not every field, so the fields read here are the ones published examples show; untested against a real GHES export,
//! `decisions/DECISIONS.md`, "Decisions for a Pro-only build with no GHES, 2026-10-31"]: a tar.gz of `schema.json`,
//! `<kind>_NNNNNN.json` files that each hold a JSON array of records, `attachments/`, and
//! `repositories/<owner>/<repo>.git`. A record names others by URL: a user by `https://<host>/<login>`, an issue by
//! `.../issues/N`, a pull request by `.../pull/N`, a comment by `...#issuecomment-ID`, a review by
//! `...#pullrequestreview-ID`, a review comment by `...#discussion_rID`, a release by `.../releases/tag/<tag>` with
//! `#release-ID` [inference], a label by `.../labels/<name>`, a milestone by `.../milestones/N`. `legacy` is the
//! number or id the URL ends with. This module reads parsed JSON; the CLI reads the tar.

use std::collections::BTreeMap;

use graftyard_fold::Read;
use graftyard_identity::{EventKind, Url};
use graftyard_types::{AccountId, DbId, RepoId, Timestamp, Ulid};
use serde_json::{Value, json};
use smallvec::SmallVec;

use crate::hooks::{HookContentType, HookId, HookRecord};
use crate::import::{ImportBatch, ImportItem, ImportMerged, ImportStep, LegacyKind};
use crate::issues::{
    BranchRule, CommentEvent, CommentId, CommentTarget, DiffSide, HeadSpec, IssueCapture, IssueChange, IssueNumber,
    LabelEvent, LabelId, LabelName, LineAnchor, MilestoneEvent, PrCapture, PrState, Protection, ReleaseRecord,
    RepoReleaseId, RepoSettings, RequiredChecks, RequiredReviews, ReviewEvent, ReviewId, ReviewState, Visibility,
};
use crate::refs::{ObjectId, RefName, RefUpdate};
use crate::repo::RepoEvent;
use crate::tiers::{CommentRow, IssueRow, LabelRow, PullRow, ReleaseRow, ReviewRow, get_rec, n_key, pull_head};

/// The archive `schema.json` this reader takes and the export writes [inference: published archives carry
/// `{"version": "1.0.1"}`; no other version is documented].
pub const SCHEMA_VERSION: &str = "1.0.1";

/// An archive's JSON files by record kind (`issues`, `pull_requests`, ...), each kind's records in file order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Records(pub BTreeMap<String, Vec<Value>>);

impl Records {
    /// Adds one `<kind>_NNNNNN.json` file's array. `None` for a name that is not a record file.
    pub fn add_file(&mut self, name: &str, body: &[u8]) -> Option<Result<(), String>> {
        let stem = name.strip_suffix(".json")?;
        let (kind, seq) = stem.rsplit_once('_')?;
        if seq.len() != 6 || !seq.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(match serde_json::from_slice::<Vec<Value>>(body) {
            Ok(v) => {
                self.0.entry(kind.to_owned()).or_default().extend(v);
                Ok(())
            }
            Err(e) => Err(format!("{name}: {e}")),
        })
    }

    pub fn of(&self, kind: &str) -> &[Value] {
        self.0.get(kind).map_or(&[], Vec::as_slice)
    }
}

/// How the archive's users map to accounts on this install. A login with no account is `ghost`.
pub trait Accounts {
    fn account(&self, login: &str) -> Option<AccountId>;
    fn login(&self, id: AccountId) -> Option<String>;
}

/// A repository's git data from the archive's bundle: its branches and tags, and the pack that holds their objects,
/// which the CLI places before it plans (inline up to `INLINE_MAX`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Git {
    pub refs: Vec<(RefName, ObjectId)>,
    pub pack: Option<crate::pack::PackRef>,
}

/// One repository's import, mapped and checked: its steps in order, and what the preflight reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// `owner/name` in the archive.
    pub source: String,
    pub steps: Vec<ImportBatch>,
    pub issues: usize,
    pub pulls: usize,
    pub merged: usize,
    pub comments: usize,
    pub reviews: usize,
    pub releases: usize,
    pub hooks: usize,
    /// Logins the archive names that no account on this install has: their records import as `ghost`.
    pub ghosts: Vec<String>,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

pub fn time(v: &Value, k: &str) -> Result<Option<Timestamp>, String> {
    match v.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) => {
            graftyard_wire::parse_iso(t).map(Some).ok_or_else(|| format!("{k}: {t:?} is not ISO 8601"))
        }
        Some(o) => Err(format!("{k}: {o} is not a time")),
    }
}

/// The number or id after `marker` at the end of a URL: `/issues/` gives an issue's number, `#issuecomment-` a
/// comment's id.
pub fn url_id(url: &str, marker: &str) -> Option<i64> {
    let at = url.rfind(marker)? + marker.len();
    let tail = &url[at..];
    let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
    tail[..end].parse().ok().filter(|n| *n > 0)
}

/// `owner/name` of a repository URL, or of the repository a record's URL is under.
pub fn repo_of(url: &str) -> Option<String> {
    let path = url.split_once("://").map_or(url, |(_, p)| p);
    let mut parts = path.split(['/', '#']).skip(1);
    Some(format!("{}/{}", parts.next()?, parts.next()?))
}

/// The login a user URL names.
pub fn login_of(url: &str) -> Option<&str> {
    let path = url.split_once("://").map_or(url, |(_, p)| p);
    path.split('/').nth(1).filter(|l| !l.is_empty())
}

fn branch(r: &str) -> Result<RefName, String> {
    let full = if r.starts_with("refs/") { r.to_owned() } else { format!("refs/heads/{r}") };
    RefName::parse(full.as_bytes()).map_err(|e| format!("{r:?}: {e:?}"))
}

fn oid(v: Option<&str>) -> Result<ObjectId, String> {
    let h = v.ok_or("a missing sha")?;
    ObjectId::parse_hex(h.as_bytes()).ok_or_else(|| format!("{h:?} is not a sha"))
}

fn color(hex: &str) -> [u8; 3] {
    let h = hex.trim_start_matches('#');
    let b = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(0);
    [b(0), b(2), b(4)]
}

/// Maps one repository of `records` (`source`, `owner/name`) to its import steps, `items` at most to a step.
/// `import` names the import; `repo` is the repository's id on this install, which a pull request's head names.
/// The repository record's settings. `owner`, `enterprise`, merge methods and retention are the chain's, which the
/// import's `decide` keeps; the CLI's create sets the owner.
pub fn settings(r: &Value) -> Result<RepoSettings, String> {
    Ok(RepoSettings {
        owner: AccountId(DbId(0)),
        enterprise: None,
        visibility: if r.get("private").and_then(Value::as_bool).unwrap_or(true) {
            Visibility::Private
        } else {
            Visibility::Public
        },
        default_branch: branch(s(r, "default_branch").unwrap_or("main"))?,
        archived: false,
        description: s(r, "description").filter(|d| !d.is_empty()).map(Into::into),
        homepage: s(r, "website").filter(|d| !d.is_empty()).map(|u| Url(u.into())),
        topics: SmallVec::new(),
        has_issues: r.get("has_issues").and_then(Value::as_bool).unwrap_or(true),
        has_wiki: r.get("has_wiki").and_then(Value::as_bool).unwrap_or(false),
        has_projects: false,
        merge_methods: SmallVec::new(),
        delete_branch_on_merge: false,
        allow_auto_merge: false,
        allow_update_branch: false,
        check_retention_days: 90,
    })
}

/// The repository record for `source` (`owner/name`).
pub fn repository<'r>(records: &'r Records, source: &str) -> Result<&'r Value, String> {
    records
        .of("repositories")
        .iter()
        .find(|v| s(v, "url").and_then(repo_of).as_deref() == Some(source))
        .ok_or_else(|| format!("the archive holds no repository {source}"))
}

pub fn plan(
    records: &Records,
    source: &str,
    repo: RepoId,
    import: Ulid,
    who: &dyn Accounts,
    git: Git,
    items_per_step: usize,
) -> Result<Plan, String> {
    let mine = |v: &Value| s(v, "repository").or(s(v, "url")).and_then(repo_of).as_deref() == Some(source);
    let mut ghosts: Vec<String> = Vec::new();
    let mut user = |v: &Value, k: &str| -> Option<AccountId> {
        let login = s(v, k).and_then(login_of)?;
        let a = who.account(login);
        if a.is_none() && !ghosts.iter().any(|g| g == login) {
            ghosts.push(login.to_owned());
        }
        a
    };
    let r = repository(records, source)?;
    let mut items: Vec<ImportItem> = Vec::new();
    let item = |event: RepoEvent, legacy: i64, created: Timestamp, author: Option<AccountId>| ImportItem {
        event,
        legacy,
        created,
        author,
        merged: None,
    };
    let repo_created = time(r, "created_at")?.unwrap_or(Timestamp(0));
    let settings = settings(r)?;
    items.push(item(RepoEvent::Settings(settings), 0, repo_created, None));
    let mut label_legacy: BTreeMap<String, i64> = BTreeMap::new();
    for (i, l) in r.get("labels").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let name = s(l, "name").ok_or("a label has no name")?;
        let legacy = s(l, "url").and_then(|u| url_id(u, "#label-")).unwrap_or(i as i64 + 1);
        label_legacy.insert(name.to_owned(), legacy);
        let ev = LabelEvent::Defined {
            id: LabelId(DbId(legacy)),
            name: LabelName(name.into()),
            color: color(s(l, "color").unwrap_or("ededed")),
            description: s(l, "description").filter(|d| !d.is_empty()).map(Into::into),
        };
        items.push(item(RepoEvent::Labels(ev), legacy, time(l, "created_at")?.unwrap_or(repo_created), None));
    }
    let mut hooks = 0;
    for (i, h) in r.get("webhooks").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let url = s(h, "payload_url").or(s(h, "url")).ok_or("a webhook has no URL")?;
        let events: SmallVec<[EventKind; 8]> = h
            .get("events")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|e| EventKind(e.into()))
            .collect();
        // The archive carries no usable secret, so the owner sets it again [inference: SHARED, `rest:migrations`].
        let record = HookRecord {
            url: Url(url.into()),
            events: if events.is_empty() { smallvec::smallvec![EventKind("push".into())] } else { events },
            content_type: if s(h, "content_type") == Some("form") {
                HookContentType::Form
            } else {
                HookContentType::Json
            },
            active: h.get("active").and_then(Value::as_bool).unwrap_or(true),
            insecure_ssl: h.get("insecure_ssl").is_some_and(|v| v.as_bool() == Some(true) || v.as_str() == Some("1")),
            secret: None,
            retry: false,
        };
        let ev = RepoEvent::Hook { id: HookId(DbId(i as i64 + 1)), record: Some(record), actor: None, created: false };
        items.push(item(ev, i as i64 + 1, time(h, "created_at")?.unwrap_or(repo_created), None));
        hooks += 1;
    }
    // The bundle's refs and the pack of its objects, in a step of their own: an inline pack is up to `INLINE_MAX`,
    // most of an entry.
    let mut git_step = None;
    if !git.refs.is_empty() {
        let updates = git.refs.iter().map(|(name, o)| RefUpdate { name: name.clone(), expect: None, new: Some(*o) });
        let ev = RepoEvent::Refs {
            push: graftyard_types::RequestId(import),
            actor: None,
            updates: updates.collect(),
            pack: git.pack.clone(),
        };
        git_step = Some(item(ev, 0, repo_created, None));
    }
    for m in records.of("milestones").iter().filter(|v| mine(v)) {
        let url = s(m, "url").unwrap_or_default();
        let n = url_id(url, "/milestones/").ok_or_else(|| format!("{url:?} names no milestone"))?;
        let ev = MilestoneEvent::Defined {
            n: n as u32,
            id: DbId(n),
            title: s(m, "title").unwrap_or_default().into(),
            description: s(m, "description").filter(|d| !d.is_empty()).map(Into::into),
            open: s(m, "state") != Some("closed"),
            due_on: time(m, "due_on")?,
            actor: None,
        };
        let created = time(m, "created_at")?.unwrap_or(repo_created);
        let author = user(m, "user");
        items.push(item(RepoEvent::Milestones(ev), n, created, author));
    }
    let labels_of = |v: &Value| -> SmallVec<[LabelId; 4]> {
        v.get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str().and_then(|u| u.rsplit_once("/labels/")).map(|(_, n)| n).or(s(l, "name")))
            .filter_map(|n| label_legacy.get(&unpercent(n)).map(|l| LabelId(DbId(*l))))
            .collect()
    };
    // Issues and pull requests in number order, each with its close and milestone after it.
    let mut opened: Vec<(i64, ImportItem, Vec<ImportItem>)> = Vec::new();
    let (mut issues, mut pulls, mut merged_n) = (0, 0, 0);
    for v in records.of("issues").iter().filter(|v| mine(v)) {
        let url = s(v, "url").unwrap_or_default();
        let n = url_id(url, "/issues/").ok_or_else(|| format!("{url:?} names no issue"))?;
        let created = time(v, "created_at")?.ok_or_else(|| format!("{url}: no created_at"))?;
        let author = user(v, "user");
        let capture = IssueCapture {
            id: DbId(n),
            author,
            title: s(v, "title").unwrap_or_default().into(),
            body: s(v, "body").unwrap_or_default().into(),
            labels: labels_of(v),
            assignees: SmallVec::new(),
        };
        let mut after = Vec::new();
        if let Some(closed) = time(v, "closed_at")? {
            let change = IssueChange::State { open: false, reason: None };
            let ev = RepoEvent::IssueChanged { n: IssueNumber(n as u32), change, actor: None };
            after.push(item(ev, n, closed, None));
        }
        after.extend(milestone_set(v, n, created)?);
        opened.push((n, item(RepoEvent::IssueOpened { n: IssueNumber(n as u32), capture }, n, created, author), after));
        issues += 1;
    }
    for v in records.of("pull_requests").iter().filter(|v| mine(v)) {
        let url = s(v, "url").unwrap_or_default();
        let n = url_id(url, "/pull/").ok_or_else(|| format!("{url:?} names no pull request"))?;
        let created = time(v, "created_at")?.ok_or_else(|| format!("{url}: no created_at"))?;
        let author = user(v, "user");
        let (base, head) = (v.get("base").unwrap_or(&Value::Null), v.get("head").unwrap_or(&Value::Null));
        let head_sha = oid(s(head, "sha"))?;
        let capture = PrCapture {
            head_sha,
            base_sha: oid(s(base, "sha"))?,
            state: PrState::Open { draft: v.get("work_in_progress").and_then(Value::as_bool).unwrap_or(false) },
            labels: Vec::new(),
            issue: IssueCapture {
                id: DbId(n),
                author,
                title: s(v, "title").unwrap_or_default().into(),
                body: s(v, "body").unwrap_or_default().into(),
                labels: labels_of(v),
                assignees: SmallVec::new(),
            },
            changes_from: None,
        };
        // A head from another repository keeps its branch name under this one [inference: forks do not persist
        // through a migration, as GitHub documents for ghe-migrator].
        let ev = RepoEvent::PrOpened {
            n: IssueNumber(n as u32),
            head: HeadSpec { repo, branch: branch(s(head, "ref").unwrap_or("unknown"))? },
            base: branch(s(base, "ref").unwrap_or("main"))?,
            capture,
        };
        let mut it = item(ev, n, created, author);
        let mut after = Vec::new();
        match (time(v, "merged_at")?, time(v, "closed_at")?) {
            (Some(at), _) => {
                let commit = oid(s(v, "merge_commit_sha"))?;
                let by = merger(records, url).and_then(|l| who.account(l)).or(author);
                it.merged = Some(ImportMerged { commit, at, by });
                merged_n += 1;
            }
            (None, Some(closed)) => {
                let ev = RepoEvent::PrClosed { n: IssueNumber(n as u32), final_head: head_sha };
                after.push(item(ev, n, closed, None));
            }
            (None, None) => {}
        }
        after.extend(milestone_set(v, n, created)?);
        opened.push((n, it, after));
        pulls += 1;
    }
    opened.sort_by_key(|(n, ..)| *n);
    if let Some(w) = opened.windows(2).find(|w| w[0].0 == w[1].0) {
        return Err(format!("number {} is both an issue and a pull request", w[0].0));
    }
    for (_, it, after) in opened {
        items.push(it);
        items.extend(after);
    }
    // Reviews before the review comments that name them; comments in time order, so a reply follows its parent.
    let mut reviews = 0;
    let mut rs: Vec<(Timestamp, ImportItem)> = Vec::new();
    for v in records.of("pull_request_reviews").iter().filter(|v| mine(v)) {
        let url = s(v, "url").unwrap_or_default();
        let (n, id) = (url_id(url, "/pull/"), url_id(url, "#pullrequestreview-"));
        let (Some(n), Some(id)) = (n, id) else { return Err(format!("{url:?} names no review")) };
        let state = match s(v, "state") {
            Some("APPROVED") | Some("approved") | Some("40") => ReviewState::Approved,
            Some("CHANGES_REQUESTED") | Some("changes_requested") | Some("30") => ReviewState::ChangesRequested,
            _ => ReviewState::Commented,
        };
        let created = time(v, "submitted_at")?.or(time(v, "created_at")?).unwrap_or(repo_created);
        let author = user(v, "user");
        let ev = ReviewEvent::Submitted {
            id: ReviewId(DbId(id)),
            n: IssueNumber(n as u32),
            reviewer: author,
            state,
            commit: oid(s(v, "head_sha").or(s(v, "commit_id")))?,
            body: s(v, "body").unwrap_or_default().into(),
        };
        rs.push((created, item(RepoEvent::Review(ev), id, created, author)));
        reviews += 1;
    }
    rs.sort_by_key(|(t, it)| (*t, it.legacy));
    items.extend(rs.into_iter().map(|(_, it)| it));
    let mut comments = 0;
    let mut cs: Vec<(Timestamp, ImportItem)> = Vec::new();
    for v in records.of("issue_comments").iter().filter(|v| mine(v)) {
        let url = s(v, "url").unwrap_or_default();
        let target = s(v, "issue").or(s(v, "pull_request")).unwrap_or(url);
        let n = url_id(target, "/issues/").or_else(|| url_id(target, "/pull/"));
        let (Some(n), Some(id)) = (n, url_id(url, "#issuecomment-")) else {
            return Err(format!("{url:?} names no comment"));
        };
        let created = time(v, "created_at")?.unwrap_or(repo_created);
        let author = user(v, "user");
        let ev = CommentEvent::Created {
            id: CommentId(DbId(id)),
            on: CommentTarget::Issue(IssueNumber(n as u32)),
            author,
            body: s(v, "body").unwrap_or_default().into(),
            reply_to: None,
        };
        cs.push((created, item(RepoEvent::Comment(ev), id, created, author)));
        comments += 1;
    }
    for v in records.of("pull_request_review_comments").iter().filter(|v| mine(v)) {
        let url = s(v, "url").unwrap_or_default();
        let (Some(n), Some(id)) = (url_id(url, "/pull/"), url_id(url, "#discussion_r")) else {
            return Err(format!("{url:?} names no review comment"));
        };
        let created = time(v, "created_at")?.unwrap_or(repo_created);
        let author = user(v, "user");
        let review =
            s(v, "pull_request_review").and_then(|u| url_id(u, "#pullrequestreview-")).map(|r| ReviewId(DbId(r)));
        let reply_to = s(v, "in_reply_to").and_then(|u| url_id(u, "#discussion_r")).map(|c| CommentId(DbId(c)));
        let at = LineAnchor {
            commit: oid(s(v, "commit_id").or(s(v, "original_commit_id")))?,
            path: s(v, "path").unwrap_or_default().into(),
            line: v.get("line").or(v.get("position")).and_then(Value::as_u64).unwrap_or(1) as u32,
            start_line: None,
            side: if s(v, "side") == Some("LEFT") { DiffSide::Left } else { DiffSide::Right },
        };
        let ev = CommentEvent::Created {
            id: CommentId(DbId(id)),
            on: CommentTarget::Review { n: IssueNumber(n as u32), review, at },
            author,
            body: s(v, "body").unwrap_or_default().into(),
            reply_to,
        };
        cs.push((created, item(RepoEvent::Comment(ev), id, created, author)));
        comments += 1;
    }
    cs.sort_by_key(|(t, it)| (*t, it.legacy));
    items.extend(cs.into_iter().map(|(_, it)| it));
    let mut releases = 0;
    for v in records.of("releases").iter().filter(|v| mine(v)) {
        let url = s(v, "url").unwrap_or_default();
        let tag = s(v, "tag_name").ok_or_else(|| format!("{url}: no tag_name"))?;
        let id = url_id(url, "#release-").unwrap_or(releases as i64 + 1);
        let created = time(v, "created_at")?.unwrap_or(repo_created);
        let author = user(v, "user");
        // `target_commitish` is a sha or a branch name, which the bundle's refs resolve.
        let target = s(v, "target_commitish").and_then(|t| {
            ObjectId::parse_hex(t.as_bytes())
                .or_else(|| branch(t).ok().and_then(|b| git.refs.iter().find(|(n, _)| *n == b).map(|(_, o)| *o)))
        });
        let tag = RefName::parse(format!("refs/tags/{tag}").as_bytes()).map_err(|e| format!("{tag:?}: {e:?}"))?;
        let record = ReleaseRecord {
            tag,
            target: target.unwrap_or(ObjectId::ZERO),
            name: s(v, "name").unwrap_or_default().into(),
            body: s(v, "body").unwrap_or_default().into(),
            draft: v.get("draft").and_then(Value::as_bool).unwrap_or(false),
            prerelease: v.get("prerelease").and_then(Value::as_bool).unwrap_or(false),
            latest: false,
            author,
        };
        let ev = RepoEvent::Release { id: RepoReleaseId(DbId(id)), record: Some(record), tag: None, actor: author };
        items.push(item(ev, id, created, author));
        releases += 1;
    }
    for (i, v) in records.of("protected_branches").iter().filter(|v| mine(v)).enumerate() {
        let pattern = s(v, "name").or(s(v, "branch")).ok_or("a protected branch has no name")?;
        let count = v.get("required_approving_review_count").and_then(Value::as_u64).unwrap_or(0);
        let checks: SmallVec<[(Box<str>, Option<graftyard_identity::AppId>); 4]> = v
            .get("required_status_checks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().or(s(c, "context")))
            .map(|c| (Box::<str>::from(c), None))
            .collect();
        let protection = Protection {
            checks: (!checks.is_empty()).then(|| RequiredChecks {
                strict: v.get("strict_required_status_checks_policy").and_then(Value::as_bool).unwrap_or(false),
                checks,
            }),
            reviews: (count > 0).then(|| RequiredReviews {
                count: count.min(6) as u8,
                dismiss_stale: v.get("dismiss_stale_reviews_on_push").and_then(Value::as_bool).unwrap_or(false),
                code_owners: v.get("require_code_owner_review").and_then(Value::as_bool).unwrap_or(false),
                last_push: false,
                dismissers: SmallVec::new(),
                bypass: SmallVec::new(),
            }),
            push: None,
            enforce_admins: v.get("admin_enforced").and_then(Value::as_bool).unwrap_or(false),
            linear_history: v.get("required_linear_history").and_then(Value::as_bool).unwrap_or(false),
            force_pushes: v.get("allow_force_pushes").and_then(Value::as_bool).unwrap_or(false),
            deletions: v.get("allow_deletions").and_then(Value::as_bool).unwrap_or(false),
            block_creations: false,
            conversation_resolution: false,
            lock_branch: false,
            signatures: v
                .get("signature_requirement_enforcement_level")
                .and_then(Value::as_str)
                .is_some_and(|l| l != "off"),
            merge_queue: None,
        };
        let rule = BranchRule { id: DbId(i as i64 + 1), pattern: pattern.into(), protection: Some(protection) };
        items.push(item(RepoEvent::Rule(rule), i as i64 + 1, time(v, "created_at")?.unwrap_or(repo_created), None));
    }
    let mut steps = vec![ImportBatch { import, step: ImportStep::Begin, items: Vec::new() }];
    // Settings and labels first, then the git step, so every pull request's head and merge commit is in the
    // repository before the pull request is.
    let head = items
        .iter()
        .take_while(|i| matches!(i.event, RepoEvent::Settings(_) | RepoEvent::Labels(_) | RepoEvent::Hook { .. }))
        .count();
    let rest = items.split_off(head);
    for chunk in items.chunks(items_per_step.max(1)) {
        steps.push(ImportBatch { import, step: ImportStep::Items, items: chunk.to_vec() });
    }
    if let Some(g) = git_step {
        steps.push(ImportBatch { import, step: ImportStep::Items, items: vec![g] });
    }
    let items = rest;
    for chunk in items.chunks(items_per_step.max(1)) {
        steps.push(ImportBatch { import, step: ImportStep::Items, items: chunk.to_vec() });
    }
    steps.push(ImportBatch { import, step: ImportStep::Finish, items: Vec::new() });
    Ok(Plan {
        source: source.to_owned(),
        steps,
        issues,
        pulls,
        merged: merged_n,
        comments,
        reviews,
        releases,
        hooks,
        ghosts,
    })
}

fn milestone_set(v: &Value, n: i64, created: Timestamp) -> Result<Option<ImportItem>, String> {
    let Some(m) = s(v, "milestone").and_then(|u| url_id(u, "/milestones/")) else { return Ok(None) };
    let ev = MilestoneEvent::Set { issue: IssueNumber(n as u32), milestone: Some(m as u32), actor: None };
    Ok(Some(ImportItem { event: RepoEvent::Milestones(ev), legacy: n, created, author: None, merged: None }))
}

/// Who merged pull request `url`, from its `merged` issue event.
fn merger<'a>(records: &'a Records, url: &str) -> Option<&'a str> {
    records
        .of("issue_events")
        .iter()
        .find(|e| s(e, "event") == Some("merged") && (s(e, "pull_request") == Some(url) || s(e, "url") == Some(url)))
        .and_then(|e| s(e, "actor"))
        .and_then(login_of)
}

fn unpercent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(x) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(x);
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- export: the round trip's other half ----

/// The refs an export's bundle carries: branches, tags, and pull request heads, as a GHES bare repository holds them.
pub fn bundle_refs(core: &(impl Read + ?Sized)) -> Vec<(RefName, ObjectId)> {
    core.prefix("ref", &[])
        .into_iter()
        .filter_map(|(k, _)| match k.first() {
            Some(graftyard_fold::Val::Blob(n)) => {
                let name = RefName::parse(n).ok()?;
                let b = name.as_bytes();
                let keep = b.starts_with(b"refs/heads/")
                    || b.starts_with(b"refs/tags/")
                    || (b.starts_with(b"refs/pull/") && b.ends_with(b"/head"));
                keep.then(|| Some((name, get_rec(core, "ref", &k)?))).flatten()
            }
            _ => None,
        })
        .collect()
}

/// One repository's records as an archive holds them, from its tiers: what `GET .../migrations/{id}/archive` writes
/// for it, and what `plan` reads back. Ids in URLs are the legacy ids the import kept, or the new ids for records the
/// repository made itself, so an export of an import names the source's ids. `host` and `source` build the URLs.
pub fn export(
    host: &str,
    source: &str,
    core: &(impl Read + ?Sized),
    meta: &(impl Read + ?Sized),
    who: &dyn Accounts,
) -> Records {
    let base = format!("https://{host}/{source}");
    let user = |a: Option<AccountId>| a.and_then(|a| who.login(a)).map(|l| format!("https://{host}/{l}"));
    let iso = |t: Timestamp| graftyard_wire::iso(t);
    // Each record's own id back to its archive id: the `legacy_id` rows inverted.
    let mut back: BTreeMap<(i64, i64), i64> = BTreeMap::new();
    for (k, cols) in meta.prefix("legacy_id", &[]) {
        if let (Some(graftyard_fold::Val::Int(kind)), Some(graftyard_fold::Val::Int(l))) = (k.first(), k.get(1))
            && let Some(id) = get_rec::<DbId>(meta, "legacy_id", &k)
        {
            let _ = cols;
            back.insert((*kind, id.0), *l);
        }
    }
    let old = |kind: LegacyKind, id: DbId| back.get(&(kind as i64, id.0)).copied().unwrap_or(id.0);
    let mut out = Records::default();
    let mut push = |k: &str, v: Value| out.0.entry(k.to_owned()).or_default().push(v);
    let settings: Option<RepoSettings> = get_rec(core, "settings", &[]);
    let labels: Vec<(DbId, LabelRow)> = meta
        .prefix("label", &[])
        .into_iter()
        .filter_map(|(k, _)| match k.first() {
            Some(graftyard_fold::Val::Int(id)) => Some((DbId(*id), get_rec(meta, "label", &k)?)),
            _ => None,
        })
        .collect();
    let label_name = |id: i64| labels.iter().find(|(l, _)| l.0 == id).map(|(_, r)| r.name.0.to_string());
    let hooks: Vec<Value> = crate::hooks::hooks(core)
        .into_iter()
        .map(|(_, h)| {
            json!({ "payload_url": &*h.url.0, "content_type": if h.content_type == HookContentType::Form { "form" } else { "json" },
                "events": h.events.iter().map(|e| &*e.0).collect::<Vec<_>>(), "active": h.active, "insecure_ssl": h.insecure_ssl })
        })
        .collect();
    push(
        "repositories",
        json!({
            "type": "repository", "url": base, "owner": format!("https://{host}/{}", source.split('/').next().unwrap_or("")),
            "name": source.split('/').nth(1).unwrap_or(""),
            "description": settings.as_ref().and_then(|s| s.description.as_deref()),
            "website": settings.as_ref().and_then(|s| s.homepage.as_ref().map(|u| &*u.0)),
            "private": settings.as_ref().is_none_or(|s| s.visibility != Visibility::Public),
            "has_issues": settings.as_ref().is_none_or(|s| s.has_issues),
            "has_wiki": settings.as_ref().is_some_and(|s| s.has_wiki),
            "default_branch": settings.as_ref().map(|s| s.default_branch.display().trim_start_matches("refs/heads/").to_owned()),
            "git_url": format!("tarball://root/repositories/{source}.git"),
            "labels": labels.iter().map(|(id, l)| json!({
                "url": format!("{base}/labels/{}#label-{}", l.name.0, old(LegacyKind::Label, *id)), "name": &*l.name.0,
                "color": format!("{:02x}{:02x}{:02x}", l.color[0], l.color[1], l.color[2]), "description": l.description.as_deref(),
            })).collect::<Vec<_>>(),
            "webhooks": hooks,
            "created_at": crate::tiers::created(core).map(iso),
        }),
    );
    for (n, m) in crate::tiers::milestones(meta) {
        push(
            "milestones",
            json!({ "type": "milestone", "url": format!("{base}/milestones/{n}"), "repository": base,
            "user": user(m.creator), "title": &*m.title, "description": m.description.as_deref(),
            "state": if m.open { "open" } else { "closed" }, "due_on": m.due_on.map(iso), "created_at": iso(m.created) }),
        );
    }
    for (k, _) in meta.prefix("issue", &[]) {
        let Some(graftyard_fold::Val::Int(n)) = k.first() else { continue };
        let n = IssueNumber(*n as u32);
        let Some(row) = get_rec::<IssueRow>(meta, "issue", &[n_key(n)]) else { continue };
        let labels: Vec<Value> = meta
            .prefix("issue_label", &[n_key(n)])
            .into_iter()
            .filter_map(|(k, _)| match k.get(1) {
                Some(graftyard_fold::Val::Int(l)) => {
                    label_name(*l).map(|name| Value::String(format!("{base}/labels/{name}")))
                }
                _ => None,
            })
            .collect();
        let milestone = crate::tiers::issue_milestone(meta, n).map(|m| format!("{base}/milestones/{m}"));
        let mut v = json!({ "repository": base, "user": user(row.author), "title": &*row.title, "body": &*row.body,
            "labels": labels, "milestone": milestone, "created_at": iso(row.created), "closed_at": row.closed.map(iso) });
        match (get_rec::<PullRow>(meta, "pull", &[n_key(n)]), pull_head(core, n)) {
            (Some(p), Some(ph)) => {
                let url = format!("{base}/pull/{}", n.0);
                let short = |r: &RefName| r.display().trim_start_matches("refs/heads/").to_owned();
                v["type"] = json!("pull_request");
                v["url"] = json!(url);
                v["base"] = json!({ "ref": short(&p.base), "sha": p.base_sha.hex() });
                v["head"] = json!({ "ref": short(&p.head.branch), "sha": ph.head_sha.hex() });
                v["work_in_progress"] = json!(p.draft);
                if let PrState::Merged { at, by, merge_commit, .. } = ph.state {
                    v["merged_at"] = json!(iso(at));
                    v["closed_at"] = json!(iso(at));
                    v["merge_commit_sha"] = json!(merge_commit.hex());
                    let by = (by.0 != crate::import::GHOST).then_some(by.0);
                    push(
                        "issue_events",
                        json!({ "type": "issue_event", "url": url, "pull_request": url,
                        "actor": user(by), "event": "merged", "commit_id": merge_commit.hex(), "created_at": iso(at) }),
                    );
                }
                push("pull_requests", v);
            }
            _ => {
                v["type"] = json!("issue");
                v["url"] = json!(format!("{base}/issues/{}", n.0));
                push("issues", v);
            }
        }
    }
    let kind_path =
        |n: IssueNumber| if get_rec::<PullRow>(meta, "pull", &[n_key(n)]).is_some() { "pull" } else { "issues" };
    for (k, _) in meta.prefix("comment", &[]) {
        let Some(graftyard_fold::Val::Int(id)) = k.first() else { continue };
        let Some(c) = get_rec::<CommentRow>(meta, "comment", &k) else { continue };
        let id = DbId(*id);
        match &c.on {
            CommentTarget::Issue(n) => {
                let target = format!("{base}/{}/{}", kind_path(*n), n.0);
                let key = if kind_path(*n) == "pull" { "pull_request" } else { "issue" };
                let url = format!("{target}#issuecomment-{}", old(LegacyKind::Comment, id));
                push(
                    "issue_comments",
                    json!({ "type": "issue_comment", "url": url, key: target, "user": user(c.author),
                    "body": &*c.body, "created_at": iso(c.created) }),
                );
            }
            CommentTarget::Review { n, review, at } => {
                let pull = format!("{base}/pull/{}", n.0);
                let url = format!("{pull}#discussion_r{}", old(LegacyKind::ReviewComment, id));
                push(
                    "pull_request_review_comments",
                    json!({ "type": "pull_request_review_comment", "url": url,
                    "pull_request": pull, "user": user(c.author), "body": &*c.body, "path": &*at.path, "line": at.line,
                    "side": if at.side == DiffSide::Left { "LEFT" } else { "RIGHT" }, "commit_id": at.commit.hex(),
                    "pull_request_review": review.map(|r| format!("{pull}#pullrequestreview-{}", old(LegacyKind::Review, r.0))),
                    "in_reply_to": c.reply_to.map(|r| format!("{pull}#discussion_r{}", old(LegacyKind::ReviewComment, r.0))),
                    "created_at": iso(c.created) }),
                );
            }
            CommentTarget::Commit { .. } => {}
        }
    }
    for (k, _) in meta.prefix("review", &[]) {
        let Some(graftyard_fold::Val::Int(id)) = k.first() else { continue };
        let Some(r) = get_rec::<ReviewRow>(meta, "review", &k) else { continue };
        let pull = format!("{base}/pull/{}", r.n.0);
        let state = match r.state {
            ReviewState::Approved => "APPROVED",
            ReviewState::ChangesRequested => "CHANGES_REQUESTED",
            _ => "COMMENTED",
        };
        push(
            "pull_request_reviews",
            json!({ "type": "pull_request_review",
            "url": format!("{pull}#pullrequestreview-{}", old(LegacyKind::Review, DbId(*id))), "pull_request": pull,
            "user": user(r.reviewer), "body": &*r.body, "state": state, "head_sha": r.commit.hex(), "submitted_at": iso(r.at) }),
        );
    }
    for (k, _) in meta.prefix("release", &[]) {
        let Some(row) = get_rec::<ReleaseRow>(meta, "release", &k) else { continue };
        let Some(id) = crate::tiers::release_by_tag(meta, &row.rec.tag) else { continue };
        let tag = row.rec.tag.display().trim_start_matches("refs/tags/").to_owned();
        push(
            "releases",
            json!({ "type": "release",
            "url": format!("{base}/releases/tag/{tag}#release-{}", old(LegacyKind::Release, id.0)), "repository": base,
            "user": user(row.rec.author), "tag_name": tag, "target_commitish": row.rec.target.hex(),
            "name": &*row.rec.name, "body": &*row.rec.body, "draft": row.rec.draft, "prerelease": row.rec.prerelease,
            "created_at": iso(row.created) }),
        );
    }
    for r in core.prefix("rule", &[]).into_iter().filter_map(|(k, _)| get_rec::<BranchRule>(core, "rule", &k)) {
        let Some(p) = r.protection else { continue };
        push(
            "protected_branches",
            json!({ "type": "protected_branch", "name": &*r.pattern,
            "url": format!("{base}/protected_branches/{}", old(LegacyKind::Rule, r.id)), "repository": base,
            "admin_enforced": p.enforce_admins, "required_linear_history": p.linear_history,
            "allow_force_pushes": p.force_pushes, "allow_deletions": p.deletions,
            "required_status_checks": p.checks.as_ref().map(|c| c.checks.iter().map(|(n, _)| &**n).collect::<Vec<_>>()).unwrap_or_default(),
            "strict_required_status_checks_policy": p.checks.as_ref().is_some_and(|c| c.strict),
            "required_approving_review_count": p.reviews.as_ref().map_or(0, |r| r.count),
            "dismiss_stale_reviews_on_push": p.reviews.as_ref().is_some_and(|r| r.dismiss_stale),
            "require_code_owner_review": p.reviews.as_ref().is_some_and(|r| r.code_owners),
            "signature_requirement_enforcement_level": if p.signatures { "everyone" } else { "off" } }),
        );
    }
    out
}
