//! The GraphQL objects gh's `pr` and `issue` documents reach, over one repository's tiers. Each `Obj` resolves only
//! the fields those documents select (`gh/*.json`); any other field is `undefinedField`.
//!
//! Where GitHub's data has no row in the fold, the field answers what an install that never had the feature answers:
//! projects, issue types, sub-issues, reactions, and merge queues are later tiers or not served
//! (`design/SHARED.md`, "Surfaces, tiers, and oracles": `rest:projects` T2, `rest:reactions` T1), so they are empty or
//! null, never invented.

use graftyard_git::issues::RepoReleaseId;
use graftyard_git::issues::{
    AnnotationLevel, CheckAnnotation, CheckConclusion, CheckRunUpdate, CheckStatus, IssueKind, IssueNumber,
    MergeMethod, PrState, ReviewState, StateReason, StatusState, StatusUpdate,
};
use graftyard_git::refs::{ObjectId, RefName};
use graftyard_git::tiers::{CommentRow, LabelRow, MilestoneRow, ReleaseRow, ReviewRow, Timed};
use graftyard_identity::{Actor, AppId, AuthzRead, Credential, Principal, RepoPermission, ScopeSet, UserId};
use graftyard_types::{AccountId, DbId, RepoId};
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::exec::{Args, Obj, Out, leaf, obj};
use crate::view::{Item, Pick, Repo, RepoRef, StateFilter};
use crate::wire::{NodeId, NodeType, account_node, association, color, cursor, iso, parse_cursor, scoped};

fn branch(name: &RefName) -> String {
    let s = name.display();
    s.strip_prefix("refs/heads/").map(str::to_owned).unwrap_or(s)
}

fn first_or_last(a: &Args) -> usize {
    a.get("first").or_else(|| a.get("last")).and_then(Value::as_u64).map_or(100, |n| n.min(100) as usize)
}

// ---- connections ----

/// A connection page of objects: `nodes`, `totalCount`, `pageInfo`, and whatever `extra` adds.
struct Conn<'r> {
    ty: &'static str,
    nodes: Vec<Box<dyn Obj + 'r>>,
    total: usize,
    more: bool,
    end: Option<String>,
    extra: Vec<(&'static str, Value)>,
}

impl<'r> Conn<'r> {
    fn all(ty: &'static str, nodes: Vec<Box<dyn Obj + 'r>>) -> Conn<'r> {
        let total = nodes.len();
        let end = (total > 0).then(|| cursor(total as i64));
        Conn { ty, nodes, total, more: false, end, extra: Vec::new() }
    }

    /// The first or last `n` of every node, as GitHub's `first:` and `last:` page.
    fn window(ty: &'static str, mut nodes: Vec<Box<dyn Obj + 'r>>, a: &Args) -> Conn<'r> {
        let total = nodes.len();
        let n = first_or_last(a);
        let more = total > n;
        if a.contains_key("last") && !a.contains_key("first") {
            nodes.drain(..total.saturating_sub(n));
        } else {
            nodes.truncate(n);
        }
        let end = (!nodes.is_empty()).then(|| cursor(nodes.len() as i64));
        Conn { ty, nodes, total, more, end, extra: Vec::new() }
    }
}

struct PageInfo {
    more: bool,
    end: Option<String>,
}

impl Obj for PageInfo {
    fn type_name(&self) -> &'static str {
        "PageInfo"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "hasNextPage" => leaf(self.more),
            "endCursor" => leaf(self.end.clone()),
            _ => return None,
        })
    }
}

impl Obj for Conn<'_> {
    fn type_name(&self) -> &'static str {
        self.ty
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "nodes" => Out::List(self.nodes.iter().map(|n| Box::new(&**n) as Box<dyn Obj + 's>).collect()),
            "totalCount" => leaf(self.total),
            "pageInfo" => obj(PageInfo { more: self.more, end: self.end.clone() }),
            _ => return self.extra.iter().find(|(k, _)| *k == f).map(|(_, v)| leaf(v.clone())),
        })
    }
}

// ---- accounts ----

/// A user or organization, as `Actor`, `RepositoryOwner`, or `RequestedReviewer`.
struct Account<'r> {
    r: &'r Repo<'r>,
    id: AccountId,
}

impl Obj for Account<'_> {
    fn type_name(&self) -> &'static str {
        if self.r.dir.is_org(self.id) { "Organization" } else { "User" }
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let org = self.r.dir.is_org(self.id);
        Some(match f {
            "login" => leaf(self.r.dir.login(self.id).unwrap_or_else(|| "ghost".into())),
            "id" => leaf(account_node(self.r.dir, self.id)),
            "name" => leaf(self.r.dir.name(self.id)),
            "databaseId" if !org => leaf(graftyard_wire::database_id(self.id.0.0)),
            _ => return None,
        })
    }
}

fn account<'r>(r: &'r Repo<'r>, id: Option<AccountId>) -> Out<'r> {
    match id {
        Some(id) => obj(Account { r, id }),
        None => Out::Null,
    }
}

/// An App's bot account (`AppId::bot`) as GraphQL's `Bot`. `login` is the App's slug without `[bot]`, as GitHub's
/// GraphQL names a bot where REST adds the suffix ("the first node returned from the query will have the login value
/// `copilot-swe-agent`", whose REST login is `copilot-swe-agent[bot]`) [doc: GitHub, "Using Copilot cloud agent via
/// the API"]. `id` is its `BOT_` node id and `databaseId` the App's id, as REST's `bot_user` renders them. `createdAt`
/// and `updatedAt` are not served: the App's record holds no time.
struct Bot<'r> {
    r: &'r Repo<'r>,
    app: AppId,
}

impl Bot<'_> {
    /// The login the directory holds (`{slug}[bot]`, which the edge reads), else the App's slug in the install's
    /// records, else `ghost`, as REST's `bot_user` falls back.
    fn slug(&self) -> String {
        let read = self.r.dir.login(self.app.bot()).map(|l| l.strip_suffix("[bot]").map(str::to_owned).unwrap_or(l));
        read.or_else(|| Some(self.r.dir.install_authz()?.app(self.app)?.slug.as_str().to_owned()))
            .unwrap_or_else(|| "ghost".into())
    }
}

impl Obj for Bot<'_> {
    fn type_name(&self) -> &'static str {
        "Bot"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let (slug, web) = (self.slug(), self.r.host.web());
        Some(match f {
            "login" => leaf(slug),
            "id" => leaf(NodeId::top(NodeType::Bot, self.app.0.0).encode()),
            "databaseId" => leaf(graftyard_wire::database_id(self.app.0.0)),
            "url" => leaf(format!("{web}/apps/{slug}")),
            "resourcePath" => leaf(format!("/apps/{slug}")),
            "avatarUrl" => leaf(format!("{web}/identicons/app/{slug}.png")),
            _ => return None,
        })
    }
}

/// An account as an `Actor` or an `Assignee`: a `Bot` for an App's bot account, else a `User` or `Organization`.
fn actor<'r>(r: &'r Repo<'r>, id: AccountId) -> Box<dyn Obj + 'r> {
    match AppId::of_bot(id) {
        Some(app) => Box::new(Bot { r, app }),
        None => Box::new(Account { r, id }),
    }
}

