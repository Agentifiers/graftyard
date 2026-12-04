//! Narrow API reads (`graftyard_api::narrow`): a member answers only the rows one reply renders, with the selections
//! it made over its whole fold, and the edge renders the same reply from them. Every case checks the edge's reply
//! against the reply over both whole tiers, as bytes on the wire, and the rows the member sent against the rows the
//! reply needs. The repository has 40 issues and pull requests whose creation, update, and comment orders all differ
//! from their numbers, so a page cut from the wrong order, a filter applied after paging, or a count over the page
//! differs from the whole-tier reply.

mod common;

use common::*;
use graftyard_api::hosted::{HostedDir, TierRows};
use graftyard_api::narrow::{Picks, Route, Spec, answer, rest_get};
use graftyard_api::view::Repo;
use graftyard_api::wire::Host;
use graftyard_fold::{MemStore, Read};
use graftyard_git::issue_ops::{IssueOp, IssueOut};
use graftyard_git::issues::{
    AppId, CheckConclusion, CheckRunId, CheckRunUpdate, CheckStatus, CheckSuiteId, CommentTarget, DiffSide,
    IssueChange, IssueNumber, LabelId, LabelName, LineAnchor, RepoSettings, StatusId, StatusState, StatusUpdate,
    Visibility,
};
use graftyard_types::{AccountId, DbId, Index, Timestamp};
use serde_json::{Value, json};
use smallvec::{SmallVec, smallvec};

const GH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/gh");
/// An account only a review request names, on the same name shard as `WRITER`, so the shard cut alone would not drop
/// its login.
fn unnamed() -> i64 {
    let shard = graftyard_identity::account_shard(AccountId(DbId(WRITER)));
    (200..).find(|i| graftyard_identity::account_shard(AccountId(DbId(*i))) == shard).unwrap()
}

/// One item as the test reads it straight from the metadata rows, independently of `Repo` and its selections.
struct Row {
    n: u32,
    pull: bool,
    open: bool,
    merged: bool,
    created: u64,
    updated: u64,
    comments: u32,
    labels: Vec<String>,
}

fn rows(c: &Chain) -> Vec<Row> {
    use graftyard_git::tiers::{IssueRow, LabelRow, get_rec};
    let m = &c.members[0].meta;
    (1..=60u32)
        .filter_map(|n| {
            let r: IssueRow = get_rec(m, "issue", &[graftyard_fold::Val::Int(i64::from(n))])?;
            let labels = m
                .prefix("issue_label", &[graftyard_fold::Val::Int(i64::from(n))])
                .into_iter()
                .filter_map(|(k, _)| get_rec::<LabelRow>(m, "label", &[k[1].clone()]))
                .map(|l| l.name.0.to_lowercase())
                .collect();
            let head: Option<graftyard_git::issues::PullHead> =
                get_rec(&c.members[0].core, "pull_head", &[graftyard_fold::Val::Int(i64::from(n))]);
            Some(Row {
                n,
                pull: r.kind == graftyard_git::issues::IssueKind::PullRequest,
                open: r.open,
                merged: head.is_some_and(|h| matches!(h.state, graftyard_git::issues::PrState::Merged { .. })),
                created: r.created.0,
                updated: r.updated.0,
                comments: r.comments,
                labels,
            })
        })
        .collect()
}

fn param<'q>(q: &'q str, k: &str) -> Option<&'q str> {
    q.split('&').filter_map(|kv| kv.split_once('=')).find(|(a, _)| *a == k).map(|(_, v)| v)
}

/// `GET /issues`'s page by GHES's documented rules, from `rows`: state, then every label, then sort and direction
/// over all of them, then the page. The numbers, and whether a next page exists.
fn rest_oracle(c: &Chain, q: &str) -> (Vec<u32>, bool) {
    let mut all: Vec<Row> = rows(c)
        .into_iter()
        .filter(|r| match param(q, "state") {
            Some("closed") => !r.open,
            Some("all") => true,
            _ => r.open,
        })
        .filter(|r| param(q, "labels").is_none_or(|ls| ls.split(',').all(|l| r.labels.contains(&l.to_owned()))))
        .collect();
    let key = |r: &Row| match param(q, "sort") {
        Some("updated") => (r.updated, r.n),
        Some("comments") => (u64::from(r.comments), r.n),
        _ => (r.created, r.n),
    };
    all.sort_by_key(key);
    if param(q, "direction") != Some("asc") {
        all.reverse();
    }
    let per = param(q, "per_page").and_then(|v| v.parse().ok()).unwrap_or(30usize).min(100);
    let page = param(q, "page").and_then(|v| v.parse().ok()).unwrap_or(1usize);
    let page_items = all.iter().skip((page - 1) * per).take(per).map(|r| r.n).collect();
    (page_items, all.len() > page * per)
}

/// A connection's page by number, newest first: the items of `pull` kind in `states`, after the cursor, first `n`;
/// with the count of every match and whether more follow.
fn gql_oracle(c: &Chain, pull: bool, states: &[&str], after: Option<u32>, n: usize) -> (Vec<u32>, usize, bool) {
    let state = |r: &Row| match (r.open, r.merged) {
        (true, _) => "OPEN",
        (false, true) => "MERGED",
        (false, false) => "CLOSED",
    };
    let mut all: Vec<Row> =
        rows(c).into_iter().filter(|r| r.pull == pull && (states.is_empty() || states.contains(&state(r)))).collect();
    all.sort_by_key(|r| std::cmp::Reverse(r.n));
    let total = all.len();
    let page: Vec<u32> = all.iter().map(|r| r.n).filter(|i| after.is_none_or(|a| *i < a)).collect();
    (page.iter().copied().take(n).collect(), total, page.len() > n)
}

fn host() -> Host {
    Host::new("ghes.example.com", false).unwrap()
}

fn settings() -> RepoSettings {
    RepoSettings {
        owner: AccountId(DbId(OWNER)),
        enterprise: None,
        visibility: Visibility::Public,
        default_branch: name("refs/heads/main"),
        archived: false,
        description: None,
        homepage: None,
        topics: SmallVec::new(),
        has_issues: true,
        has_wiki: false,
        has_projects: false,
        merge_methods: smallvec![graftyard_git::issues::MergeMethod::Merge],
        delete_branch_on_merge: false,
        allow_auto_merge: false,
        allow_update_branch: false,
        check_retention_days: 90,
    }
}

/// 40 items: every third an issue, the rest pull requests (drafts among them), some closed, labelled `bug` or `ui`,
/// assigned, commented, and touched again in an order unrelated to their numbers; plus review comments, check runs,
/// statuses, and a release.
fn big() -> Chain {
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    let label = |c: &mut Chain, n: &str, color| match c
        .commit(WRITER, IssueOp::DefineLabel { id: None, name: LabelName(n.into()), color, description: None })
        .unwrap()
    {
        IssueOut::Id(id) => LabelId(id),
        o => panic!("{o:?}"),
    };
    let (bug, ui) = (label(&mut c, "bug", [1, 2, 3]), label(&mut c, "ui", [4, 5, 6]));
    // Creation times out of number order: item n is created at a time that is a permutation of n.
    for n in 1..=40u32 {
        c.now = Timestamp(1_793_000_000_000 + u64::from((n * 17) % 41) * 1_000);
        let labels: SmallVec<[LabelId; 4]> = match n % 4 {
            0 => smallvec![bug],
            1 => smallvec![bug, ui],
            2 => smallvec![ui],
            _ => SmallVec::new(),
        };
        let assignees = if n % 5 == 0 { smallvec![AccountId(DbId(WRITER))] } else { SmallVec::new() };
        let author = if n % 2 == 0 { READER } else { WRITER };
        if n % 3 == 0 {
            c.commit(
                author,
                IssueOp::OpenIssue { title: format!("issue {n}").into(), body: "b".into(), labels, assignees },
            )
            .unwrap();
        } else {
            let branch = format!("refs/heads/b{n}");
            c.push(&branch, oid(100 + n as u8));
            c.commit(
                author,
                IssueOp::OpenPr {
                    head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name(&branch) },
                    base: name("refs/heads/main"),
                    title: format!("pr {n}").into(),
                    body: "p".into(),
                    draft: n % 7 == 0,
                    head_sha: oid(100 + n as u8),
                    base_sha: oid(1),
                },
            )
            .unwrap();
            if !labels.is_empty() {
                c.commit(WRITER, IssueOp::ApplyLabels { n: IssueNumber(n), add: labels, remove: SmallVec::new() })
                    .unwrap();
            }
        }
    }
    // Updates and comments in another order again; a few closed.
    for (i, n) in [7u32, 33, 2, 18, 40, 11, 25, 4, 29, 13].into_iter().enumerate() {
        c.now = Timestamp(1_793_100_000_000 + i as u64 * 1_000);
        for _ in 0..(n % 4) {
            c.commit(
                READER,
                IssueOp::Comment { on: CommentTarget::Issue(IssueNumber(n)), body: "c".into(), reply_to: None },
            )
            .unwrap();
        }
        c.commit(OWNER, IssueOp::Change { n: IssueNumber(n), change: IssueChange::Title(format!("t{n}").into()) })
            .unwrap();
    }
    for n in [5u32, 6, 12, 30, 31] {
        c.commit(OWNER, IssueOp::Close { n: IssueNumber(n) }).unwrap();
    }
    // Review comments on two pull requests, created out of id order.
    let at = |commit, line| LineAnchor { commit, path: "a.rs".into(), line, start_line: None, side: DiffSide::Right };
    for (pr, line) in [(2u32, 3u32), (4, 1), (2, 1)] {
        c.now = Timestamp(c.now.0 + 1_000);
        c.commit(
            READER,
            IssueOp::Comment {
                on: CommentTarget::Review { n: IssueNumber(pr), review: None, at: at(oid(100 + pr as u8), line) },
                body: format!("rc {pr}/{line}").into(),
                reply_to: None,
            },
        )
        .unwrap();
    }
    // A review requested of an account no other row names, whose login a whole-tier read never fetched.
    c.commit(
        OWNER,
        IssueOp::RequestReviews {
            n: IssueNumber(2),
            reviewers: smallvec![graftyard_git::issues::Grantee::User(graftyard_identity::UserId(AccountId(DbId(
                unnamed()
            ))))],
            removed: false,
        },
    )
    .unwrap();
    // #2 is an agent's pull request, which the trust view reads from its `agent_meta` row.
    let meta = graftyard_git::agent::AgentMeta { app: AppId(DbId(7)), session: None, requester: None, repo: REPO };
    c.entry(
        graftyard_raft::EntryBody::Events(vec![graftyard_git::repo::RepoEvent::AgentMeta { n: IssueNumber(2), meta }]),
        graftyard_raft::TierSet::CORE,
    );
    for (id, sha, name) in [(50i64, 102u8, "build"), (51, 102, "test"), (52, 104, "build")] {
        c.commit(
            WRITER,
            IssueOp::RecordCheck(CheckRunUpdate {
                run: CheckRunId(DbId(id)),
                suite: CheckSuiteId(DbId(1)),
                app: AppId(DbId(5)),
                head_sha: oid(sha),
                name: name.into(),
                version: 1,
                status: CheckStatus::Completed,
                conclusion: Some(CheckConclusion::Success),
                started: Some(Timestamp(1_700_000_000_000)),
                completed: Some(Timestamp(1_700_000_060_000)),
                external_id: None,
                details_url: None,
                output: None,
            }),
        )
        .unwrap();
    }
    for (id, sha) in [(60i64, 102u8), (61, 102), (62, 104)] {
        c.commit(
            WRITER,
            IssueOp::RecordStatus(StatusUpdate {
                id: StatusId(DbId(id)),
                sha: oid(sha),
                context: "ci".into(),
                state: StatusState::Success,
                target_url: None,
                description: None,
                creator: AccountId(DbId(WRITER)),
            }),
        )
        .unwrap();
    }
    // Two merged pull requests, so CLOSED and MERGED select different items while `issue_order` files both as not
    // open: a connection paged from the order's keys alone for `states: [CLOSED]` would list the merged ones too.
    for (n, tip) in [(8u32, 200u8), (26, 201)] {
        let main = c.repo(0, &host(), &Dir::new(WRITER)).ref_value(&name("refs/heads/main"));
        let ev = graftyard_git::repo::RepoEvent::Merged {
            n: IssueNumber(n),
            base: graftyard_git::refs::RefUpdate { name: name("refs/heads/main"), expect: main, new: Some(oid(tip)) },
            head: oid(100 + n as u8),
            method: graftyard_git::issues::MergeMethod::Merge,
            also: Vec::new(),
            pack: None,
            verified: graftyard_git::merge::TreeDiffDigest(graftyard_types::Digest([0; 32])),
            engine: graftyard_git::merge::EngineVersion("t".into()),
            by: graftyard_identity::UserId(AccountId(DbId(OWNER))),
        };
        let tag = graftyard_git::tiers::tier_of(&ev);
        c.entry(graftyard_raft::EntryBody::Events(vec![ev]), tag);
    }
    c
}