/// The users `Assign`'s `decide` keeps as assignees on this repository, by the rule REST's `GET /assignees` lists
/// (`crate::rest::list_assignees`): the collaborator rows, the owner, the owner's org members, and the users its
/// `Authz` grants this repository, each kept at write access or more by identity's `permission`, in id order.
pub fn assignable_users(r: &Repo<'_>) -> Vec<AccountId> {
    let owner = r.dir.owner_authz();
    let mut ids: Vec<AccountId> = r
        .core
        .prefix("collaborator", &[])
        .into_iter()
        .filter_map(|(k, _)| match k.first()? {
            graftyard_fold::Val::Int(id) => Some(AccountId(DbId(*id))),
            _ => None,
        })
        .collect();
    ids.push(r.at.owner_id);
    if let Some(a) = owner {
        ids.extend(a.members.keys().map(|u| u.0));
        ids.extend(a.grants.keys().filter(|(repo, _)| *repo == r.at.id).map(|(_, u)| u.0));
    }
    ids.sort();
    ids.dedup();
    let folds: Vec<&dyn AuthzRead> = owner.into_iter().map(|a| a as &dyn AuthzRead).collect();
    let access = graftyard_git::issue_ops::Access { repo: r.at.id, owner: r.at.owner_id, core: r.core };
    ids.retain(|a| {
        let p = Principal {
            actor: Actor::User(UserId(*a)),
            scopes: ScopeSet(1),
            credential: Credential::Stored([0; 32]),
            sso_orgs: Default::default(),
        };
        graftyard_identity::permission(&p, &folds, &access) >= Some(RepoPermission::Write)
    });
    ids
}

/// `graftyard-agent`, whose bot account `Assign`'s `decide` keeps on this repository
/// (`graftyard_git::task::assignable_bot`), from the install's and the owner's `Authz` folds the directory read; `None`
/// when either was not read.
pub fn assignable_bot(r: &Repo<'_>) -> Option<AppId> {
    let (install, owner) = (r.dir.install_authz()?, r.dir.owner_authz()?);
    graftyard_git::task::assignable_bot(install, owner, r.at.id)
}

/// `Repository.suggestedActors` (`design/AGENT-LAYER.md`, journey A3 step 1). With `CAN_BE_ASSIGNED`, who `Assign`'s
/// `decide` keeps: `graftyard-agent`'s bot where `assignable_bot` finds it, first, as GitHub lists its agent first,
/// then the writers `assignable_users` finds, by login. No other bot is ever listed, so no `copilot-*` actor is
/// (`research/agents.md` R5). `CAN_BE_AUTHOR` alone answers an empty connection: who may author here is not a set
/// Graftyard can list without guessing. `query` keeps the logins that start with it, and `loginNames`, comma-separated
/// as GitHub documents it, those it names (a bot by its login with or without `[bot]`), both case-insensitive.
/// `first`, `last` and `after` page; `before` is refused rather than answered from the front.
fn suggested_actors<'r>(r: &'r Repo<'r>, a: &Args) -> Out<'r> {
    if a.get("before").is_some_and(|v| !v.is_null()) {
        return Out::Err("INVALID_QUERY", "suggestedActors(before:) is not served".into());
    }
    let caps = a.get("capabilities").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut all: Vec<(String, AccountId)> = Vec::new();
    if caps.iter().any(|c| c == "CAN_BE_ASSIGNED") {
        all.extend(assignable_bot(r).map(|app| (Bot { r, app }.slug(), app.bot())));
        let mut users: Vec<(String, AccountId)> =
            assignable_users(r).into_iter().map(|id| (r.dir.login(id).unwrap_or_default(), id)).collect();
        users.sort_by_key(|(l, id)| (l.to_lowercase(), *id));
        all.extend(users);
    }
    let query = a.get("query").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let names: Option<Vec<String>> = a
        .get("loginNames")
        .and_then(Value::as_str)
        .map(|s| s.split(',').map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect())
        .filter(|n: &Vec<String>| !n.is_empty());
    all.retain(|(login, id)| {
        let l = login.to_lowercase();
        let named =
            |n: &Vec<String>| n.contains(&l) || (AppId::of_bot(*id).is_some() && n.contains(&format!("{l}[bot]")));
        l.starts_with(&query) && names.as_ref().is_none_or(named)
    });
    let total = all.len();
    let after = a.get("after").and_then(Value::as_str).and_then(parse_cursor).map_or(0, |c| c.max(0) as usize);
    let rest: Vec<AccountId> = all.into_iter().skip(after).map(|(_, id)| id).collect();
    let given = |k: &str| a.get(k).and_then(Value::as_u64);
    let last = given("first").is_none() && given("last").is_some();
    let n = given("first").or(given("last")).map_or(100, |n| n.min(100) as usize);
    let skip = if last { rest.len().saturating_sub(n) } else { 0 };
    let more = !last && rest.len() > n;
    let nodes: Vec<Box<dyn Obj + 'r>> = rest.into_iter().skip(skip).take(n).map(|id| actor(r, id)).collect();
    let start = after + skip;
    let end = (!nodes.is_empty()).then(|| cursor((start + nodes.len()) as i64));
    let conn = Conn { ty: "ActorConnection", nodes, total, more, end, extra: Vec::new() };
    obj(Edged { conn, edge: "ActorEdge", start })
}

/// A connection page that also serves `edges { cursor node }`, as `ActorConnection` and `AssigneeConnection` do: the
/// page's node `i` has the cursor `start + i + 1`, the position `after:` continues from.
struct Edged<'r> {
    conn: Conn<'r>,
    edge: &'static str,
    start: usize,
}

impl Obj for Edged<'_> {
    fn type_name(&self) -> &'static str {
        self.conn.ty
    }
    fn field<'s>(&'s self, f: &str, a: &Args) -> Option<Out<'s>> {
        if f != "edges" {
            return self.conn.field(f, a);
        }
        let edges = self.conn.nodes.iter().enumerate().map(|(i, n)| {
            let cursor = cursor((self.start + i + 1) as i64);
            Box::new(ConnEdge { ty: self.edge, cursor, node: &**n }) as Box<dyn Obj + 's>
        });
        Some(Out::List(edges.collect()))
    }
}

struct ConnEdge<'s> {
    ty: &'static str,
    cursor: String,
    node: &'s dyn Obj,
}

impl Obj for ConnEdge<'_> {
    fn type_name(&self) -> &'static str {
        self.ty
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "cursor" => leaf(self.cursor.clone()),
            "node" => obj(self.node),
            _ => return None,
        })
    }
}

// ---- labels, reactions, refs ----

struct Label {
    id: DbId,
    repo: RepoId,
    row: LabelRow,
}

impl Obj for Label {
    fn type_name(&self) -> &'static str {
        "Label"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "id" => leaf(NodeId::scoped(NodeType::Label, self.repo, self.id.0).encode()),
            "name" => leaf(&*self.row.name.0),
            "description" => leaf(self.row.description.as_deref()),
            "color" => leaf(color(self.row.color)),
            _ => return None,
        })
    }
}

fn labels<'r>(r: &'r Repo<'r>, rows: Vec<(DbId, LabelRow)>) -> Vec<Box<dyn Obj + 'r>> {
    rows.into_iter().map(|(id, row)| Box::new(Label { id, repo: r.at.id, row }) as Box<dyn Obj>).collect()
}

/// A milestone (format 32.37's `milestone` row): the fields `gh issue create --milestone`, `gh issue edit
/// --milestone`, `gh pr edit --milestone` and `gh issue view` select, and its state.
struct Milestone<'r> {
    r: &'r Repo<'r>,
    n: u32,
    row: MilestoneRow,
}