/// The bytes the edge sends: status, headers, body.
fn wire(r: &graftyard_wire::Reply) -> Vec<u8> {
    framed(None, graftyard_wire::Surface::Rest, r.clone())
}

/// What the member answers for `route` over member 0's tiers.
fn member(c: &Chain, route: Route) -> Value {
    let m = &c.members[0];
    let spec = Spec { at: Dir::new(WRITER).home(), route };
    let named = || graftyard_api::hosted::accounts(&m.core, &m.meta);
    answer(&m.core, Some(&m.meta), 9, &serde_json::to_value(spec).unwrap(), &named)
}

/// The narrow rows as the edge loads them, and the directory with the member's picks.
fn edge_side(v: &Value) -> (MemStore, MemStore, Picks) {
    let rows = TierRows::from_value(v).expect("a narrow answer is tier rows");
    assert!(rows.complete);
    (TierRows::store(&rows.core), TierRows::store(rows.meta.as_ref().unwrap()), Picks::of(rows.picks.clone()))
}

/// A directory that knows every login and permission, with the member's picks, as `HostedDir` holds them.
struct Edge<'a> {
    base: Dir,
    picks: &'a Picks,
}

impl graftyard_api::view::Directory for Edge<'_> {
    fn login(&self, id: AccountId) -> Option<String> {
        self.base.login(id)
    }
    fn name(&self, id: AccountId) -> Option<String> {
        self.base.name(id)
    }
    fn is_org(&self, id: AccountId) -> bool {
        self.base.is_org(id)
    }
    fn by_login(&self, l: &str) -> Option<AccountId> {
        self.base.by_login(l)
    }
    fn permission(&self, id: AccountId) -> Option<graftyard_identity::RepoPermission> {
        self.base.permission(id)
    }
    fn repo(&self, id: graftyard_types::RepoId) -> Option<graftyard_api::view::RepoRef> {
        self.base.repo(id)
    }
    fn ref_of(
        &self,
        r: graftyard_types::RepoId,
        n: &graftyard_git::refs::RefName,
    ) -> Option<graftyard_git::refs::ObjectId> {
        self.base.ref_of(r, n)
    }
    fn team(&self, id: DbId) -> Option<(String, String, String)> {
        self.base.team(id)
    }
    fn viewer(&self) -> Option<AccountId> {
        self.base.viewer()
    }
    fn compare(
        &self,
        a: graftyard_git::refs::ObjectId,
        b: graftyard_git::refs::ObjectId,
    ) -> graftyard_api::view::Compare {
        self.base.compare(a, b)
    }
    fn pick(&self, key: &str, select: &mut dyn FnMut() -> graftyard_api::view::Pick) -> graftyard_api::view::Pick {
        self.picks.get(key, select)
    }
}

fn rest_route(tail: &[&str], query: &str) -> Route {
    Route::Rest {
        tail: tail.iter().map(|s| (*s).to_owned()).collect(),
        query: query.into(),
        path: format!("/repos/o/r/{}", tail.join("/")),
        agent: false,
    }
}