impl Obj for Milestone<'_> {
    fn type_name(&self) -> &'static str {
        "Milestone"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let m = &self.row;
        Some(match f {
            "id" => leaf(scoped(NodeType::Milestone, self.r, m.id.0)),
            "number" => leaf(self.n),
            "title" => leaf(&*m.title),
            "description" => leaf(m.description.as_deref()),
            "dueOn" => leaf(m.due_on.map(iso)),
            "state" => leaf(if m.open { "OPEN" } else { "CLOSED" }),
            "closed" => leaf(!m.open),
            _ => return None,
        })
    }
}

fn milestone<'r>(r: &'r Repo<'r>, n: Option<u32>) -> Out<'r> {
    match n.and_then(|n| Some((n, graftyard_git::tiers::milestone(r.meta, n)?))) {
        Some((n, row)) => obj(Milestone { r, n, row }),
        None => Out::Null,
    }
}

/// `Repository.milestones(states:, first:, after:)`, by number, every state when `states` is omitted: what gh's
/// `RepositoryMilestoneList` sends. `orderBy`, `query`, `last` and `before` are not served, so a document naming one is
/// refused rather than answered in another order, unfiltered, or from the front.
fn milestones<'r>(r: &'r Repo<'r>, a: &Args) -> Out<'r> {
    if let Some(k) =
        ["orderBy", "query", "last", "before"].into_iter().find(|k| a.get(*k).is_some_and(|v| !v.is_null()))
    {
        return Out::Err("INVALID_QUERY", format!("milestones({k}:) is not served"));
    }
    let states: Vec<&str> = a
        .get("states")
        .and_then(Value::as_array)
        .map(|v| v.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let all: Vec<(u32, MilestoneRow)> = graftyard_git::tiers::milestones(r.meta)
        .into_iter()
        .filter(|(_, m)| states.is_empty() || states.contains(&if m.open { "OPEN" } else { "CLOSED" }))
        .collect();
    let total = all.len();
    let start = a.get("after").and_then(Value::as_str).and_then(parse_cursor).map_or(0, |c| c as usize);
    let n = first_or_last(a);
    let page: Vec<(u32, MilestoneRow)> = all.into_iter().skip(start).take(n + 1).collect();
    let more = page.len() > n;
    let nodes: Vec<Box<dyn Obj + 'r>> =
        page.into_iter().take(n).map(|(n, row)| Box::new(Milestone { r, n, row }) as Box<dyn Obj + 'r>).collect();
    let end = (!nodes.is_empty()).then(|| cursor((start + nodes.len()) as i64));
    obj(Conn { ty: "MilestoneConnection", nodes, total, more, end, extra: Vec::new() })
}

/// The default branch's `Ref`: its name, and its tip as `target` (Renovate's `repoInfoQuery` reads
/// `defaultBranchRef { name target { oid } }`), `null` while the branch has no commit.
struct Branch<'r> {
    r: &'r Repo<'r>,
    name: RefName,
}

impl Obj for Branch<'_> {
    fn type_name(&self) -> &'static str {
        "Ref"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "name" => leaf(branch(&self.name)),
            "target" => match self.r.ref_value(&self.name) {
                Some(oid) => obj(CommitObj { r: self.r, oid, base: None }),
                None => Out::Null,
            },
            _ => return None,
        })
    }
}

// ---- repository ----

/// `Repository`: the addressed one, or another of its network for a fork head.
pub struct Repository<'r> {
    pub r: &'r Repo<'r>,
    pub at: RepoRef,
}

impl<'r> Repository<'r> {
    fn home(&self) -> bool {
        self.at.id == self.r.at.id
    }
}

impl Obj for Repository<'_> {
    fn type_name(&self) -> &'static str {
        "Repository"
    }
    fn field<'s>(&'s self, f: &str, a: &Args) -> Option<Out<'s>> {
        let r = self.r;
        let s = r.settings().filter(|_| self.home());
        let at = &self.at;
        Some(match f {
            "id" => leaf(NodeId::top(NodeType::Repository, at.id.0.0).encode()),
            "databaseId" => leaf(graftyard_wire::database_id(at.id.0.0)),
            "name" => leaf(&*at.name),
            "nameWithOwner" => leaf(format!("{}/{}", at.owner, at.name)),
            "owner" => obj(Account { r, id: at.owner_id }),
            "sshUrl" => leaf(format!("git@{}:{}/{}.git", r.host.name(), at.owner, at.name)),
            "description" => leaf(s.as_ref().and_then(|s| s.description.as_deref().map(str::to_owned))),
            "hasIssuesEnabled" => leaf(s.as_ref().is_none_or(|s| s.has_issues)),
            "hasWikiEnabled" => leaf(s.as_ref().is_some_and(|s| s.has_wiki)),
            // A repository with no `RepoSettings` row reads REST's defaults (`crate::repos::defaults`), so both surfaces
            // name the same default branch (F264's note); another repository of the network reads none.
            "defaultBranchRef" if self.home() => {
                let name = s.as_ref().map_or_else(
                    || crate::repos::defaults(at.owner_id, None).default_branch,
                    |s| s.default_branch.clone(),
                );
                obj(Branch { r, name })
            }
            "defaultBranchRef" => Out::Null,
            "parent" => Out::Null,
            "viewerPermission" => leaf(r.dir.viewer().and_then(|v| r.dir.permission(v)).map(permission)),
            "mergeCommitAllowed" | "squashMergeAllowed" | "rebaseMergeAllowed" => {
                let m = match f {
                    "mergeCommitAllowed" => MergeMethod::Merge,
                    "squashMergeAllowed" => MergeMethod::Squash,
                    _ => MergeMethod::Rebase,
                };
                leaf(s.as_ref().is_none_or(|s| s.merge_methods.contains(&m)))
            }
            _ if !self.home() => return None,
            // Renovate's `repoInfoQuery` (M7-WP11, BF-83): a fork is a repository with a `fork` row, or a detached
            // fork's `detached` row (M7-WP14 residency). Dependabot alerts (`rest:dependabot`, T2) and merge queues
            // are not served, so they read as an install without them.
            "isFork" => {
                leaf(graftyard_git::tiers::fork(r.core).is_some() || graftyard_git::tiers::detached(r.core).is_some())
            }
            "isArchived" => leaf(s.as_ref().is_some_and(|s| s.archived)),
            "autoMergeAllowed" => leaf(s.as_ref().is_some_and(|s| s.allow_auto_merge)),
            "hasVulnerabilityAlertsEnabled" => leaf(false),
            "mergeQueue" => Out::Null,
            "issue" | "pullRequest" | "issueOrPullRequest" => {
                let n = a.get("number").and_then(Value::as_u64).unwrap_or(0) as u32;
                let want = match f {
                    "issue" => Some(IssueKind::Issue),
                    "pullRequest" => Some(IssueKind::PullRequest),
                    _ => None,
                };
                match r.item(IssueNumber(n)).filter(|i| want.is_none_or(|k| i.row.kind == k)) {
                    Some(it) => obj(Node { r, it, listed: false }),
                    None => Out::Err(
                        "NOT_FOUND",
                        format!(
                            "Could not resolve to {} with the number of {n}.",
                            match f {
                                "pullRequest" => "a PullRequest",
                                "issue" => "an Issue",
                                _ => "an issue or pull request",
                            }
                        ),
                    ),
                }
            }
            "suggestedActors" => suggested_actors(r, a),
            "issues" => obj(list(r, IssueKind::Issue, a)),
            "pullRequests" => obj(list(r, IssueKind::PullRequest, a)),
            "labels" => obj(Conn::window("LabelConnection", labels(r, r.labels()), a)),
            "milestones" | "milestone" if !r.dir.milestones() => return None,
            "milestones" => milestones(r, a),
            // A number no milestone has is `null` [inference: the schema's `milestone` is nullable, and gh's
            // `RepositoryMilestoneByNumber` reads a nil one as no such milestone].
            "milestone" => milestone(r, a.get("number").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())),
            // `release(tagName:)` finds drafts too, as gh's `RepositoryReleaseByTag` relies on for a draft's id.
            "release" => {
                let tag = a.get("tagName").and_then(Value::as_str).unwrap_or("");
                match r.release_by_tag(tag) {
                    Some((id, row)) => obj(Release { r, id, row }),
                    None => Out::Null,
                }
            }
            "latestRelease" => match r.latest_release().and_then(|id| Some((id, r.release(id)?))) {
                Some((id, row)) => obj(Release { r, id, row }),
                None => Out::Null,
            },
            "releases" => obj(releases(r, a)),
            _ => return None,
        })
    }
}