/// A REST `GET` rendered over the narrow answer and over both whole tiers: the same bytes, and the narrow rows hold
/// no more than the reply read. Returns the narrow core and metadata rows.
fn same_rest(c: &Chain, tail: &[&str], query: &str) -> (MemStore, MemStore) {
    let h = host();
    let whole_dir = Dir::new(WRITER);
    let whole = rest_get(&c.repo(0, &h, &whole_dir), tail, query, Index(9)).unwrap();
    let v = member(c, rest_route(tail, query));
    assert!(v.get("whole").is_none(), "{tail:?}?{query} is answered narrowly: {v}");
    let (core, meta, picks) = edge_side(&v);
    let dir = Edge { base: Dir::new(WRITER), picks: &picks };
    let r = Repo { host: &h, at: whole_dir.home(), core: &core, meta: &meta, dir: &dir };
    let narrow = rest_get(&r, tail, query, Index(9)).unwrap();
    assert!(!picks.missed(), "{tail:?}?{query}: the edge asked for a selection the member did not make");
    assert_eq!(
        String::from_utf8_lossy(&wire(&narrow)),
        String::from_utf8_lossy(&wire(&whole)),
        "{tail:?}?{query}: the narrow reply differs from the whole-tier one"
    );
    // A 404 the description does not document (`check-runs/999`, a release that does not exist) is checked for its
    // bytes only.
    if let (Ok(dir), false) = (std::env::var("GRAFTYARD_REPLIES"), narrow.status == 404) {
        let path = match tail {
            [] => "/repos/{owner}/{repo}",
            ["issues"] => "/repos/{owner}/{repo}/issues",
            ["pulls"] => "/repos/{owner}/{repo}/pulls",
            ["pulls", _] => "/repos/{owner}/{repo}/pulls/{pull_number}",
            ["issues", "comments"] => "/repos/{owner}/{repo}/issues/comments",
            ["issues", "events"] => "/repos/{owner}/{repo}/issues/events",
            ["issues", "comments", _] => "/repos/{owner}/{repo}/issues/comments/{comment_id}",
            ["issues", "events", _] => "/repos/{owner}/{repo}/issues/events/{event_id}",
            ["issues", _, "labels"] => "/repos/{owner}/{repo}/issues/{issue_number}/labels",
            ["issues", _, "events"] => "/repos/{owner}/{repo}/issues/{issue_number}/events",
            ["issues", _, "timeline"] => "/repos/{owner}/{repo}/issues/{issue_number}/timeline",
            ["issues", _] => "/repos/{owner}/{repo}/issues/{issue_number}",
            ["issues", _, "comments"] => "/repos/{owner}/{repo}/issues/{issue_number}/comments",
            ["pulls", _, "reviews"] => "/repos/{owner}/{repo}/pulls/{pull_number}/reviews",
            ["pulls", _, "comments"] => "/repos/{owner}/{repo}/pulls/{pull_number}/comments",
            ["commits", _, "check-runs"] => "/repos/{owner}/{repo}/commits/{ref}/check-runs",
            ["commits", _, "statuses"] => "/repos/{owner}/{repo}/commits/{ref}/statuses",
            ["check-runs", _] => "/repos/{owner}/{repo}/check-runs/{check_run_id}",
            ["releases", "tags", _] => "/repos/{owner}/{repo}/releases/tags/{tag}",
            ["releases", _] => "/repos/{owner}/{repo}/releases/{release_id}",
            ["tarball", _] => "/repos/{owner}/{repo}/tarball/{ref}",
            _ => "/repos/{owner}/{repo}/zipball/{ref}",
        };
        let v = json!({ "method": "GET", "path": path, "status": narrow.status, "body": narrow.value(),
            "location": narrow.header("location") });
        let case = format!("narrow-{}-{}", tail.join("-"), query.replace(['&', '=', ','], "_"));
        std::fs::write(format!("{dir}/{case}.rest.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    }
    (core, meta)
}

fn gql_route(query: &str, variables: Value) -> Route {
    Route::Graphql { query: query.into(), variables: variables.as_object().cloned(), op: None }
}

fn ask(r: &Repo<'_>, query: &str, variables: &Value) -> Value {
    let req = graftyard_api::exec::Request::parse(query, variables.as_object().cloned(), None).unwrap();
    graftyard_api::graphql::query(&req, Some(r))
}

/// A GraphQL query over the narrow answer and over both whole tiers: the same JSON.
fn same_gql(c: &Chain, query: &str, variables: Value) -> (MemStore, MemStore) {
    let h = host();
    let whole_dir = Dir::new(WRITER);
    let whole = ask(&c.repo(0, &h, &whole_dir), query, &variables);
    let v = member(c, gql_route(query, variables.clone()));
    assert!(v.get("whole").is_none(), "{query} is answered narrowly: {v}");
    let (core, meta, picks) = edge_side(&v);
    let dir = Edge { base: Dir::new(WRITER), picks: &picks };
    let r = Repo { host: &h, at: whole_dir.home(), core: &core, meta: &meta, dir: &dir };
    let narrow = ask(&r, query, &variables);
    assert!(!picks.missed(), "{query}: a selection the member did not make");
    assert_eq!(narrow, whole, "{query} {variables}");
    if let Ok(dir) = std::env::var("GRAFTYARD_REPLIES") {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (query, variables.to_string()).hash(&mut h);
        let v = json!({ "query": query, "variables": variables, "reply": narrow, "document": "narrow" });
        std::fs::write(format!("{dir}/narrow-gql-{:016x}.json", h.finish()), serde_json::to_vec_pretty(&v).unwrap())
            .unwrap();
    }
    (core, meta)
}

/// Issue and pull request numbers whose `issue` rows a narrow answer holds.
fn items(meta: &MemStore) -> Vec<u32> {
    meta.prefix("issue", &[])
        .into_iter()
        .filter_map(|(k, _)| match k.first() {
            Some(graftyard_fold::Val::Int(n)) => Some(*n as u32),
            _ => None,
        })
        .collect()
}

/// `GET /issues` over every sort, direction, state, label filter, and page boundary: the bytes of the whole-tier reply,
/// and only the page's items' rows. A page cut before the sort, a label filter applied after paging, a page off by one,
/// or a `Link` header from the page's own length would each differ here: creation, update, and comment orders differ
/// from number order, and the filters drop items between pages.
#[test]
fn rest_issue_lists_are_the_whole_tier_bytes_and_hold_only_their_page() {
    let c = big();
    let (mut cases, mut partial, mut empty) = (0, 0, 0);
    for state in ["", "state=open&", "state=closed&", "state=all&"] {
        for sort in ["", "sort=created&", "sort=updated&", "sort=comments&"] {
            for dir in ["", "direction=asc&"] {
                for labels in ["", "labels=bug&", "labels=bug,ui&"] {
                    for page in [
                        "per_page=7",
                        "per_page=7&page=2",
                        "per_page=7&page=4",
                        "per_page=7&page=5",
                        "per_page=7&page=6",
                        "per_page=7&page=7",
                        "per_page=100",
                        "page=9",
                    ] {
                        let q = format!("{state}{sort}{dir}{labels}{page}");
                        let (_, meta) = same_rest(&c, &["issues"], &q);
                        let h = host();
                        let d = Dir::new(WRITER);
                        let whole = rest_get(&c.repo(0, &h, &d), &["issues"], &q, Index(9)).unwrap();
                        let got: Vec<u32> = whole
                            .value()
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|i| i["number"].as_u64().unwrap() as u32)
                            .collect();
                        let (want, more) = rest_oracle(&c, &q);
                        assert_eq!(got, want, "{q}: GHES's page");
                        let per = if q.contains("per_page=7") { 7 } else { 30 };
                        partial += usize::from(!got.is_empty() && got.len() < per && q.contains("page="));
                        empty += usize::from(got.is_empty());
                        let next = whole.header("link").is_some_and(|l| l.contains("rel=\"next\""));
                        assert_eq!(next, more, "{q}: a next link iff more items follow");
                        let mut sorted = want.clone();
                        sorted.sort_unstable();
                        assert_eq!(items(&meta), sorted, "{q}: the narrow rows hold exactly the page's items");
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 768);
    assert!(partial > 20 && empty > 20, "last partial pages {partial} and empty pages {empty} are both covered");
    // A page of a list of 40 is under 1/4 of the whole tier's issue rows.
    let (_, meta) = same_rest(&c, &["issues"], "per_page=5");
    assert_eq!(items(&meta).len(), 5);
    assert!(!meta.0.contains_key("comment"), "a list reads no comment rows");
}

/// `GET /pulls`'s page by GHES 3.22's documented rules (`ghes-3.22.json`, `pulls/list`), from the rows the test reads
/// itself: pull requests only, in `state`; `head` as `owner:branch` (ignored without the `owner:`), `base` as a branch;
/// sorted by creation, update, or comment count, `desc` by default only for `created`; then the page.
fn pulls_oracle(c: &Chain, q: &str) -> (Vec<u32>, bool) {
    use graftyard_git::tiers::{PullRow, get_rec};
    let m = &c.members[0].meta;
    let pull = |n: u32| -> PullRow { get_rec(m, "pull", &[graftyard_fold::Val::Int(i64::from(n))]).unwrap() };
    let short = |r: &graftyard_git::refs::RefName| r.display().trim_start_matches("refs/heads/").to_owned();
    let head = param(q, "head")
        .and_then(|h| h.replace("%3A", ":").split_once(':').map(|(o, b)| (o.to_lowercase(), b.to_owned())));
    let mut all: Vec<Row> = rows(c)
        .into_iter()
        .filter(|r| r.pull)
        .filter(|r| match param(q, "state") {
            Some("closed") => !r.open,
            Some("all") => true,
            _ => r.open,
        })
        .filter(|r| param(q, "base").is_none_or(|b| short(&pull(r.n).base) == b))
        .filter(|r| head.as_ref().is_none_or(|(o, b)| o == "o" && short(&pull(r.n).head.branch) == *b))
        .collect();
    let sort = param(q, "sort").unwrap_or("created");
    all.sort_by_key(|r| match sort {
        "updated" => (r.updated, r.n),
        "popularity" => (u64::from(r.comments), r.n),
        _ => (r.created, r.n),
    });
    let asc = param(q, "direction").map_or(sort != "created", |d| d == "asc");
    if !asc {
        all.reverse();
    }
    let per = param(q, "per_page").and_then(|v| v.parse().ok()).unwrap_or(30usize).min(100);
    let page = param(q, "page").and_then(|v| v.parse().ok()).unwrap_or(1usize);
    (all.iter().skip((page - 1) * per).take(per).map(|r| r.n).collect(), all.len() > page * per)
}

/// F136, BF-76 r1: `GET /repos/{o}/{r}/pulls` answered 404. Over every state, sort, direction, `head` and `base`
/// filter, and page boundary, it is GHES's page with a next link iff more follow, the narrow read is the whole-tier
/// bytes and holds only the page's items, and each item is the single-pull route's object without the fields only
/// `pull-request` has. Issues never appear, and a sort or direction default taken from `GET /issues` (`desc` for
/// every sort) would differ, since updates and comments run in other orders than creation.
#[test]
fn rest_pull_lists_follow_ghes_rules_and_are_the_whole_tier_bytes() {
    let mut c = big();
    // A pull request on another base, so `base` drops one and keeps the rest.
    c.push("refs/heads/rel", oid(90));
    c.push("refs/heads/b41", oid(141));
    c.now = Timestamp(1_793_200_000_000);
    c.commit(
        WRITER,
        IssueOp::OpenPr {
            head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name("refs/heads/b41") },
            base: name("refs/heads/rel"),
            title: "onto rel".into(),
            body: "r".into(),
            draft: false,
            head_sha: oid(141),
            base_sha: oid(90),
        },
    )
    .unwrap();
    let full_only = [
        "additions",
        "changed_files",
        "comments",
        "commits",
        "deletions",
        "maintainer_can_modify",
        "mergeable",
        "mergeable_state",
        "merged",
        "merged_by",
        "rebaseable",
        "review_comments",
    ];
    let (h, d) = (host(), Dir::new(WRITER));
    let (mut cases, mut nonempty, mut next_pages) = (0, 0, 0);
    for state in ["", "state=open&", "state=closed&", "state=all&"] {
        for sort in ["", "sort=created&", "sort=updated&", "sort=popularity&", "sort=long-running&"] {
            for dir in ["", "direction=asc&", "direction=desc&"] {
                for filter in ["", "base=main&", "base=rel&", "head=o:b4&", "head=O%3Ab41&", "head=b4&", "head=x:b4&"] {
                    for page in ["per_page=4", "per_page=4&page=3", "per_page=4&page=8", "page=2"] {
                        let q = format!("{state}{sort}{dir}{filter}{page}");
                        let (_, meta) = same_rest(&c, &["pulls"], &q);
                        let whole = rest_get(&c.repo(0, &h, &d), &["pulls"], &q, Index(9)).unwrap();
                        assert_eq!(whole.status, 200, "{q}");
                        let list = whole.value().as_array().unwrap().clone();
                        let got: Vec<u32> = list.iter().map(|i| i["number"].as_u64().unwrap() as u32).collect();
                        let (want, more) = pulls_oracle(&c, &q);
                        assert_eq!(got, want, "{q}: GHES's page");
                        let next = whole.header("link").is_some_and(|l| l.contains("rel=\"next\""));
                        assert_eq!(next, more, "{q}: a next link iff more pull requests follow");
                        let mut sorted = want.clone();
                        sorted.sort_unstable();
                        assert_eq!(items(&meta), sorted, "{q}: the narrow rows hold exactly the page's items");
                        for item in &list {
                            let n = item["number"].to_string();
                            let mut single = graftyard_api::rest::get_pull(&c.repo(0, &h, &d), &n).value().clone();
                            full_only
                                .iter()
                                .for_each(|k| assert!(single.as_object_mut().unwrap().remove(*k).is_some()));
                            assert_eq!(item, &single, "{q}: #{n} is the single-pull object without the full fields");
                        }
                        nonempty += usize::from(!got.is_empty());
                        next_pages += usize::from(more);
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 1680);
    assert!(nonempty > 400 && next_pages > 100, "{nonempty} non-empty pages, {next_pages} with a next page");
    // A page's link keeps the filters and moves only the page.
    let r = c.repo(0, &h, &d);
    let link = rest_get(&r, &["pulls"], "state=all&base=main&per_page=4&page=2", Index(9)).unwrap();
    let link = link.header("link").unwrap();
    assert!(link.contains("state=all") && link.contains("base=main") && link.contains("page=3"), "{link}");
    for bad in ["state=merged", "sort=comments", "sort=x"] {
        assert_eq!(rest_get(&r, &["pulls"], bad, Index(9)).unwrap().status, 422, "{bad}");
    }
}

/// Single-object routes read only their object: a pull request's GET holds no other item's rows, nor another pull
/// request's head; its reviews, comments, check runs, statuses, and a release are the whole-tier bytes.
#[test]
fn single_object_routes_read_only_their_object() {
    let c = big();
    let (core, meta) = same_rest(&c, &["pulls", "2"], "");
    assert_eq!(items(&meta), [2], "GET /pulls/2 holds no other item");
    let heads: Vec<_> = core.prefix("pull_head", &[]).into_iter().map(|(k, _)| k).collect();
    assert_eq!(heads.len(), 1, "only #2's head: {heads:?}");
    assert!(core.0.get("ref").is_none_or(|r| r.len() <= 2), "the base's ref, not every branch");
    for missing in [&["pulls", "3"][..], &["pulls", "99"], &["pulls", "x"]] {
        let (_, meta) = same_rest(&c, missing, "");
        assert!(items(&meta).len() <= 1, "{missing:?}");
    }
    let (_, meta) = same_rest(&c, &["issues", "7", "comments"], "");
    assert_eq!(items(&meta), [7]);
    for c_ in meta.prefix("comment", &[]) {
        let row: graftyard_git::tiers::CommentRow = graftyard_git::tiers::get_rec(&meta, "comment", &c_.0).unwrap();
        assert!(matches!(row.on, CommentTarget::Issue(IssueNumber(7))), "another item's comment leaked: {row:?}");
    }
    same_rest(&c, &["issues", "7", "comments"], "per_page=1&page=2");
    // F137: an issue by number, and a retitled, commented pull request's number in its issue form; each holds only
    // its own item.
    let d = Dir::new(WRITER);
    for (n, title, comments, pull) in [("9", "issue 9", 0, false), ("7", "t7", 3, true)] {
        let (_, meta) = same_rest(&c, &["issues", n], "");
        assert_eq!(items(&meta), [n.parse::<u32>().unwrap()]);
        let got = rest_get(&c.repo(0, &host(), &d), &["issues", n], "", Index(9)).unwrap();
        let v = got.value();
        assert_eq!((got.status, v["number"].to_string(), v["title"].as_str()), (200, n.to_owned(), Some(title)));
        assert_eq!((v["comments"].as_u64(), v.get("pull_request").is_some()), (Some(comments), pull), "{v}");
    }
    for missing in ["99", "x"] {
        same_rest(&c, &["issues", missing], "");
        assert_eq!(rest_get(&c.repo(0, &host(), &d), &["issues", missing], "", Index(9)).unwrap().status, 404);
    }
    same_rest(&c, &["pulls", "2", "reviews"], "");
    // Review comments are found by a scan of every comment: the member picks them, and sends only #2's.
    let (_, meta) = same_rest(&c, &["pulls", "2", "comments"], "");
    let bodies: Vec<String> = meta
        .prefix("comment", &[])
        .into_iter()
        .map(|(k, _)| {
            graftyard_git::tiers::get_rec::<graftyard_git::tiers::CommentRow>(&meta, "comment", &k).unwrap().body.into()
        })
        .collect();
    assert_eq!(bodies.len(), 2, "only #2's two review comments: {bodies:?}");
    same_rest(&c, &["pulls", "4", "comments"], "");
    let sha = oid(102).hex();
    let (_, meta) = same_rest(&c, &["commits", &sha, "check-runs"], "");
    assert_eq!(meta.prefix("check_run", &[]).len(), 2, "only the commit's runs");
    same_rest(&c, &["commits", &sha, "check-runs"], "per_page=1&page=2");
    same_rest(&c, &["commits", &sha, "statuses"], "per_page=1");
    let (_, meta) = same_rest(&c, &["commits", &sha, "statuses"], "");
    assert_eq!(meta.prefix("status", &[]).len(), 2, "only the commit's statuses, not the next commit's");
    // A check run by id is found by a scan: the member picks it, and sends only it.
    let (core, meta) = same_rest(&c, &["check-runs", "52"], "");
    assert_eq!(meta.prefix("check_run", &[]).len(), 1);
    // Every narrow answer carries the read gate's rows, so the edge's `authorize_read` decides as on both tiers.
    assert_eq!(TierRows::access_rows(&core), TierRows::access_rows(&c.members[0].core));
    same_rest(&c, &["check-runs", "999"], "");
    same_rest(&c, &[], "");
    same_rest(&c, &["tarball", "main"], "");
    same_rest(&c, &["releases", "tags", "v1"], "");
    same_rest(&c, &["releases", "1"], "");
    // F275: a ref read takes its own `ref` row, not the 27 branches' or both tiers; a missing ref is the same 404.
    let (core, meta) = same_rest(&c, &["git", "ref", "heads", "b4"], "");
    assert_eq!(core.prefix("ref", &[]).len(), 1, "only refs/heads/b4");
    assert!(meta.prefix("issue", &[]).is_empty(), "no item rows");
    same_rest(&c, &["git", "ref", "heads", "nope"], "");
    same_rest(&c, &["git", "matching-refs", "heads", "b1"], "");
    same_rest(&c, &["git", "matching-refs", "tags"], "");
}

/// F137's issue reads, from the fold: an item's labels, its events and timeline, the repository's events, and its
/// conversation comments by id and in one list. Each is the whole-tier bytes over the narrow rows. The timeline orders
/// by time, not id: #7's review is submitted before its comments though its id is a Core id. The comment list's `since`
/// and `sort=updated` see an edited comment's new time, and a review comment is in neither the list nor `comments/{id}`.
#[test]
fn issue_reads_serve_what_the_fold_records() {
    let mut c = big();
    let (h, d) = (host(), Dir::new(WRITER));
    c.now = Timestamp(1_793_050_000_000);
    let commit = oid(107);
    c.commit(
        OWNER,
        IssueOp::Review {
            n: IssueNumber(7),
            state: graftyard_git::issues::ReviewState::Approved,
            commit,
            body: "ok".into(),
        },
    )
    .unwrap();
    c.now = Timestamp(1_793_300_000_000);
    let comment = |c: &mut Chain, n: u32| match c
        .commit(
            READER,
            IssueOp::Comment { on: CommentTarget::Issue(IssueNumber(n)), body: "late".into(), reply_to: None },
        )
        .unwrap()
    {
        IssueOut::Id(id) => id.0,
        o => panic!("{o:?}"),
    };
    let late = comment(&mut c, 7);
    // #33's first comment, edited last: oldest by creation, newest by update.
    let first33 = c.repo(0, &h, &d).comments_of(IssueNumber(33))[0].0;
    c.now = Timestamp(1_793_400_000_000);
    c.commit(READER, IssueOp::EditComment { id: first33, body: "edited".into() }).unwrap();
    // #10 merged after #8 and #26.
    c.now = Timestamp(1_793_500_000_000);
    let main = c.repo(0, &h, &d).ref_value(&name("refs/heads/main"));
    let ev = graftyard_git::repo::RepoEvent::Merged {
        n: IssueNumber(10),
        base: graftyard_git::refs::RefUpdate { name: name("refs/heads/main"), expect: main, new: Some(oid(202)) },
        head: oid(110),
        method: graftyard_git::issues::MergeMethod::Merge,
        also: Vec::new(),
        pack: None,
        verified: graftyard_git::merge::TreeDiffDigest(graftyard_types::Digest([0; 32])),
        engine: graftyard_git::merge::EngineVersion("t".into()),
        by: graftyard_identity::UserId(AccountId(DbId(WRITER))),
    };
    let tag = graftyard_git::tiers::tier_of(&ev);
    c.entry(graftyard_raft::EntryBody::Events(vec![ev]), tag);
    let r = c.repo(0, &h, &d);
    let get = |tail: &[&str], q: &str| rest_get(&r, tail, q, Index(9)).expect("a served route");
    let events = |v: &Value| -> Vec<String> {
        v.as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap().to_owned()).collect()
    };

    // Labels: #1 has both, paged one at a time with a next link on the first page only.
    let names = |v: &Value| -> Vec<String> {
        v.as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(names(get(&["issues", "1", "labels"], "").value()), ["bug", "ui"]);
    let p1 = get(&["issues", "1", "labels"], "per_page=1");
    assert_eq!(
        (names(p1.value()), p1.header("link").is_some_and(|l| l.contains("rel=\"next\""))),
        (vec!["bug".into()], true)
    );
    let p2 = get(&["issues", "1", "labels"], "per_page=1&page=2");
    assert_eq!(names(p2.value()), ["ui"]);
    assert!(!p2.header("link").is_some_and(|l| l.contains("rel=\"next\"")));
    assert_eq!(get(&["issues", "3", "labels"], "").value(), &json!([]));
    assert_eq!(get(&["issues", "99", "labels"], "").status, 404);

    // Events: only a merge records its actor. #8's is the merger's, with the merge commit; an open or closed item has
    // none; the repository's are newest first, each with its issue.
    let e8 = get(&["issues", "8", "events"], "");
    let e8 = e8.value()[0].clone();
    assert_eq!(
        (e8["event"].as_str(), e8["actor"]["login"].as_str()),
        (Some("merged"), graftyard_api::view::Directory::login(&d, AccountId(DbId(OWNER))).as_deref())
    );
    assert_eq!(e8["commit_id"].as_str(), Some(oid(200).hex().as_str()));
    for n in ["7", "5", "3"] {
        assert_eq!(get(&["issues", n, "events"], "").value(), &json!([]), "#{n}");
    }
    assert_eq!(get(&["issues", "99", "events"], "").status, 404);
    let all = get(&["issues", "events"], "");
    let order: Vec<u64> =
        all.value().as_array().unwrap().iter().map(|e| e["issue"]["number"].as_u64().unwrap()).collect();
    assert_eq!(order, [10, 26, 8], "newest merge first");
    let p = get(&["issues", "events"], "per_page=2&page=2");
    assert_eq!(p.value().as_array().unwrap().len(), 1);
    let id8 = e8["id"].to_string();
    let one = get(&["issues", "events", &id8], "");
    assert_eq!((one.status, one.value()["issue"]["number"].as_u64()), (200, Some(8)));
    let id7 = r.item(IssueNumber(7)).unwrap().row.id.0.to_string();
    for missing in [id7.as_str(), "1", "x"] {
        assert_eq!(get(&["issues", "events", missing], "").status, 404, "{missing}");
    }

    // Timeline: #7's review (submitted first, lower case), its three comments, then the late one; `exclude` drops a
    // kind and its Link keeps it. #8 ends with its merge.
    let t7 = get(&["issues", "7", "timeline"], "");
    assert_eq!(events(t7.value()), ["reviewed", "commented", "commented", "commented", "commented"]);
    assert_eq!(t7.value()[0]["state"].as_str(), Some("approved"));
    assert_eq!(t7.value()[4]["id"].as_i64(), Some(late));
    assert_eq!(t7.value()[1]["actor"], t7.value()[1]["user"]);
    assert_eq!(events(get(&["issues", "7", "timeline"], "exclude=commented").value()), ["reviewed"]);
    let paged = get(&["issues", "7", "timeline"], "exclude=reviewed&per_page=2");
    assert_eq!(events(paged.value()), ["commented", "commented"]);
    let link = paged.header("link").unwrap();
    assert!(link.contains("exclude=reviewed") && link.contains("page=2"), "{link}");
    assert_eq!(events(get(&["issues", "8", "timeline"], "").value()).last().map(String::as_str), Some("merged"));
    assert_eq!(get(&["issues", "99", "timeline"], "").status, 404);

    // The repository's comments, against every conversation comment as each item's own list holds it.
    let mut want: Vec<(u64, u64, i64)> = (1..=40)
        .flat_map(|n| r.comments_of(IssueNumber(n)))
        .map(|(id, row)| (row.created.0, row.updated.0, id.0.0))
        .collect();
    want.sort_by_key(|w| w.2);
    let ids = |v: &Value| -> Vec<i64> { v.as_array().unwrap().iter().map(|x| x["id"].as_i64().unwrap()).collect() };
    let page_of = |mut w: Vec<(u64, u64, i64)>, q: &str| -> (Vec<i64>, bool) {
        let since = param(q, "since").map(|s| graftyard_wire::parse_iso(&s.replace("%3A", ":")).unwrap().0);
        w.retain(|x| since.is_none_or(|s| x.1 >= s));
        match param(q, "sort") {
            Some("created") => w.sort_by_key(|x| (x.0, x.2)),
            Some("updated") => w.sort_by_key(|x| (x.1, x.2)),
            _ => {}
        }
        if param(q, "sort").is_some() && param(q, "direction") != Some("asc") {
            w.reverse();
        }
        let per = param(q, "per_page").and_then(|v| v.parse().ok()).unwrap_or(30usize);
        let page = param(q, "page").and_then(|v| v.parse().ok()).unwrap_or(1usize);
        (w.iter().skip((page - 1) * per).take(per).map(|x| x.2).collect(), w.len() > page * per)
    };
    let mut cases = 0;
    for sort in ["", "sort=created&", "sort=updated&"] {
        for dir in ["", "direction=asc&", "direction=desc&"] {
            for since in ["", "since=2026-10-27T11:20:05Z&", "since=2026-10-29T00%3A00%3A00Z&"] {
                for page in ["per_page=3", "per_page=3&page=4", "per_page=100"] {
                    let q = format!("{sort}{dir}{since}{page}");
                    let (_, meta) = same_rest(&c, &["issues", "comments"], &q);
                    let reply = get(&["issues", "comments"], &q);
                    let (want_ids, more) = page_of(want.clone(), &q);
                    assert_eq!(ids(reply.value()), want_ids, "{q}");
                    let next = reply.header("link").is_some_and(|l| l.contains("rel=\"next\""));
                    assert_eq!(next, more, "{q}: a next link iff more comments follow");
                    if next && !sort.is_empty() {
                        let l = reply.header("link").unwrap();
                        assert!(l.contains(&sort[..sort.len() - 1]), "{q}: {l}");
                    }
                    assert_eq!(meta.prefix("comment", &[]).len(), want_ids.len(), "{q}: only the page's comments");
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 81);
    // The edited comment: last by update, first among #33's by creation, and alone after the edit's time.
    let last = |q: &str| ids(get(&["issues", "comments"], q).value());
    assert_eq!(last("sort=updated&per_page=1"), [first33.0.0]);
    assert_eq!(last("since=2026-10-30T00:00:00Z"), [first33.0.0]);
    assert_eq!(last("sort=created&per_page=1"), [late]);
    for bad in ["sort=comments", "direction=up", "sort=created&direction=x", "since=yesterday"] {
        assert_eq!(get(&["issues", "comments"], bad).status, 422, "{bad}");
    }
    let got = get(&["issues", "comments", &late.to_string()], "");
    assert_eq!((got.status, got.value()["body"].as_str()), (200, Some("late")));
    assert!(got.value()["issue_url"].as_str().unwrap().ends_with("/issues/7"));
    let review_comment = c.members[0]
        .meta
        .prefix("comment", &[])
        .into_iter()
        .find_map(|(k, _)| {
            let row: graftyard_git::tiers::CommentRow =
                graftyard_git::tiers::get_rec(&c.members[0].meta, "comment", &k)?;
            matches!(row.on, CommentTarget::Review { .. }).then(|| k[0].clone())
        })
        .unwrap();
    let graftyard_fold::Val::Int(rc) = review_comment else { panic!() };
    for missing in [rc.to_string(), "999999".into(), "x".into()] {
        assert_eq!(get(&["issues", "comments", &missing], "").status, 404, "{missing}");
    }

    // Every route, narrowly: the whole-tier bytes, and a single read holds only its own item.
    let late_id = late.to_string();
    for (tail, q) in [
        (&["issues", "1", "labels"][..], "per_page=1"),
        (&["issues", "99", "labels"], ""),
        (&["issues", "8", "events"], ""),
        (&["issues", "7", "events"], ""),
        (&["issues", "events"], ""),
        (&["issues", "events"], "per_page=1&page=2"),
        (&["issues", "events", &id8], ""),
        (&["issues", "events", &id7], ""),
        (&["issues", "7", "timeline"], "exclude=reviewed&per_page=2"),
        (&["issues", "8", "timeline"], ""),
        (&["issues", "comments", &late_id], ""),
        (&["issues", "comments", "x"], ""),
        (&["issues", "comments"], "since=yesterday"),
    ] {
        same_rest(&c, tail, q);
    }
    let (_, meta) = same_rest(&c, &["issues", "7", "timeline"], "");
    assert_eq!(items(&meta), [7]);
    let (_, meta) = same_rest(&c, &["issues", "events"], "per_page=1");
    assert_eq!(items(&meta), [10], "the page's merge only");
}

/// GraphQL connections page by `first`/`after` and `last` from the member's selection: every captured gh list and
/// view document, and B0-29's `pullRequests(last: 10)`, at several page sizes and cursors, give the whole-tier reply.
#[test]
fn graphql_connections_are_the_whole_tier_reply() {
    let c = big();
    let b029 = r#"query { repository(owner: "o", name: "r") { pullRequests(last: 10) { nodes { number isDraft mergeable } } } }"#;
    let (_, meta) = same_gql(&c, b029, json!({}));
    assert_eq!(items(&meta).len(), 10, "B0-29's read holds 10 pull requests, not 40");
    // Two connections in one document each get their own selection.
    let both = r#"query { repository(owner: "o", name: "r") { issues(first: 3) { totalCount nodes { number } }
        pullRequests(last: 4, states: [OPEN]) { totalCount pageInfo { hasNextPage endCursor } nodes { number } } } }"#;
    let (_, meta) = same_gql(&c, both, json!({}));
    assert_eq!(items(&meta).len(), 7);
    let list = |f: &str| {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(format!("{GH}/{f}.json")).unwrap()).unwrap();
        (v["query"].as_str().unwrap().to_owned(), v["variables"].clone())
    };
    // An independent page: B0-29's ten newest open-or-not pull requests.
    let h = host();
    let d = Dir::new(WRITER);
    let got = ask(&c.repo(0, &h, &d), b029, &json!({}));
    let nums: Vec<u32> = got["data"]["repository"]["pullRequests"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["number"].as_u64().unwrap() as u32)
        .collect();
    assert_eq!(nums, gql_oracle(&c, true, &[], None, 10).0);
    // Two connections of one kind with different arguments are two selections.
    let two = r#"query { repository(owner: "o", name: "r") { a: pullRequests(first: 2) { nodes { number } }
        b: pullRequests(first: 3, states: [CLOSED]) { totalCount nodes { number } } } }"#;
    same_gql(&c, two, json!({}));
    for f in ["PullRequestList-1", "IssueList-1", "PullRequestList-2", "IssueList-2"] {
        let (q, vars) = list(f);
        let pull = f.starts_with("Pull");
        let root = if pull { "pullRequests" } else { "issues" };
        for (limit, after) in [
            (30, None),
            (5, None),
            (5, Some(30)),
            (5, Some(31)),
            (100, Some(2)),
            (1, Some(40)),
            (30, Some(4)),
            (5, Some(1)),
        ] {
            for (states, want_states) in [
                (json!(["OPEN"]), &["OPEN"][..]),
                (json!(["CLOSED"]), &["CLOSED"][..]),
                (json!(["MERGED"]), &["MERGED"][..]),
                (json!(["CLOSED", "MERGED"]), &["CLOSED", "MERGED"][..]),
                (json!(["OPEN", "MERGED"]), &["OPEN", "MERGED"][..]),
                (json!(["OPEN", "CLOSED", "MERGED"]), &[][..]),
            ] {
                // `IssueState` has no MERGED.
                let states = if pull {
                    states
                } else {
                    json!(["OPEN", "CLOSED"])
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|s| states.as_array().unwrap().contains(s))
                        .cloned()
                        .collect()
                };
                let mut v = vars.clone();
                v["limit"] = json!(limit);
                v["endCursor"] = after.map_or(Value::Null, |a| json!(graftyard_api::wire::cursor(i64::from(a))));
                let mut stated = false;
                for k in ["state", "states"] {
                    if v.get(k).is_some() {
                        v[k] = states.clone();
                        stated = true;
                    }
                }
                let (_, meta) = same_gql(&c, &q, v.clone());
                assert!(items(&meta).len() <= limit, "{f} {v}: no more items than the page");
                let conn = &ask(&c.repo(0, &h, &d), &q, &v)["data"]["repository"][root];
                if !stated || conn.is_null() {
                    continue;
                }
                // An issue has no MERGED state: its filtered list is what the query sends.
                let want_states: Vec<&str> = if pull {
                    want_states.to_vec()
                } else {
                    states.as_array().unwrap().iter().filter_map(Value::as_str).collect()
                };
                let (want, total, more) = gql_oracle(&c, pull, &want_states, after, limit);
                let got: Vec<u32> =
                    conn["nodes"].as_array().unwrap().iter().map(|n| n["number"].as_u64().unwrap() as u32).collect();
                assert_eq!(got, want, "{f} {v}");
                if let Some(t) = conn.get("totalCount") {
                    assert_eq!(t, &json!(total), "{f} {v}: totalCount counts every match");
                }
                if let Some(p) = conn.get("pageInfo") {
                    assert_eq!(p["hasNextPage"], json!(more), "{f} {v}");
                }
            }
        }
    }
    for f in ["PullRequestByNumber-1", "IssueByNumber-1", "PullRequestStatusChecks-1", "RepositoryInfo-1"] {
        let (q, mut v) = list(f);
        for k in ["pr_number", "issue_number", "number"] {
            if v.get(k).is_some() {
                v[k] = json!(2);
            }
        }
        same_gql(&c, &q, v);
    }
}

/// A filter by login (`filterBy`, search's `author:`) selects by the directory, which the member does not hold: those
/// queries, and mutations, are answered `whole`, and the edge reads both tiers as before.
#[test]
fn a_selection_by_login_or_a_mutation_reads_the_whole_tiers() {
    let c = big();
    let (q, mut v) = {
        let d: Value =
            serde_json::from_str(&std::fs::read_to_string(format!("{GH}/IssueList-1.json")).unwrap()).unwrap();
        (d["query"].as_str().unwrap().to_owned(), d["variables"].clone())
    };
    v["author"] = json!("alice");
    assert_eq!(member(&c, gql_route(&q, v)), json!({ "whole": true }));
    let s = r#"query { search(type: ISSUE_ADVANCED, first: 5, query: "repo:o/r type:pr author:bob") { issueCount } }"#;
    assert_eq!(member(&c, gql_route(s, json!({}))), json!({ "whole": true }));
    let m = r#"mutation { closeIssue(input: {issueId: "x"}) { issue { number } } }"#;
    assert_eq!(member(&c, gql_route(m, json!({}))), json!({ "whole": true }));
    assert_eq!(member(&c, rest_route(&["hooks"], "")), json!({ "whole": true }));
    // A search with no login qualifier is narrow, and `last` takes the oldest of the newest-first matches.
    let s = r#"query { search(type: ISSUE_ADVANCED, last: 5, query: "repo:o/r type:pr label:bug") { issueCount nodes { ... on PullRequest { number } } } }"#;
    same_gql(&c, s, json!({}));
    let h = host();
    let d = Dir::new(WRITER);
    let got = ask(&c.repo(0, &h, &d), s, &json!({}));
    let mut all: Vec<u32> =
        rows(&c).into_iter().filter(|r| r.pull && r.labels.contains(&"bug".into())).map(|r| r.n).collect();
    all.sort_unstable_by(|a, b| b.cmp(a));
    let want: Vec<Value> = all[all.len() - 5..].iter().map(|n| json!({ "number": n })).collect();
    assert_eq!(got["data"]["search"]["nodes"], json!(want));
    assert_eq!(got["data"]["search"]["issueCount"], json!(all.len()));
}

/// Stale reads: an answer is the rows at the member's state. After a new issue commits, the next answer lists it,
/// and an edge that renders an older answer's rows with a newer answer's picks would not match either.
#[test]
fn a_narrow_answer_is_the_state_it_was_read_at() {
    let mut c = big();
    let route = || rest_route(&["issues"], "per_page=3");
    let before = member(&c, route());
    c.now = Timestamp(1_793_900_000_000);
    c.commit(
        READER,
        IssueOp::OpenIssue {
            title: "new".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    )
    .unwrap();
    let after = member(&c, route());
    assert_ne!(before, after);
    let (_, meta, picks) = edge_side(&after);
    assert_eq!(
        picks.held.as_ref().unwrap().iter().find(|(k, _)| k.starts_with("issues?")).unwrap().1.items[0],
        vec![graftyard_fold::Val::Int(41)]
    );
    assert!(items(&meta).contains(&41), "the newest issue is on the first page");
    same_rest(&c, &["issues"], "per_page=3");
}

/// The member's answer carries the logins a whole-tier read knew: the accounts the reply renders that the whole tiers
/// name, on the whole-tier read's lowest name shards. The edge reads exactly those, so a reply never names an account
/// a whole-tier reply would render as `ghost`, and never misses one it would name.
#[test]
fn the_logins_are_the_whole_tier_reads_for_the_accounts_the_reply_names() {
    let c = big();
    let v = member(&c, rest_route(&["issues"], "per_page=100"));
    let (_, _, picks) = edge_side(&v);
    let mut got = picks.login_accounts(Some(AccountId(DbId(WRITER))), AccountId(DbId(OWNER))).unwrap();
    got.sort();
    assert_eq!(got, [AccountId(DbId(WRITER)), AccountId(DbId(READER))]);
    // The requested reviewer is asked for but named by no other row: a whole-tier read never fetched its login.
    let q = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) { reviewRequests(first: 5) {
        nodes { requestedReviewer { ... on User { login } } } } } } }"#;
    let (_, _, picks) = edge_side(&member(&c, gql_route(q, json!({}))));
    let got = picks.login_accounts(None, AccountId(DbId(OWNER))).unwrap();
    assert!(!got.contains(&AccountId(DbId(unnamed()))), "{got:?}");
    // A viewer the tiers do not name is read, as a whole-tier read's edge added it.
    let got = picks.login_accounts(Some(AccountId(DbId(unnamed()))), AccountId(DbId(OWNER))).unwrap();
    assert!(got.contains(&AccountId(DbId(unnamed()))), "{got:?}");
    let none = member(&c, rest_route(&["check-runs", "50"], ""));
    let (_, _, picks) = edge_side(&none);
    assert_eq!(
        picks.login_accounts(None, AccountId(DbId(OWNER))).unwrap(),
        Vec::<AccountId>::new(),
        "a check run names no account"
    );
    assert!(
        Picks::of(None).login_accounts(None, AccountId(DbId(OWNER))).is_none(),
        "a whole-tier read reads every account"
    );
    let _ = HostedDir::default();
}

/// The trust view (LF-4): an opted-in reply over the narrow rows is the opted-in reply over both whole tiers.
#[test]
fn the_trust_view_over_narrow_rows_is_the_whole_tier_view() {
    let c = big();
    let h = host();
    let agent = Some(graftyard_api::trust::AGENT_MEDIA_TYPE);
    for (tail, path) in [
        (vec!["issues"], "/repos/o/r/issues"),
        (vec!["pulls", "2"], "/repos/o/r/pulls/2"),
        (vec!["issues", "7", "comments"], "/repos/o/r/issues/7/comments"),
        (vec!["pulls", "2", "comments"], "/repos/o/r/pulls/2/comments"),
    ] {
        let d = Dir::new(WRITER);
        let whole_r = c.repo(0, &h, &d);
        let whole =
            graftyard_api::trust::layer(agent, path, &whole_r, rest_get(&whole_r, &tail, "", Index(9)).unwrap());
        let route = Route::Rest {
            tail: tail.iter().map(|s| (*s).to_owned()).collect(),
            query: "".into(),
            path: path.into(),
            agent: true,
        };
        let (core, meta, picks) = edge_side(&member(&c, route));
        let dir = Edge { base: Dir::new(WRITER), picks: &picks };
        let r = Repo { host: &h, at: d.home(), core: &core, meta: &meta, dir: &dir };
        let narrow = graftyard_api::trust::layer(agent, path, &r, rest_get(&r, &tail, "", Index(9)).unwrap());
        assert_eq!(wire(&narrow), wire(&whole), "{path}");
        assert!(narrow.value().to_string().contains("graftyard_trust"), "{path}");
    }
    let dw = Dir::new(WRITER);
    let r = c.repo(0, &h, &dw);
    let pull = graftyard_api::trust::layer(
        agent,
        "/repos/o/r/pulls/2",
        &r,
        rest_get(&r, &["pulls", "2"], "", Index(9)).unwrap(),
    );
    assert_eq!(pull.value()["graftyard_trust"]["author"]["is_agent"], json!(true), "#2 is an agent's pull request");
}

/// An edge whose render asks for a selection the member did not make (a member of an older release) knows it, so it
/// reads both whole tiers instead of rendering from the rows it holds.
#[test]
fn a_selection_the_member_did_not_make_is_known() {
    let c = big();
    let (core, meta, mut picks) = edge_side(&member(&c, rest_route(&["issues"], "per_page=3")));
    picks.held.as_mut().unwrap().retain(|(k, _)| !k.starts_with("issues?"));
    let h = host();
    let d = Dir::new(WRITER);
    let dir = Edge { base: Dir::new(WRITER), picks: &picks };
    let r = Repo { host: &h, at: d.home(), core: &core, meta: &meta, dir: &dir };
    rest_get(&r, &["issues"], "per_page=3", Index(9));
    assert!(picks.missed());
}

/// Counts what a member's narrow build reads: storage statements (a `get`, or a `scan` of up to its limit, as
/// `TierSql` runs each as one SQLite query) and the rows they return.
struct Counted<'a> {
    inner: &'a dyn Read,
    reads: &'a std::cell::Cell<(usize, usize)>,
}

impl Read for Counted<'_> {
    fn get(&self, table: &str, key: &[graftyard_fold::Val]) -> Option<Vec<graftyard_fold::Val>> {
        let v = self.inner.get(table, key);
        let (s, r) = self.reads.get();
        self.reads.set((s + 1, r + usize::from(v.is_some())));
        v
    }
    fn scan(
        &self,
        table: &str,
        from: &[graftyard_fold::Val],
        limit: usize,
    ) -> Vec<(graftyard_fold::Key, Vec<graftyard_fold::Val>)> {
        let v = self.inner.scan(table, from, limit);
        let (s, r) = self.reads.get();
        self.reads.set((s + 1, r + v.len()));
        v
    }
}

/// A repository with `n` open pull requests and an issue, each pull request with one comment, as B0-29's is.
fn wide(n: u32) -> Chain {
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    for i in 1..=n {
        let branch = format!("refs/heads/b{i}");
        c.push(&branch, oid((i % 200) as u8 + 2));
        let author = if i % 2 == 0 { READER } else { WRITER };
        c.commit(
            author,
            IssueOp::OpenPr {
                head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name(&branch) },
                base: name("refs/heads/main"),
                title: format!("pr {i}").into(),
                body: "p".into(),
                draft: false,
                head_sha: oid((i % 200) as u8 + 2),
                base_sha: oid(1),
            },
        )
        .unwrap();
        c.commit(
            READER,
            IssueOp::Comment { on: CommentTarget::Issue(IssueNumber(i)), body: "c".into(), reply_to: None },
        )
        .unwrap();
    }
    c
}

/// What one narrow build reads, (statements, rows), for the reply and for `named` apart.
fn build_reads(c: &Chain, route: Route) -> ((usize, usize), (usize, usize)) {
    let m = &c.members[0];
    let (reply, named) = (std::cell::Cell::new((0, 0)), std::cell::Cell::new((0, 0)));
    let (core, meta) = (Counted { inner: &m.core, reads: &reply }, Counted { inner: &m.meta, reads: &reply });
    let (nc, nm) = (Counted { inner: &m.core, reads: &named }, Counted { inner: &m.meta, reads: &named });
    let names = || graftyard_api::hosted::accounts(&nc, &nm);
    let spec = Spec { at: Dir::new(WRITER).home(), route };
    let v = answer(&core, Some(&meta), 9, &serde_json::to_value(spec).unwrap(), &names);
    assert!(v.get("whole").is_none() && v.get("error").is_none(), "answered narrowly: {v}");
    (reply.get(), named.get())
}

/// A 30-item page of a 500-pull-request repository reads the order index and the page's items, not every item: at
/// most 200 storage statements and 900 rows for the reply, where loading every item before paging took 1,556 to
/// 1,655 statements and 2,093 to 2,348 rows. A REST list sorts by the `issue` row's keys, so it reads the `issue`
/// table in two scans plus the page, not `issue`, `pull`, and `pull_head` of every item.
#[test]
fn a_page_of_a_wide_repository_reads_its_page_not_every_item() {
    let c = wide(500);
    let rest = |q: &str| Route::Rest {
        tail: vec!["issues".into()],
        query: q.into(),
        path: "/repos/o/r/issues".into(),
        agent: false,
    };
    let gql = |q: &str| gql_route(q, json!({}));
    let cases = [
        ("issues?per_page=30", rest("per_page=30")),
        ("issues?sort=updated&page=9", rest("sort=updated&direction=asc&per_page=30&page=9")),
        (
            "pullRequests(first: 30, OPEN)",
            gql(
                r#"query { repository(owner: "o", name: "r") { pullRequests(first: 30, states: [OPEN]) { totalCount nodes { number title } } } }"#,
            ),
        ),
        (
            "pullRequests(last: 10)",
            gql(
                r#"query { repository(owner: "o", name: "r") { pullRequests(last: 10) { nodes { number isDraft mergeable } } } }"#,
            ),
        ),
    ];
    for (what, route) in cases {
        let ((stmts, rows), _) = build_reads(&c, route);
        assert!(stmts <= 200, "{what}: {stmts} storage statements for a 30-item page");
        assert!(rows <= 900, "{what}: {rows} rows for a 30-item page");
    }
}

/// `named` from the tiers' derived index (`hosted::NamedIndex`), as a member keeps it: built from the rows once, then
/// moved by every row `apply` writes.
fn indexed(core: &MemStore, meta: &MemStore, at: Index) -> std::collections::BTreeSet<AccountId> {
    use graftyard_api::hosted::NamedIndex;
    use graftyard_types::Tier;
    let (c, m) = (NamedIndex::build(core, Tier::Core, at), NamedIndex::build(meta, Tier::Metadata, at));
    c.accounts().chain(m.accounts()).collect()
}

/// A member keeps each tier's `NamedIndex` through `Store::wrote` and `Store::applied`: a store that does what
/// `TierSql` does for them.
#[derive(Clone, Debug, Default)]
struct Kept {
    rows: MemStore,
    named: graftyard_api::hosted::NamedIndex,
}

impl graftyard_fold::Store for Kept {
    fn get(&self, t: &str, k: &[graftyard_fold::Val]) -> Option<graftyard_fold::Stored> {
        graftyard_fold::Store::get(&self.rows, t, k)
    }
    fn put(&mut self, t: &str, k: graftyard_fold::Key, r: graftyard_fold::Stored) {
        self.rows.put(t, k, r)
    }
    fn delete(&mut self, t: &str, k: &[graftyard_fold::Val]) {
        self.rows.delete(t, k)
    }
    fn scan(&self, t: &str, f: &[graftyard_fold::Val], l: usize) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        graftyard_fold::Store::scan(&self.rows, t, f, l)
    }
    fn wrote(
        &mut self,
        t: &str,
        k: &[graftyard_fold::Val],
        o: Option<&graftyard_fold::Stored>,
        n: Option<&graftyard_fold::Stored>,
    ) {
        self.named.wrote(t, k, o, n)
    }
    fn applied(&mut self, i: Index) {
        self.named.applied(i)
    }
}