fn permission(p: RepoPermission) -> &'static str {
    match p {
        RepoPermission::Read => "READ",
        RepoPermission::Triage => "TRIAGE",
        RepoPermission::Write => "WRITE",
        RepoPermission::Maintain => "MAINTAIN",
        RepoPermission::Admin => "ADMIN",
    }
}

/// `Repository.issues` and `Repository.pullRequests`: newest first, as gh asks with `orderBy: CREATED_AT DESC`.
/// The order is by number, which is creation order on one chain.
fn list<'r>(r: &'r Repo<'r>, kind: IssueKind, a: &Args) -> Conn<'r> {
    let states: Vec<String> = a
        .get("states")
        .and_then(Value::as_array)
        .map(|v| v.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let has = |s: &str| states.is_empty() || states.iter().any(|x| x == s);
    let state = match (has("OPEN"), has("CLOSED") || has("MERGED")) {
        (true, false) => StateFilter::Open,
        (false, true) => StateFilter::Closed,
        _ => StateFilter::All,
    };
    let filter = a.get("filterBy").cloned().unwrap_or(Value::Null);
    let login = |k: &str| filter.get(k).and_then(Value::as_str).map(|l| r.dir.by_login(l));
    let (assignee, author, mention) = (login("assignee"), login("createdBy"), login("mentioned"));
    let head = a.get("headRefName").and_then(Value::as_str).map(str::to_owned);
    let base = a.get("baseRefName").and_then(Value::as_str).map(str::to_owned);
    let keep = |it: &Item| {
        let state_ok = match it.pr_state() {
            None => true,
            Some(PrState::Open { .. }) => has("OPEN"),
            Some(PrState::Closed { .. }) => has("CLOSED"),
            Some(PrState::Merged { .. }) => has("MERGED"),
        };
        let pull = it.pull.as_ref();
        state_ok
            && author.is_none_or(|w| w.is_some() && w == it.row.author)
            && assignee.is_none_or(|w| w.is_some_and(|w| r.assignees_of(it.n).contains(&w)))
            // `mentioned` needs the mention index, which nothing writes yet; no item matches it.
            && mention.is_none()
            && head.as_deref().is_none_or(|h| pull.is_some_and(|(p, _)| branch(&p.head.branch) == h))
            && base.as_deref().is_none_or(|b| pull.is_some_and(|(p, _)| branch(&p.base) == b))
    };
    let after = a.get("after").and_then(Value::as_str).and_then(parse_cursor).map(|n| IssueNumber(n as u32));
    let n = first_or_last(a);
    // Filter, then the page after the cursor, over every item: a selection (`crate::narrow`).
    // With no filter but the state, and states that `issue_order`'s open flag tells apart (MERGED and CLOSED both or
    // neither), every item is counted and paged from the order's keys, and only the page's items are read.
    let opens = state.opens();
    let by_keys = (assignee, author, mention, &head, &base) == (None, None, None, &None, &None)
        && (kind == IssueKind::Issue
            || (has("OPEN") == opens.contains(&true)
                && has("CLOSED") == opens.contains(&false)
                && has("MERGED") == opens.contains(&false)));
    let mut select = || {
        let all: Vec<IssueNumber> = if by_keys {
            r.numbers(kind, state)
        } else {
            r.list(kind, state, None, usize::MAX, &keep).0.into_iter().map(|i| i.n).collect()
        };
        let total = all.len();
        let page: Vec<IssueNumber> = all.into_iter().filter(|i| after.is_none_or(|a| *i < a)).collect();
        Pick::of_numbers(page.iter().copied().take(n), total, page.len() > n)
    };
    let pick = r.dir.pick(&format!("{kind:?}{}", serde_json::to_string(a).unwrap_or_default()), &mut select);
    let page: Vec<Item> = pick.numbers().into_iter().filter_map(|n| r.item(n)).collect();
    let end = page.last().map(|i| cursor(i64::from(i.n.0)));
    let ty = if kind == IssueKind::Issue { "IssueConnection" } else { "PullRequestConnection" };
    let nodes = page.into_iter().map(|it| Box::new(Node { r, it, listed: true }) as Box<dyn Obj + 'r>).collect();
    Conn { ty, nodes, total: pick.total, more: pick.more, end, extra: Vec::new() }
}

// ---- issues and pull requests ----

/// An `Issue` or a `PullRequest`, whichever the item is. `listed` when a connection or search rendered it, not a
/// read of this one pull request.
pub struct Node<'r> {
    pub r: &'r Repo<'r>,
    pub it: Item,
    pub listed: bool,
}

/// The pull requests a GraphQL read rendered `mergeable` or `mergeStateStatus` for with no current test merge
/// (`design/DESIGN.md`, Shape, `TestMerge`): each asked for alone, with the (base tip, head) its merge lacks, which the
/// edge asks the shard to compute as a GET's (`MergeCause::Get`), and those a list rendered, which never compute and
/// which the shard only counts (`MergeCause::List`, A29). Only open pull requests whose head is a branch of this
/// repository, as `PrSync` merges them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeAsks {
    pub single: BTreeMap<IssueNumber, (ObjectId, ObjectId)>,
    pub listed: BTreeSet<IssueNumber>,
}

thread_local! {
    /// Set only while `crate::graphql::query_asks` runs, so a reply rendered anywhere else records nothing.
    pub(crate) static ASKS: std::cell::RefCell<Option<MergeAsks>> = const { std::cell::RefCell::new(None) };
}

/// Pull request `it`'s recorded test merge, while it is of its current head and its base's current tip
/// (`graftyard_git::prsync::mergeable`), and, with none, the (base tip, head) a merge is asked for: only for an open pull
/// request whose head is a branch of this repository, as `PrSync` merges them. GraphQL's `Node` and REST's
/// `rest::get_pull_asks` both read it, so the two surfaces ask for the same merges.
pub fn test_merge(r: &Repo<'_>, it: &Item) -> (Option<bool>, Option<(ObjectId, ObjectId)>) {
    let Some((pull, head)) = it.pull.as_ref() else { return (None, None) };
    let m = graftyard_git::tiers::mergeability(r.core, it.n);
    let base = r.ref_value(&pull.base);
    let got = graftyard_git::prsync::mergeable(m.as_ref(), head.head_sha, base);
    let open = matches!(head.state, PrState::Open { .. }) && pull.head.repo == r.at.id;
    let ask = match (got, open, base) {
        (None, true, Some(base)) => Some((base, head.head_sha)),
        _ => None,
    };
    (got, ask)
}

/// `mergeStateStatus` of non-draft pull request `it` whose test merge reads `merge` (`test_merge`): `DIRTY` on a
/// conflict, `BLOCKED` while a protection's checks, reviews, or threads are unmet, then `CLEAN`, or `UNKNOWN` with no
/// merge yet. REST's `mergeable_state` is its lower case (`crate::rest::get_pull_asks`).
pub fn merge_state(r: &Repo<'_>, it: &Item, merge: Option<bool>) -> &'static str {
    let (pull, head) = it.pull.as_ref().expect("a pull request");
    if merge == Some(false) {
        return "DIRTY";
    }
    let ps = r.protections(&pull.base);
    let req = r.required(&head.head_sha);
    let checks_ok = ps.iter().filter_map(|p| p.checks.as_ref()).all(|c| {
        c.checks.iter().all(|(name, _)| {
            req.iter().any(|(n, row)| n == &**name && row.conclusion.is_some_and(CheckConclusion::passes))
        })
    });
    let approvals = r.verdicts(it.n).iter().filter(|v| v.state == ReviewState::Approved).count();
    let reviews_ok = ps.iter().filter_map(|p| p.reviews.as_ref()).all(|v| approvals >= usize::from(v.count));
    let threads_ok = !ps.iter().any(|p| p.conversation_resolution) || r.unresolved_threads(it.n) == 0;
    if !(checks_ok && reviews_ok && threads_ok) {
        return "BLOCKED";
    }
    if merge == Some(true) { "CLEAN" } else { "UNKNOWN" }
}

impl Node<'_> {
    fn pull_number_id(&self) -> String {
        scoped(if self.it.is_pull() { NodeType::PullRequest } else { NodeType::Issue }, self.r, self.it.row.id.0)
    }
}

impl Obj for Node<'_> {
    fn type_name(&self) -> &'static str {
        if self.it.is_pull() { "PullRequest" } else { "Issue" }
    }
    fn field<'s>(&'s self, f: &str, a: &Args) -> Option<Out<'s>> {
        let (r, it) = (self.r, &self.it);
        let n = it.n;
        let path = if it.is_pull() { "pull" } else { "issues" };
        let common = match f {
            "id" => Some(leaf(self.pull_number_id())),
            "number" => Some(leaf(n.0)),
            "title" => Some(leaf(&*it.row.title)),
            "body" => Some(leaf(&*it.row.body)),
            "url" => Some(leaf(format!("{}/{}/{}/{path}/{}", r.host.web(), r.at.owner, r.at.name, n.0))),
            "createdAt" => Some(leaf(iso(it.row.created))),
            "updatedAt" => Some(leaf(iso(it.row.updated))),
            "author" => Some(account(r, it.row.author)),
            "milestone" => Some(milestone(r, graftyard_git::tiers::issue_milestone(r.meta, n))),
            // A `UserConnection`: an App's bot account, which is no `User`, is left out, as GitHub lists bots only in
            // `assignedActors` [inference: the schema's `Issue.assignees` is `UserConnection!`].
            "assignees" => {
                let users = r.assignees_of(n).into_iter().filter(|a| graftyard_identity::AppId::of_bot(*a).is_none());
                let nodes = users.map(|id| Box::new(Account { r, id }) as Box<dyn Obj>);
                Some(obj(Conn::window("UserConnection", nodes.collect(), a)))
            }
            // An `AssigneeConnection`: every assignee, `graftyard-agent`'s bot as a `Bot`, as GitHub lists its agent
            // among an issue's `assignedActors`.
            "assignedActors" => {
                let nodes: Vec<Box<dyn Obj>> = r.assignees_of(n).into_iter().map(|id| actor(r, id)).collect();
                let page = Conn::window("AssigneeConnection", nodes, a);
                Some(obj(Edged { conn: page, edge: "AssigneeEdge", start: 0 }))
            }
            "labels" => Some(obj(Conn::window("LabelConnection", labels(r, r.labels_of(n)), a))),
            "reactionGroups" => Some(Out::List(Vec::new())),
            "comments" => {
                let nodes = r
                    .comments_of(n)
                    .into_iter()
                    .map(|(id, row)| Box::new(Comment { r, id: id.0, row, on_pull: it.is_pull(), n }) as Box<dyn Obj>);
                Some(obj(Conn::window("IssueCommentConnection", nodes.collect(), a)))
            }
            "projectItems" => Some(obj(Conn::all("ProjectV2ItemConnection", Vec::new()))),
            _ => None,
        };
        if common.is_some() {
            return common;
        }
        match &it.pull {
            None => self.issue_field(f),
            Some(_) => self.pull_field(f, a),
        }
    }
}

impl<'r> Node<'r> {
    fn issue_field<'s>(&'s self, f: &str) -> Option<Out<'s>> {
        let row = &self.it.row;
        Some(match f {
            "state" => leaf(if row.open { "OPEN" } else { "CLOSED" }),
            "stateReason" => leaf(row.reason.map(|r| match r {
                StateReason::Completed => "COMPLETED",
                StateReason::NotPlanned => "NOT_PLANNED",
                StateReason::Reopened => "REOPENED",
            })),
            "issueType" | "parent" => Out::Null,
            "subIssues" | "blockedBy" | "blocking" => obj(Conn::all("IssueConnection", Vec::new())),
            "subIssuesSummary" => obj(SubIssues),
            _ => return None,
        })
    }

    fn pull_field<'s>(&'s self, f: &str, a: &Args) -> Option<Out<'s>> {
        let r = self.r;
        let n = self.it.n;
        let (pull, head) = self.it.pull.as_ref().expect("a pull request");
        let fork = pull.head.repo != r.at.id;
        let head_repo = if fork { r.dir.repo(pull.head.repo) } else { Some(r.at.clone()) };
        Some(match f {
            "state" => leaf(match head.state {
                PrState::Open { .. } => "OPEN",
                PrState::Closed { .. } => "CLOSED",
                PrState::Merged { .. } => "MERGED",
            }),
            "isDraft" => leaf(matches!(head.state, PrState::Open { draft: true })),
            "headRefName" => leaf(branch(&pull.head.branch)),
            "baseRefName" => leaf(branch(&pull.base)),
            "headRefOid" => leaf(head.head_sha.hex()),
            "isCrossRepository" => leaf(fork),
            "headRepository" => match head_repo {
                Some(at) => obj(Repository { r, at }),
                None => Out::Null,
            },
            "headRepositoryOwner" => match head_repo {
                Some(at) => obj(Account { r, id: at.owner_id }),
                None => Out::Null,
            },
            "maintainerCanModify" => leaf(false),
            "autoMergeRequest" => Out::Null,
            "isInMergeQueue" => leaf(graftyard_git::queue::queued(r.core, n).is_some()),
            "isMergeQueueEnabled" => leaf(r.protections(&pull.base).iter().any(|p| p.merge_queue.is_some())),
            "mergeable" => leaf(self.mergeable()),
            "mergeStateStatus" => leaf(self.merge_state()),
            "reviewDecision" => leaf(self.review_decision()),
            "additions" | "deletions" => {
                let c = r.counts(pull, head);
                leaf(if f == "additions" { c.additions } else { c.deletions })
            }
            "commits" => obj(Commits {
                r,
                base: pull.base.clone(),
                head: head.head_sha,
                a: a.clone(),
                total: r.counts(pull, head).commits,
            }),
            "reviews" => {
                let nodes = r
                    .reviews_of(n)
                    .into_iter()
                    .filter(|(_, v)| v.state != ReviewState::Pending)
                    .map(|(id, row)| Box::new(Review { r, id, row }) as Box<dyn Obj>);
                obj(Conn::window("PullRequestReviewConnection", nodes.collect(), a))
            }
            "reviewRequests" => {
                let nodes = r.review_requests_of(n).into_iter().map(|g| Box::new(Request { r, g }) as Box<dyn Obj>);
                obj(Conn::window("ReviewRequestConnection", nodes.collect(), a))
            }
            _ => return None,
        })
    }

    /// The recorded test merge (`TestMerged`), while it is of the pull request's current head and its base's current
    /// tip (`graftyard_git::prsync::mergeable`); `None` until `PrSync` records the next one.
    /// With none, an open same-repository pull request is recorded in `MergeAsks`.
    fn test_merge(&self) -> Option<bool> {
        let (got, ask) = test_merge(self.r, &self.it);
        if let Some(pair) = ask {
            ASKS.with(|a| {
                if let Some(a) = a.borrow_mut().as_mut() {
                    if self.listed {
                        a.listed.insert(self.it.n);
                    } else {
                        a.single.insert(self.it.n, pair);
                    }
                }
            });
        }
        got
    }

    /// GraphQL's `mergeable`: `MERGEABLE` or `CONFLICTING` from the current test merge, `UNKNOWN` until one is recorded.
    fn mergeable(&self) -> &'static str {
        match self.test_merge() {
            Some(true) => "MERGEABLE",
            Some(false) => "CONFLICTING",
            None => "UNKNOWN",
        }
    }

    /// GraphQL's `mergeStateStatus`, from what `check_protection` reads in Core and the test merge: a draft, then
    /// a conflicting test merge (`DIRTY`), then failing or missing required checks and reviews and unresolved threads
    /// (`BLOCKED`), then `CLEAN` on a clean test merge, else `UNKNOWN` while the current one has not run.
    fn merge_state(&self) -> &'static str {
        let (_, head) = self.it.pull.as_ref().expect("a pull request");
        if matches!(head.state, PrState::Open { draft: true }) {
            return "DRAFT";
        }
        merge_state(self.r, &self.it, self.test_merge())
    }

    fn review_decision(&self) -> Option<&'static str> {
        let (pull, _) = self.it.pull.as_ref().expect("a pull request");
        let need = self.r.protections(&pull.base).iter().filter_map(|p| p.reviews.as_ref().map(|v| v.count)).max()?;
        let v = self.r.verdicts(self.it.n);
        Some(if v.iter().any(|v| v.state == ReviewState::ChangesRequested) {
            "CHANGES_REQUESTED"
        } else if v.iter().filter(|v| v.state == ReviewState::Approved).count() >= usize::from(need) {
            "APPROVED"
        } else {
            "REVIEW_REQUIRED"
        })
    }
}