/// The accounts every naming row of `big()` names, written out by hand: authors, the assignee, the reviewer a review
/// request names (not a naming row), status creators, and the merger.
#[test]
fn named_is_every_account_the_tiers_name_and_the_kept_index_follows_apply() {
    use graftyard_types::Tier;
    let c = big();
    let m = &c.members[0];
    let at = Index(c.log_len);
    let whole = graftyard_api::hosted::accounts(&m.core, &m.meta);
    // Authors are WRITER and READER, comments READER, statuses WRITER, the merges OWNER; the review request's
    // account is named by no naming row.
    let want: std::collections::BTreeSet<AccountId> = [OWNER, WRITER, READER].map(|a| AccountId(DbId(a))).into();
    assert_eq!(whole, want);
    assert!(!whole.contains(&AccountId(DbId(unnamed()))));
    assert_eq!(indexed(&m.core, &m.meta, at), whole);
    // Kept through apply from the empty tiers: after every entry it equals the scan of the tiers at that entry.
    let (mut core, mut meta) = (Kept::default(), Kept::default());
    core.named = graftyard_api::hosted::NamedIndex::build(&core.rows, Tier::Core, Index(0));
    meta.named = graftyard_api::hosted::NamedIndex::build(&meta.rows, Tier::Metadata, Index(0));
    let t = tiers();
    let mut seen = std::collections::BTreeSet::new();
    for e in &c.log {
        graftyard_fold::apply(&t, &mut core, Tier::Core, e).unwrap();
        graftyard_fold::apply(&t, &mut meta, Tier::Metadata, e).unwrap();
        assert!(core.named.current(e.index) && meta.named.current(e.index), "kept through entry {:?}", e.index);
        let kept: std::collections::BTreeSet<AccountId> = core.named.accounts().chain(meta.named.accounts()).collect();
        assert_eq!(kept, graftyard_api::hosted::accounts(&core.rows, &meta.rows), "at entry {:?}", e.index);
        seen.extend(kept);
    }
    assert_eq!(seen, want);
    // A tier changed other than by apply (an install swaps the tables) stands at another index: not current.
    let mut later = meta.named.clone();
    later.applied(Index(at.0 + 5));
    assert!(!later.current(at) && !later.current(Index(at.0 + 5)), "an index skipped over is not current");
}

/// The last row naming an account takes it out of `named`, and a row naming it again brings it back: WRITER is
/// named only by its comment here.
#[test]
fn an_account_leaves_named_when_its_last_row_goes() {
    use graftyard_types::Tier;
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    let open =
        IssueOp::OpenIssue { title: "t".into(), body: "b".into(), labels: SmallVec::new(), assignees: SmallVec::new() };
    c.commit(READER, open).unwrap();
    let mut meta = Kept { rows: c.members[0].meta.clone(), ..Kept::default() };
    meta.named = graftyard_api::hosted::NamedIndex::build(&meta.rows, Tier::Metadata, Index(c.log_len));
    let applied = |c: &Chain, meta: &mut Kept| {
        let e = c.log.last().unwrap().clone();
        graftyard_fold::apply(&tiers(), meta, Tier::Metadata, &e).unwrap();
        assert!(meta.named.current(e.index));
        let kept: std::collections::BTreeSet<AccountId> = meta.named.accounts().collect();
        assert_eq!(kept, graftyard_api::hosted::accounts(&MemStore::default(), &c.members[0].meta));
        kept.contains(&AccountId(DbId(WRITER)))
    };
    let on = CommentTarget::Issue(IssueNumber(1));
    let id = match c.commit(WRITER, IssueOp::Comment { on: on.clone(), body: "x".into(), reply_to: None }).unwrap() {
        IssueOut::Id(id) => graftyard_git::issues::CommentId(id),
        o => panic!("{o:?}"),
    };
    assert!(applied(&c, &mut meta), "the comment names its author");
    let second = match c.commit(WRITER, IssueOp::Comment { on, body: "y".into(), reply_to: None }).unwrap() {
        IssueOut::Id(id) => graftyard_git::issues::CommentId(id),
        o => panic!("{o:?}"),
    };
    assert!(applied(&c, &mut meta));
    c.commit(WRITER, IssueOp::DeleteComment { id }).unwrap();
    assert!(applied(&c, &mut meta), "a second comment still names the author");
    c.commit(WRITER, IssueOp::DeleteComment { id: second }).unwrap();
    assert!(!applied(&c, &mut meta), "the author left with their last comment");
}