struct SubIssues;

impl Obj for SubIssues {
    fn type_name(&self) -> &'static str {
        "SubIssuesSummary"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        matches!(f, "total" | "completed" | "percentCompleted").then(|| leaf(0))
    }
}

// ---- comments, reviews, review requests ----

pub fn comment<'r>(r: &'r Repo<'r>, id: DbId, row: CommentRow, on_pull: bool, n: IssueNumber) -> impl Obj + 'r {
    Comment { r, id, row, on_pull, n }
}

struct Comment<'r> {
    r: &'r Repo<'r>,
    id: DbId,
    row: CommentRow,
    on_pull: bool,
    n: IssueNumber,
}

impl Obj for Comment<'_> {
    fn type_name(&self) -> &'static str {
        "IssueComment"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let r = self.r;
        let me = r.dir.viewer();
        Some(match f {
            "id" => leaf(scoped(NodeType::IssueComment, r, self.id.0)),
            "author" => account(r, self.row.author),
            "authorAssociation" => leaf(association(r, self.row.author)),
            "body" => leaf(&*self.row.body),
            "createdAt" => leaf(iso(self.row.created)),
            "includesCreatedEdit" => leaf(self.row.updated != self.row.created),
            "isMinimized" => leaf(false),
            "minimizedReason" => Out::Null,
            "reactionGroups" => Out::List(Vec::new()),
            "url" => leaf(format!(
                "{}/{}/{}/{}/{}#issuecomment-{}",
                r.host.web(),
                r.at.owner,
                r.at.name,
                if self.on_pull { "pull" } else { "issues" },
                self.n.0,
                self.id.0
            )),
            "viewerDidAuthor" => leaf(me.is_some() && me == self.row.author),
            _ => return None,
        })
    }
}

struct Review<'r> {
    r: &'r Repo<'r>,
    id: DbId,
    row: ReviewRow,
}

/// The `PullRequestReview` with id `id` on pull request `n`, as `addPullRequestReview`'s payload names it.
pub fn review<'r>(r: &'r Repo<'r>, n: IssueNumber, id: DbId) -> Option<impl Obj + 'r> {
    let (id, row) = r.reviews_of(n).into_iter().find(|(i, _)| *i == id)?;
    Some(Review { r, id, row })
}

impl Obj for Review<'_> {
    fn type_name(&self) -> &'static str {
        "PullRequestReview"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let r = self.r;
        Some(match f {
            "id" => leaf(scoped(NodeType::PullRequestReview, r, self.id.0)),
            "author" => account(r, self.row.reviewer),
            "authorAssociation" => leaf(association(r, self.row.reviewer)),
            "submittedAt" => leaf(iso(self.row.at)),
            "body" => leaf(&*self.row.body),
            "state" => leaf(match (self.row.dismissed.is_some(), self.row.state) {
                (true, _) => "DISMISSED",
                (_, ReviewState::Pending) => "PENDING",
                (_, ReviewState::Approved) => "APPROVED",
                (_, ReviewState::ChangesRequested) => "CHANGES_REQUESTED",
                (_, ReviewState::Commented) => "COMMENTED",
            }),
            "commit" => obj(CommitObj { r, oid: self.row.commit, base: None }),
            "reactionGroups" => Out::List(Vec::new()),
            _ => return None,
        })
    }
}

/// A `ReviewRequest`, from its `review_request` key: `user:<id>` or `team:<id>`.
struct Request<'r> {
    r: &'r Repo<'r>,
    g: String,
}

struct Team {
    org: String,
    name: String,
    slug: String,
}

impl Obj for Team {
    fn type_name(&self) -> &'static str {
        "Team"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "name" => leaf(self.name.clone()),
            "slug" => leaf(self.slug.clone()),
            "organization" => obj(OrgLogin(self.org.clone())),
            _ => return None,
        })
    }
}

struct OrgLogin(String);

impl Obj for OrgLogin {
    fn type_name(&self) -> &'static str {
        "Organization"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        (f == "login").then(|| leaf(self.0.clone()))
    }
}

impl Obj for Request<'_> {
    fn type_name(&self) -> &'static str {
        "ReviewRequest"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        if f != "requestedReviewer" {
            return None;
        }
        let (kind, id) = self.g.split_once(':')?;
        let id: i64 = id.parse().ok()?;
        Some(match kind {
            "user" => obj(Account { r: self.r, id: AccountId(DbId(id)) }),
            _ => match self.r.dir.team(DbId(id)) {
                Some((org, name, slug)) => obj(Team { org, name, slug }),
                None => Out::Null,
            },
        })
    }
}

// ---- commits and checks ----

/// `PullRequest.commits`: gh asks only for the head commit (`last: 1`) and the count.
struct Commits<'r> {
    r: &'r Repo<'r>,
    base: RefName,
    head: ObjectId,
    a: Args,
    total: u32,
}

impl Obj for Commits<'_> {
    fn type_name(&self) -> &'static str {
        "PullRequestCommitConnection"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let _ = &self.a;
        Some(match f {
            "totalCount" => leaf(self.total),
            "nodes" => Out::List(vec![Box::new(PrCommit(CommitObj {
                r: self.r,
                oid: self.head,
                base: Some(self.base.clone()),
            }))]),
            _ => return None,
        })
    }
}