/// A member restored from a snapshot taken before the index existed holds only the snapshot's rows and builds the
/// index from them: its `named`, and the narrow answer's login picks, equal a member's that applied the log.
#[test]
fn a_member_restored_from_an_older_snapshot_answers_the_same_named() {
    use graftyard_fold::SnapshotJob;
    use graftyard_types::{ChainId, ReleaseId, Tier};
    let c = big();
    let m = &c.members[0];
    let at = Index(c.log_len);
    let schema = |t| <graftyard_git::tiers::RepoTiers as graftyard_fold::Tiered>::schema(t);
    let fmt = graftyard_raft::Format { family: 0x20, version: 3 };
    let mut restored = [MemStore::default(), MemStore::default()];
    for (i, (tier, src)) in [(Tier::Core, &m.core), (Tier::Metadata, &m.meta)].into_iter().enumerate() {
        let mut live = src.clone();
        let mut job =
            SnapshotJob::begin(&mut live, schema(tier), ChainId::Repo(REPO), ReleaseId([1; 32]), fmt).unwrap();
        let mut frames = Vec::new();
        while let Some(f) = job.next(&live, 64) {
            frames.push(f);
        }
        graftyard_fold::restore(&mut restored[i], &schema(tier), &frames, (ChainId::Repo(REPO), at)).unwrap();
        assert_eq!(graftyard_fold::fold_digest(&restored[i], tier), graftyard_fold::fold_digest(src, tier));
        assert!(graftyard_fold::Store::get(&restored[i], "named", &[]).is_none(), "no stored index rides the snapshot");
    }
    let [core, meta] = &restored;
    assert_eq!(indexed(core, meta, at), indexed(&m.core, &m.meta, at));
    assert_eq!(indexed(core, meta, at), graftyard_api::hosted::accounts(&m.core, &m.meta));
    for route in [rest_route(&["issues"], "per_page=5"), rest_route(&["pulls", "2"], "")] {
        let ask = |core: &MemStore, meta: &MemStore| {
            let named = || indexed(core, meta, at);
            let spec = Spec { at: Dir::new(WRITER).home(), route: route.clone() };
            answer(core, Some(meta), 9, &serde_json::to_value(spec).unwrap(), &named)
        };
        assert_eq!(ask(core, meta), ask(&m.core, &m.meta), "the restored member's narrow answer");
    }
}