struct PrCommit<'r>(CommitObj<'r>);

impl Obj for PrCommit<'_> {
    fn type_name(&self) -> &'static str {
        "PullRequestCommit"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        (f == "commit").then(|| obj(&self.0))
    }
}

/// A `Commit`, with the base branch whose rules decide `isRequired` when it is a pull request's head.
struct CommitObj<'r> {
    r: &'r Repo<'r>,
    oid: ObjectId,
    base: Option<RefName>,
}

impl Obj for CommitObj<'_> {
    fn type_name(&self) -> &'static str {
        "Commit"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        Some(match f {
            "oid" => leaf(self.oid.hex()),
            "statusCheckRollup" => {
                let runs = self.r.check_runs(&self.oid);
                let statuses = latest_statuses(self.r, &self.oid);
                if runs.is_empty() && statuses.is_empty() {
                    Out::Null
                } else {
                    obj(Rollup { r: self.r, base: self.base.clone(), runs, statuses })
                }
            }
            _ => return None,
        })
    }
}

/// The latest status per context, as the rollup and the combined status show them.
pub fn latest_statuses(r: &Repo<'_>, sha: &ObjectId) -> Vec<Timed<StatusUpdate>> {
    let mut seen = std::collections::BTreeSet::new();
    r.statuses(sha, 0, usize::MAX).into_iter().filter(|s| seen.insert(s.rec.context.clone())).collect()
}

/// The latest run per (app, name): a re-run replaces the run it reruns in the rollup.
fn latest_runs(runs: Vec<Timed<CheckRunUpdate>>) -> Vec<Timed<CheckRunUpdate>> {
    let mut by: std::collections::BTreeMap<(i64, Box<str>), Timed<CheckRunUpdate>> = Default::default();
    for t in runs {
        let k = (t.rec.app.0.0, t.rec.name.clone());
        if by.get(&k).is_none_or(|o| o.rec.run < t.rec.run) {
            by.insert(k, t);
        }
    }
    by.into_values().collect()
}

struct Rollup<'r> {
    r: &'r Repo<'r>,
    base: Option<RefName>,
    runs: Vec<Timed<CheckRunUpdate>>,
    statuses: Vec<Timed<StatusUpdate>>,
}

impl Obj for Rollup<'_> {
    fn type_name(&self) -> &'static str {
        "StatusCheckRollup"
    }
    fn field<'s>(&'s self, f: &str, a: &Args) -> Option<Out<'s>> {
        if f != "contexts" {
            return None;
        }
        let mut nodes: Vec<Box<dyn Obj + 's>> = Vec::new();
        for t in latest_runs(self.runs.clone()) {
            nodes.push(Box::new(Run { r: self.r, base: self.base.clone(), t }));
        }
        for t in &self.statuses {
            nodes.push(Box::new(Status { r: self.r, base: self.base.clone(), t: t.clone() }));
        }
        // `after` continues from a position this connection's own `endCursor` gave.
        let skip = a.get("after").and_then(Value::as_str).and_then(parse_cursor).unwrap_or(0).max(0) as usize;
        let total = nodes.len();
        let nodes: Vec<Box<dyn Obj + 's>> = nodes.into_iter().skip(skip).collect();
        let n = first_or_last(a);
        let more = nodes.len() > n;
        let nodes: Vec<Box<dyn Obj + 's>> = nodes.into_iter().take(n).collect();
        let end = (!nodes.is_empty()).then(|| cursor((skip + nodes.len()) as i64));
        Some(obj(Conn { ty: "StatusCheckRollupContextConnection", nodes, total, more, end, extra: Vec::new() }))
    }
}

struct Run<'r> {
    r: &'r Repo<'r>,
    base: Option<RefName>,
    t: Timed<CheckRunUpdate>,
}

fn check_status(s: CheckStatus) -> &'static str {
    match s {
        CheckStatus::Queued => "QUEUED",
        CheckStatus::InProgress => "IN_PROGRESS",
        CheckStatus::Completed => "COMPLETED",
        CheckStatus::Waiting => "WAITING",
        CheckStatus::Requested => "REQUESTED",
        CheckStatus::Pending => "PENDING",
    }
}

pub fn conclusion(c: CheckConclusion) -> &'static str {
    match c {
        CheckConclusion::ActionRequired => "ACTION_REQUIRED",
        CheckConclusion::Cancelled => "CANCELLED",
        CheckConclusion::Failure => "FAILURE",
        CheckConclusion::Neutral => "NEUTRAL",
        CheckConclusion::Success => "SUCCESS",
        CheckConclusion::Skipped => "SKIPPED",
        CheckConclusion::Stale => "STALE",
        CheckConclusion::TimedOut => "TIMED_OUT",
        CheckConclusion::StartupFailure => "STARTUP_FAILURE",
    }
}

impl Obj for Run<'_> {
    fn type_name(&self) -> &'static str {
        "CheckRun"
    }
    fn field<'s>(&'s self, f: &str, a: &Args) -> Option<Out<'s>> {
        let c = &self.t.rec;
        Some(match f {
            "name" => leaf(&*c.name),
            "status" => leaf(check_status(c.status)),
            "conclusion" => leaf(c.conclusion.map(conclusion)),
            "startedAt" => leaf(c.started.map(iso)),
            "completedAt" => leaf(c.completed.map(iso)),
            "detailsUrl" => leaf(c.details_url.as_ref().map(|u| u.0.to_string())),
            // Actions workflow runs arrive with Milestone 4; until then a run belongs to no workflow run.
            "checkSuite" => obj(Suite),
            "isRequired" => leaf(self.base.as_ref().is_some_and(|b| self.r.is_required(b, &c.name, Some(c.app)))),
            "annotations" => {
                let nodes = c
                    .output
                    .as_ref()
                    .into_iter()
                    .flat_map(|o| &o.annotations)
                    .map(|annotation| {
                        Box::new(Annotation { r: self.r, head_sha: c.head_sha, row: annotation.clone() })
                            as Box<dyn Obj>
                    })
                    .collect();
                obj(Conn::window("CheckAnnotationConnection", nodes, a))
            }
            _ => return None,
        })
    }
}

struct Annotation<'r> {
    r: &'r Repo<'r>,
    head_sha: ObjectId,
    row: CheckAnnotation,
}

impl Obj for Annotation<'_> {
    fn type_name(&self) -> &'static str {
        "CheckAnnotation"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let a = &self.row;
        Some(match f {
            "annotationLevel" => leaf(match a.level {
                AnnotationLevel::Failure => "FAILURE",
                AnnotationLevel::Notice => "NOTICE",
                AnnotationLevel::Warning => "WARNING",
            }),
            "blobUrl" => leaf(format!(
                "{}/{}/{}/blob/{}/{}",
                self.r.host.web(),
                self.r.at.owner,
                self.r.at.name,
                self.head_sha.hex(),
                a.path
            )),
            "databaseId" | "rawDetails" => Out::Null,
            "location" => obj(AnnotationSpan { start: a.start_line, end: a.end_line }),
            "message" => leaf(&*a.message),
            "path" => leaf(&*a.path),
            "title" => leaf(a.title.as_deref()),
            _ => return None,
        })
    }
}

struct AnnotationSpan {
    start: u32,
    end: u32,
}

impl Obj for AnnotationSpan {
    fn type_name(&self) -> &'static str {
        "CheckAnnotationSpan"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        match f {
            "start" => Some(obj(AnnotationPosition(self.start))),
            "end" => Some(obj(AnnotationPosition(self.end))),
            _ => None,
        }
    }
}

struct AnnotationPosition(u32);