/// `named` from the kept index reads no row: a narrow build of `pulls/{n}` at 500 PRs reads its object only, where
/// the scan read every issue, comment, and pull request head (over 1,500 rows; 1,512 point reads on main).
#[test]
fn named_from_the_kept_index_reads_no_row() {
    use graftyard_types::Tier;
    let c = wide(500);
    let m = &c.members[0];
    let at = Index(c.log_len);
    let (ci, mi) = (
        graftyard_api::hosted::NamedIndex::build(&m.core, Tier::Core, at),
        graftyard_api::hosted::NamedIndex::build(&m.meta, Tier::Metadata, at),
    );
    let reads = std::cell::Cell::new((0, 0));
    let (core, meta) = (Counted { inner: &m.core, reads: &reads }, Counted { inner: &m.meta, reads: &reads });
    let named = || ci.accounts().chain(mi.accounts()).collect();
    let spec = Spec { at: Dir::new(WRITER).home(), route: rest_route(&["pulls", "250"], "") };
    let kept = answer(&core, Some(&meta), 9, &serde_json::to_value(spec.clone()).unwrap(), &named);
    let (stmts, _) = reads.get();
    assert!(stmts <= 40, "pulls/250 with the kept index: {stmts} storage reads");
    let ((_, _), (_, scanned_rows)) = build_reads(&c, spec.route.clone());
    assert!(scanned_rows >= 1_500, "the scan this replaces read {scanned_rows} rows");
    let scanned = || graftyard_api::hosted::accounts(&m.core, &m.meta);
    assert_eq!(kept, answer(&m.core, Some(&m.meta), 9, &serde_json::to_value(spec).unwrap(), &scanned));
}

// ---- F107: a write's plan over the rows it read ----

/// What the member answers for a write over member 0's tiers, with 32.37 as `milestones`.
fn write_member(c: &Chain, write: graftyard_api::narrow::Write, milestones: bool) -> Value {
    let m = &c.members[0];
    let spec = graftyard_api::narrow::WriteSpec { at: Dir::new(WRITER).home(), milestones, write };
    let named = || graftyard_api::hosted::accounts(&m.core, &m.meta);
    graftyard_api::narrow::write_answer(&m.core, Some(&m.meta), 9, &serde_json::to_value(spec).unwrap(), &named)
}

fn rest_write(method: &str, tail: &str, body: Value) -> graftyard_api::narrow::Write {
    graftyard_api::narrow::Write::Rest {
        method: method.into(),
        tail: tail.split('/').map(str::to_owned).collect(),
        body,
    }
}

/// What a plan gave, as bytes: the command's JSON, or the refusal on the wire.
fn planned(p: &graftyard_api::narrow::Planned) -> String {
    match p {
        Ok(op) => format!("{op:?}"),
        Err(r) => String::from_utf8_lossy(&wire(r)).into_owned(),
    }
}

/// The plan of `write` over both whole tiers and over the member's answer: the same command or refusal, the same
/// `lease::marks` and review `AgentMeta`, and only the rows the plan read. Returns the answer's metadata rows.
fn same_write(c: &Chain, write: graftyard_api::narrow::Write, milestones: bool) -> MemStore {
    use graftyard_api::narrow::{Write, rest_write_plan};
    let h = host();
    struct Flag<'a>(&'a dyn graftyard_api::view::Directory, bool);
    let plan = |r: &Repo<'_>| -> graftyard_api::narrow::Planned {
        match &write {
            Write::Rest { method, tail, body } => {
                let tail: Vec<&str> = tail.iter().map(String::as_str).collect();
                rest_write_plan(r, method, &tail, body).expect("a served write")
            }
            Write::Mutation { query, variables, op } => {
                let req = graftyard_api::exec::Request::parse(query, variables.clone(), op.clone()).unwrap();
                match graftyard_api::graphql::plan(&req, r) {
                    Ok(p) => match p.plan {
                        graftyard_api::graphql::Plan::Issue(op) => Ok(*op),
                        other => Err(graftyard_wire::Reply::json(200, json!(format!("{other:?}")))),
                    },
                    Err(e) => Err(graftyard_wire::Reply::json(200, e)),
                }
            }
        }
    };
    let side = |op: &graftyard_api::narrow::Planned, core: &dyn graftyard_fold::Read| match op {
        Ok(op) => (
            graftyard_git::lease::marks(op, core),
            match op {
                IssueOp::Review { n, .. } => graftyard_git::tiers::agent_meta(core, *n).is_some(),
                _ => false,
            },
        ),
        Err(_) => (false, false),
    };
    let base = Dir::new(WRITER);
    let whole_dir = Flag(&base, milestones);
    let whole_r = Repo { dir: &whole_dir, ..c.repo(0, &h, &base) };
    let whole = plan(&whole_r);
    let v = write_member(c, write.clone(), milestones);
    assert!(v.get("whole").is_none() && v.get("error").is_none(), "{write:?} is answered narrowly: {v}");
    let (core, meta, picks) = edge_side(&v);
    let edge = Edge { base: Dir::new(WRITER), picks: &picks };
    let dir = Flag(&edge, milestones);
    let r = Repo { host: &h, at: Dir::new(WRITER).home(), core: &core, meta: &meta, dir: &dir };
    let narrow = plan(&r);
    assert_eq!(planned(&narrow), planned(&whole), "{write:?}: the plan over the narrow rows differs");
    assert_eq!(side(&narrow, &core), side(&whole, &c.members[0].core), "{write:?}: lease marks or AgentMeta differ");
    // The reply renders on the leader with the logins a whole-tier read knew: every account the tiers name.
    let mut got = picks.login_accounts(None, AccountId(DbId(OWNER))).unwrap();
    got.sort();
    let mut want: Vec<AccountId> = graftyard_api::hosted::accounts(&c.members[0].core, &c.members[0].meta)
        .into_iter()
        .filter(|a| *a != AccountId(DbId(OWNER)))
        .collect();
    want.sort();
    assert_eq!(got, want, "{write:?}: the logins differ from a whole-tier read's");
    return meta;

    impl graftyard_api::view::Directory for Flag<'_> {
        fn login(&self, id: AccountId) -> Option<String> {
            self.0.login(id)
        }
        fn name(&self, id: AccountId) -> Option<String> {
            self.0.name(id)
        }
        fn is_org(&self, id: AccountId) -> bool {
            self.0.is_org(id)
        }
        fn by_login(&self, l: &str) -> Option<AccountId> {
            self.0.by_login(l)
        }
        fn permission(&self, id: AccountId) -> Option<graftyard_identity::RepoPermission> {
            self.0.permission(id)
        }
        fn repo(&self, id: graftyard_types::RepoId) -> Option<graftyard_api::view::RepoRef> {
            self.0.repo(id)
        }
        fn ref_of(
            &self,
            r: graftyard_types::RepoId,
            n: &graftyard_git::refs::RefName,
        ) -> Option<graftyard_git::refs::ObjectId> {
            self.0.ref_of(r, n)
        }
        fn team(&self, id: DbId) -> Option<(String, String, String)> {
            self.0.team(id)
        }
        fn viewer(&self) -> Option<AccountId> {
            self.0.viewer()
        }
        fn compare(
            &self,
            a: graftyard_git::refs::ObjectId,
            b: graftyard_git::refs::ObjectId,
        ) -> graftyard_api::view::Compare {
            self.0.compare(a, b)
        }
        fn milestones(&self) -> bool {
            self.1
        }
        fn pick(&self, key: &str, select: &mut dyn FnMut() -> graftyard_api::view::Pick) -> graftyard_api::view::Pick {
            self.0.pick(key, select)
        }
    }
}

/// `big()` with what the writes below plan over: a milestone, a tag, and a draft whose body declares a plan block,
/// whose lease makes `lease::marks` true for an edit of that body only.
fn write_world() -> Chain {
    let mut c = big();
    c.commit(
        WRITER,
        IssueOp::DefineMilestone { n: None, title: "m1".into(), description: None, open: true, due_on: None },
    )
    .unwrap();
    c.push("refs/tags/v1", oid(9));
    c.push("refs/heads/plan", oid(77));
    let body = "Plan\n\n```graftyard-plan\npaths: pkg/**\n```\n";
    let main = c.repo(0, &host(), &Dir::new(WRITER)).ref_value(&name("refs/heads/main")).unwrap();
    let n = match c
        .commit_all(vec![(
            WRITER,
            IssueOp::OpenPr {
                head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name("refs/heads/plan") },
                base: name("refs/heads/main"),
                title: "plan".into(),
                body: body.into(),
                draft: true,
                head_sha: oid(77),
                base_sha: main,
            },
        )])
        .pop()
        .unwrap()
        .unwrap()
    {
        IssueOut::Number(n) => n,
        o => panic!("{o:?}"),
    };
    assert_eq!(n, IssueNumber(41));
    // The draft's plan lease, as the leader's entry for a 32.14 open records it.
    let lease = graftyard_git::lease::Lease {
        id: graftyard_git::lease::LeaseId(graftyard_types::Ulid(5)),
        holder: graftyard_git::lease::LeaseHolder {
            actor: graftyard_git::lease::ActorId::User(graftyard_identity::UserId(AccountId(DbId(WRITER)))),
            app: None,
            session: None,
        },
        scope: graftyard_git::lease::LeaseScope {
            paths: smallvec![graftyard_identity::glob::PathGlob::parse("pkg/**").unwrap()],
            refs: SmallVec::new(),
        },
        mode: graftyard_git::lease::LeaseMode::Shared,
        intent: "".into(),
        granted: c.now,
        expires: Timestamp(c.now.0 + 3_600_000),
    };
    let ev = graftyard_git::repo::RepoEvent::LeaseAcquire { lease, plan: Some(n) };
    let tag = graftyard_git::tiers::tier_of(&ev);
    c.entry(graftyard_raft::EntryBody::Events(vec![ev]), tag);
    c
}

/// F107: each REST write BF-62's load sends, and GraphQL's mutations, plan over the rows the member recorded as they
/// plan over both whole tiers: the same command or refusal byte for byte, the same lease marks, and the logins a
/// whole-tier read knew. An asymmetric fixture: 40 items, labels, comments and review comments, so a plan that read
/// the wrong item, missed a label, or took its refusal from a row the member never sent would differ.
#[test]
fn a_write_plans_over_its_rows_as_over_the_whole_tiers() {
    let c = write_world();
    let cases: Vec<(graftyard_api::narrow::Write, bool)> = vec![
        (rest_write("POST", "issues/7/comments", json!({ "body": "hi" })), false),
        (rest_write("POST", "issues/999/comments", json!({ "body": "hi" })), false),
        (rest_write("POST", "issues/7/comments", json!({})), false),
        (rest_write("POST", "issues", json!({ "title": "t", "labels": ["UI", "bug"], "assignees": ["alice"] })), false),
        (rest_write("POST", "issues", json!({ "title": "t", "labels": ["nope"] })), false),
        (rest_write("POST", "issues", json!({ "title": "t", "assignees": ["nobody"] })), false),
        (rest_write("POST", "issues", json!({ "title": "t", "milestone": 1 })), true),
        // With 32.37 the milestone splits off and the labels plan; without it the body is refused before them.
        (rest_write("POST", "issues", json!({ "title": "t", "labels": ["bug"], "milestone": 1 })), true),
        (rest_write("POST", "issues", json!({ "title": "t", "milestone": 9 })), true),
        (rest_write("POST", "issues", json!({ "title": "t", "milestone": 1 })), false),
        (rest_write("POST", "issues/2/labels", json!({ "labels": ["bug"] })), false),
        (rest_write("PUT", "issues/1/labels", json!({ "labels": ["ui"] })), false),
        (rest_write("DELETE", "issues/1/labels", Value::Null), false),
        (rest_write("DELETE", "issues/1/labels/ui", Value::Null), false),
        (rest_write("DELETE", "issues/3/labels/ui", Value::Null), false),
        (rest_write("POST", "issues/2/labels", json!({ "labels": ["nope"] })), false),
        (rest_write("POST", "releases", json!({ "tag_name": "v2", "target_commitish": "main" })), false),
        (rest_write("POST", "releases", json!({ "tag_name": "v1" })), false),
        (rest_write("POST", "releases", json!({ "tag_name": "v3" })), false),
        (rest_write("POST", "releases", json!({ "tag_name": "v3", "target_commitish": "nope" })), false),
        (rest_write("POST", "git/refs", json!({ "ref": "refs/heads/new", "sha": oid(5).hex() })), false),
        (rest_write("POST", "git/refs", json!({ "ref": "refs/heads/main", "sha": oid(5).hex() })), false),
        (rest_write("PATCH", "git/refs/heads/b2", json!({ "sha": oid(5).hex() })), false),
        (rest_write("PATCH", "git/refs/heads/gone", json!({ "sha": oid(5).hex() })), false),
        (rest_write("POST", "pulls", json!({ "title": "p", "head": "b4", "base": "main" })), false),
        (rest_write("POST", "pulls", json!({ "title": "p", "head": "o:gone", "base": "main" })), false),
    ];
    let node = |ty, id: i64| graftyard_wire::NodeId::scoped(ty, REPO, id).encode();
    let (h, d) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &d);
    let id = |n| r.item(IssueNumber(n)).unwrap().row.id.0;
    let (issue15, issue7, pr41) = (id(15), id(7), id(41));
    assert_eq!(r.assignees_of(IssueNumber(15)), [AccountId(DbId(WRITER))], "#15 has an assignee to remove");
    let gql = |q: &str, v: Value| graftyard_api::narrow::Write::Mutation {
        query: q.into(),
        variables: v.as_object().cloned(),
        op: None,
    };
    let mutations = vec![
        gql(
            "mutation($s: ID!) { addComment(input: {subjectId: $s, body: \"x\"}) { clientMutationId } }",
            json!({ "s": node(graftyard_wire::NodeType::PullRequest, issue7) }),
        ),
        gql(
            "mutation($s: ID!) { addComment(input: {subjectId: $s, body: \"x\"}) { clientMutationId } }",
            json!({ "s": node(graftyard_wire::NodeType::Issue, 999_999) }),
        ),
        // An edit of the draft's body, whose plan lease makes `lease::marks` true only over the `lease_plan` row.
        gql(
            "mutation($p: ID!) { updatePullRequest(input: {pullRequestId: $p, body: \"none\"}) { clientMutationId } }",
            json!({ "p": node(graftyard_wire::NodeType::PullRequest, pr41) }),
        ),
        gql(
            "mutation($p: ID!) { addPullRequestReview(input: {pullRequestId: $p, event: APPROVE}) { clientMutationId } }",
            json!({ "p": node(graftyard_wire::NodeType::PullRequest, pr41) }),
        ),
        gql(
            "mutation($p: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $p}) { clientMutationId } }",
            json!({ "p": node(graftyard_wire::NodeType::PullRequest, pr41) }),
        ),
        // The assignees are read only once the login resolved: a member that left it unresolved would send none, and
        // the edge would plan no removal of #5's assignee.
        gql(
            r#"mutation($a: ID!) { replaceActorsForAssignable(input: {assignableId: $a, actorLogins: ["bob"]}) { clientMutationId } }"#,
            json!({ "a": node(graftyard_wire::NodeType::Issue, issue15) }),
        ),
        gql(
            r#"mutation($r: ID!) { createIssue(input: {repositoryId: $r, title: "t"}) { clientMutationId } }"#,
            json!({ "r": graftyard_wire::NodeId::top(graftyard_wire::NodeType::Repository, REPO.0.0).encode() }),
        ),
    ];
    for (w, m) in cases.into_iter().chain(mutations.into_iter().map(|w| (w, false))) {
        same_write(&c, w, m);
    }
    // The body edit marks leases over the whole tiers, so the narrow rows must hold its `lease_plan` row.
    let edit: IssueOp =
        IssueOp::Change { n: IssueNumber(41), change: graftyard_git::issues::IssueChange::Body("none".into()) };
    assert!(graftyard_git::lease::marks(&edit, &c.members[0].core), "the fixture's draft holds a plan lease");
}

/// A write's answer holds only the rows its plan read, not the tiers: a comment on one issue of a repository whose
/// metadata tier is far over `ROWS_BYTES_MAX` answers a few rows, while the whole-tier dump of the same tiers is cut
/// short (F275). And a plan that reads what only the edge's directory holds answers `whole`.
#[test]
fn a_write_answer_is_its_rows_not_the_tiers() {
    use graftyard_api::hosted::{Budget, ROWS_BYTES_MAX, TierRows};
    let mut c = wide(40);
    let text: Box<str> = "x".repeat(1_800).into();
    for i in 0..5_000u32 {
        let on = CommentTarget::Issue(IssueNumber(1 + i % 40));
        c.commit(READER, IssueOp::Comment { on, body: text.clone(), reply_to: None }).unwrap();
    }
    let m = &c.members[0];
    let mut budget = Budget::READ;
    let (_, core_ok) = TierRows::dump(&m.core, &graftyard_git::tiers::CORE, &mut budget);
    let (_, meta_ok) = TierRows::dump(&m.meta, &graftyard_git::tiers::METADATA, &mut budget);
    assert!(core_ok && !meta_ok, "the whole-tier read is cut short at ROWS_BYTES_MAX");
    let v = write_member(&c, rest_write("POST", "issues/7/comments", json!({ "body": "hi" })), false);
    let bytes = serde_json::to_vec(&v).unwrap().len();
    assert!(bytes < ROWS_BYTES_MAX / 100, "a comment's write answer is {bytes} bytes");
    let rows = TierRows::from_value(&v).unwrap();
    let meta = rows.meta.unwrap();
    assert!(
        meta.iter().all(|(t, _, _)| t != "comment"),
        "no comment row: {:?}",
        meta.iter().map(|r| &r.0).collect::<Vec<_>>()
    );
    // A fork's head (`heads_by_owner`) and the owner's `Authz` are the edge's: the member cannot plan them.
    let fork = rest_write("POST", "pulls", json!({ "title": "p", "head": "someone:b1", "base": "main" }));
    assert_eq!(write_member(&c, fork, false), json!({ "whole": true }));
    let merge = graftyard_api::narrow::Write::Mutation {
        query: "mutation($p: ID!) { mergePullRequest(input: {pullRequestId: $p}) { clientMutationId } }".into(),
        variables:
            json!({ "p": graftyard_wire::NodeId::scoped(graftyard_wire::NodeType::PullRequest, REPO, 1).encode() })
                .as_object()
                .cloned(),
        op: None,
    };
    let v = write_member(&c, merge, false);
    assert!(v.get("whole").is_some() || v.get("index").is_some(), "{v}");
    assert_eq!(write_member(&c, rest_write("POST", "hooks", json!({})), false), json!({ "whole": true }));
}

/// A tier whose every read answers at most `NAMING_PAGE` rows and panics past that, as a member's Wasm memory did at
/// ~422 MB when one read held the whole `comment` table (F276, `tests/m7/results/m7-wp4-bf62.md`, "F276's trigger").
struct Paged(MemStore);

impl graftyard_fold::Store for Paged {
    fn get(&self, t: &str, k: &[graftyard_fold::Val]) -> Option<graftyard_fold::Stored> {
        graftyard_fold::Store::get(&self.0, t, k)
    }
    fn put(&mut self, t: &str, k: graftyard_fold::Key, r: graftyard_fold::Stored) {
        self.0.put(t, k, r)
    }
    fn delete(&mut self, t: &str, k: &[graftyard_fold::Val]) {
        self.0.delete(t, k)
    }
    fn scan(&self, t: &str, f: &[graftyard_fold::Val], l: usize) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        let rows = graftyard_fold::Store::scan(&self.0, t, f, l);
        assert!(rows.len() <= graftyard_api::hosted::NAMING_PAGE, "one read of {t} held {} rows", rows.len());
        rows
    }
    fn prefix(&self, t: &str, p: &[graftyard_fold::Val]) -> Vec<(graftyard_fold::Key, graftyard_fold::Stored)> {
        let rows = graftyard_fold::Store::prefix(&self.0, t, p);
        assert!(rows.len() <= graftyard_api::hosted::NAMING_PAGE, "one read of {t} held {} rows", rows.len());
        rows
    }
}

/// The accounts a tier names come from pages of rows, never one read of a whole naming table. 700 comments (well past
/// a page), the last page's last row the only one by OWNER, give the accounts and per-account counts that `apply`
/// keeps row by row (`Kept`, which never reads a table), so no row is lost or counted twice at a page's edge.
#[test]
fn named_accounts_page_through_a_table_larger_than_a_page() {
    use graftyard_types::Tier;
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    let open =
        IssueOp::OpenIssue { title: "t".into(), body: "b".into(), labels: SmallVec::new(), assignees: SmallVec::new() };
    c.commit(READER, open).unwrap();
    let on = CommentTarget::Issue(IssueNumber(1));
    let n = 700;
    assert!(n > 2 * graftyard_api::hosted::NAMING_PAGE);
    for i in 0..n {
        let by = if i == n - 1 {
            OWNER
        } else if i % 2 == 0 {
            READER
        } else {
            WRITER
        };
        c.commit(by, IssueOp::Comment { on: on.clone(), body: format!("c{i}").into(), reply_to: None }).unwrap();
    }
    let at = Index(c.log_len);
    // The expected counts, kept through apply from the empty tiers.
    let (mut core, mut meta) = (Kept::default(), Kept::default());
    core.named = graftyard_api::hosted::NamedIndex::build(&core.rows, Tier::Core, Index(0));
    meta.named = graftyard_api::hosted::NamedIndex::build(&meta.rows, Tier::Metadata, Index(0));
    for e in &c.log {
        graftyard_fold::apply(&tiers(), &mut core, Tier::Core, e).unwrap();
        graftyard_fold::apply(&tiers(), &mut meta, Tier::Metadata, e).unwrap();
    }
    let (pc, pm) = (Paged(core.rows.clone()), Paged(meta.rows.clone()));
    assert_eq!(graftyard_api::hosted::NamedIndex::build(&pc, Tier::Core, at), core.named);
    assert_eq!(graftyard_api::hosted::NamedIndex::build(&pm, Tier::Metadata, at), meta.named, "the same counts");
    let paged = graftyard_api::hosted::accounts(&pc, &pm);
    let kept: std::collections::BTreeSet<AccountId> = core.named.accounts().chain(meta.named.accounts()).collect();
    assert_eq!(paged, kept);
    assert!(paged.contains(&AccountId(DbId(OWNER))), "the last page's only author");
}