impl Obj for AnnotationPosition {
    fn type_name(&self) -> &'static str {
        "CheckAnnotationPosition"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        match f {
            "line" => Some(leaf(self.0)),
            "column" => Some(Out::Null),
            _ => None,
        }
    }
}

struct Suite;

impl Obj for Suite {
    fn type_name(&self) -> &'static str {
        "CheckSuite"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        (f == "workflowRun").then_some(Out::Null)
    }
}

struct Status<'r> {
    r: &'r Repo<'r>,
    base: Option<RefName>,
    t: Timed<StatusUpdate>,
}

impl Obj for Status<'_> {
    fn type_name(&self) -> &'static str {
        "StatusContext"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let s = &self.t.rec;
        Some(match f {
            "context" => leaf(&*s.context),
            "state" => leaf(match s.state {
                StatusState::Error => "ERROR",
                StatusState::Failure => "FAILURE",
                StatusState::Pending => "PENDING",
                StatusState::Success => "SUCCESS",
            }),
            "targetUrl" => leaf(s.target_url.as_ref().map(|u| u.0.to_string())),
            "description" => leaf(s.description.as_deref()),
            "createdAt" => leaf(iso(self.t.at)),
            "isRequired" => leaf(self.base.as_ref().is_some_and(|b| self.r.is_required(b, &s.context, None))),
            _ => return None,
        })
    }
}

// ---- search ----

/// `Query.search` with `type: ISSUE_ADVANCED`, for the qualifiers gh's list commands write: `repo:`, `type:`,
/// `state:`, `label:`, `author:`, `assignee:`, `draft:`. A query with any other qualifier or free text is refused
/// rather than answered wrong; repository search beyond these is `rest:search` at T1.
pub fn search<'r>(r: &'r Repo<'r>, a: &Args) -> Out<'r> {
    let q = a.get("query").and_then(Value::as_str).unwrap_or("");
    let mut kind = None;
    let mut state = StateFilter::All;
    let (mut labels, mut author, mut assignee, mut draft) = (Vec::new(), None, None, None);
    for term in q.split_whitespace() {
        let (k, v) = term.split_once(':').unwrap_or(("", term));
        let v = v.trim_matches('"');
        match k {
            "repo" if v == format!("{}/{}", r.at.owner, r.at.name) => {}
            "type" | "is" if v == "issue" => kind = Some(IssueKind::Issue),
            "type" | "is" if v == "pr" => kind = Some(IssueKind::PullRequest),
            "state" if v == "open" => state = StateFilter::Open,
            "state" if v == "closed" => state = StateFilter::Closed,
            "label" => labels.push(v.to_lowercase()),
            "author" => author = Some(r.dir.by_login(v)),
            "assignee" => assignee = Some(r.dir.by_login(v)),
            "draft" => draft = Some(v == "true"),
            _ => return Out::Err("INVALID_QUERY", format!("search qualifier '{term}' is not served")),
        }
    }
    let Some(kind) = kind else { return Out::Err("INVALID_QUERY", "search needs type:issue or type:pr".into()) };
    let keep = |it: &Item| {
        let names: Vec<String> = r.labels_of(it.n).into_iter().map(|(_, l)| l.name.0.to_lowercase()).collect();
        labels.iter().all(|l| names.contains(l))
            && author.is_none_or(|w| w.is_some() && w == it.row.author)
            && assignee.is_none_or(|w| w.is_some_and(|w| r.assignees_of(it.n).contains(&w)))
            && draft.is_none_or(|d| matches!(it.pr_state(), Some(PrState::Open { draft }) if draft == d))
    };
    // `Conn::window` over every match: a selection (`crate::narrow`).
    let mut select = || {
        let (all, _) = r.list(kind, state, None, usize::MAX, &keep);
        let (total, n) = (all.len(), first_or_last(a));
        let mut page: Vec<IssueNumber> = all.into_iter().map(|i| i.n).collect();
        if a.contains_key("last") && !a.contains_key("first") {
            page.drain(..total.saturating_sub(n));
        } else {
            page.truncate(n);
        }
        Pick::of_numbers(page, total, total > n)
    };
    let pick = r.dir.pick(&format!("search{}", serde_json::to_string(a).unwrap_or_default()), &mut select);
    let nodes: Vec<Box<dyn Obj + 'r>> = pick
        .numbers()
        .into_iter()
        .filter_map(|n| r.item(n))
        .map(|it| Box::new(Node { r, it, listed: true }) as Box<dyn Obj>)
        .collect();
    let end = (!nodes.is_empty()).then(|| cursor(nodes.len() as i64));
    let mut c =
        Conn { ty: "SearchResultItemConnection", nodes, total: pick.total, more: pick.more, end, extra: Vec::new() };
    c.extra.push(("issueCount", json!(pick.total)));
    obj(c)
}

// ---- releases ----

/// `Release`, for gh's `RepositoryReleaseByTag` and `RepositoryReleaseList`.
struct Release<'r> {
    r: &'r Repo<'r>,
    id: RepoReleaseId,
    row: ReleaseRow,
}

impl Obj for Release<'_> {
    fn type_name(&self) -> &'static str {
        "Release"
    }
    fn field<'s>(&'s self, f: &str, _: &Args) -> Option<Out<'s>> {
        let (r, rec) = (self.r, &self.row.rec);
        let tag = rec.tag.display();
        let tag = tag.strip_prefix("refs/tags/").map(str::to_owned).unwrap_or(tag);
        Some(match f {
            "id" => leaf(scoped(NodeType::Release, r, self.id.0.0)),
            "databaseId" => leaf(graftyard_wire::database_id(self.id.0.0)),
            "name" => leaf((!rec.name.is_empty()).then(|| rec.name.to_string())),
            "description" => leaf((!rec.body.is_empty()).then(|| rec.body.to_string())),
            "tagName" => leaf(tag),
            "isDraft" => leaf(rec.draft),
            "isPrerelease" => leaf(rec.prerelease),
            "isLatest" => leaf(r.latest_release() == Some(self.id)),
            "immutable" => leaf(false),
            "createdAt" => leaf(iso(self.row.created)),
            "publishedAt" => leaf(self.row.published.map(iso)),
            // `Release.author` is a `User`, which an App's bot account (F160, 32.38) is not: `null`, as before.
            "author" => account(r, rec.author.filter(|a| graftyard_identity::AppId::of_bot(*a).is_none())),
            _ => return None,
        })
    }
}

/// `Repository.releases(first:, after:, orderBy: {field: CREATED_AT, direction:})`, keyed by id, which grows with
/// creation. `NAME` order is not one gh sends.
fn releases<'r>(r: &'r Repo<'r>, a: &Args) -> Conn<'r> {
    let mut all = r.releases();
    if a.get("orderBy").and_then(|o| o.get("direction")).and_then(Value::as_str) == Some("ASC") {
        all.reverse();
    }
    let total = all.len();
    let after = a.get("after").and_then(Value::as_str).and_then(parse_cursor);
    let start = after.map_or(0, |c| c as usize);
    let n = first_or_last(a);
    let page: Vec<(RepoReleaseId, ReleaseRow)> = all.into_iter().skip(start).take(n + 1).collect();
    let more = page.len() > n;
    let nodes: Vec<Box<dyn Obj + 'r>> =
        page.into_iter().take(n).map(|(id, row)| Box::new(Release { r, id, row }) as Box<dyn Obj + 'r>).collect();
    let end = (!nodes.is_empty()).then(|| cursor((start + nodes.len()) as i64));
    Conn { ty: "ReleaseConnection", nodes, total, more, end, extra: Vec::new() }
}
