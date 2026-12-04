//! Every GraphQL document gh 2.102.1 sent for `gh pr list/view/create/checks/merge` and `gh issue
//! list/view/create/comment` (`gh/*.json`), run on a repository chain's tiers, plus `GET /commits/{ref}/statuses`.
//!
//! Each reply is written to `$GRAFTYARD_REPLIES` when it is set, and `gh/validate.py` checks every one against the
//! pinned GHES 3.22 SDL and OpenAPI description. The assertions here check behavior the schema cannot: which rows
//! come back, and that a mutation's payload exists only from `&Acked`.

mod common;

use common::*;
use graftyard_api::exec::Request;
use graftyard_api::graphql::{
    Plan, Planned, PlannedMerge, Target, merge_command, merge_request, plan, query, refused, refused_merge, render,
    render_merge, route,
};
use graftyard_api::rest::{
    commit_not_found, get_check_run, get_commit, get_pull, list_check_run_annotations, list_check_runs_for_ref,
    list_commit_statuses, list_issue_comments, list_review_comments, list_reviews,
};
use graftyard_api::view::Repo;
use graftyard_api::wire::Page;
use graftyard_api::wire::{Host, NodeId, NodeType};
use graftyard_fold::store::META;
use graftyard_fold::{MemStore, fold_digest, meta};
use graftyard_git::issue_ops::{IssueErr, IssueOp, IssueOut};
use graftyard_git::issues::{
    AnnotationLevel, AppId, CheckAnnotation, CheckConclusion, CheckOutput, CheckRunId, CheckRunUpdate, CheckStatus,
    CheckSuiteId, CommentTarget, DiffSide, Grouping, IssueNumber, LabelName, LineAnchor, MergeMethod, Protection,
    RepoSettings, RequiredChecks, ReviewState, StatusId, StatusState, StatusUpdate, Url, Visibility,
};
use graftyard_raft::{EntryBody, TierSet};
use graftyard_types::{AccountId, DbId, Tier, Timestamp};
use serde_json::{Map, Value, json};
use smallvec::{SmallVec, smallvec};

const GH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/gh");

struct Doc {
    name: String,
    query: String,
    variables: Option<Map<String, Value>>,
}

fn doc(file: &str) -> Doc {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(format!("{GH}/{file}.json")).unwrap()).unwrap();
    Doc {
        name: file.into(),
        query: v["query"].as_str().unwrap().into(),
        variables: v["variables"].as_object().cloned(),
    }
}

fn every_doc() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(GH)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok()?.strip_suffix(".json").map(str::to_owned))
        .collect();
    v.sort();
    v
}

/// Writes a reply for `gh/validate.py`, after checking that the trust view leaves its bytes alone.
fn keep(case: &str, d: &Doc, vars: &Option<Map<String, Value>>, reply: &Value) {
    let framed = graftyard_api::wire::Reply::json(200, reply.clone());
    same_bytes_without_opt_in(case, graftyard_wire::Surface::Graphql, None, &framed);
    if let Ok(dir) = std::env::var("GRAFTYARD_REPLIES") {
        let v = json!({ "query": d.query, "variables": vars, "reply": reply, "document": d.name });
        std::fs::write(format!("{dir}/{case}.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    }
}

fn keep_rest(case: &str, path: &str, reply: &graftyard_api::wire::Reply) {
    same_bytes_without_opt_in(case, graftyard_wire::Surface::Rest, Some(("GET", path)), reply);
    if let Ok(dir) = std::env::var("GRAFTYARD_REPLIES") {
        let v = json!({ "method": "GET", "path": path, "status": reply.status, "body": reply.value() });
        std::fs::write(format!("{dir}/{case}.rest.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    }
}

/// `keep_rest` for a write route.
fn keep_rest_as(case: &str, method: &str, path: &str, reply: &graftyard_api::wire::Reply) {
    if let Ok(dir) = std::env::var("GRAFTYARD_REPLIES") {
        let v = json!({ "method": method, "path": path, "status": reply.status, "body": reply.value(),
            "location": reply.header("location") });
        std::fs::write(format!("{dir}/{case}.rest.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    }
}

/// The `rel="next"` URL of a reply's `link` header, as `octokit.paginate` follows it.
fn next(r: &graftyard_api::wire::Reply) -> Option<String> {
    r.header("link")?.split(", ").find(|l| l.ends_with("rel=\"next\"")).map(|l| l.split(';').next().unwrap().to_owned())
}

fn settings() -> RepoSettings {
    RepoSettings {
        owner: AccountId(DbId(OWNER)),
        enterprise: None,
        visibility: Visibility::Private,
        default_branch: name("refs/heads/main"),
        archived: false,
        description: Some("a repository".into()),
        homepage: None,
        topics: SmallVec::new(),
        has_issues: true,
        has_wiki: false,
        has_projects: false,
        merge_methods: smallvec![MergeMethod::Merge, MergeMethod::Squash],
        delete_branch_on_merge: false,
        allow_auto_merge: false,
        allow_update_branch: false,
        check_retention_days: 90,
    }
}

fn protect(checks: &[&str]) -> IssueOp {
    IssueOp::SetRule {
        id: None,
        pattern: "main".into(),
        protection: Some(Protection {
            checks: Some(RequiredChecks {
                strict: false,
                checks: checks.iter().map(|c| (Box::from(*c), None)).collect(),
            }),
            reviews: None,
            push: None,
            enforce_admins: false,
            linear_history: false,
            force_pushes: false,
            deletions: false,
            block_creations: false,
            conversation_resolution: true,
            lock_branch: false,
            signatures: false,
            merge_queue: None,
        }),
    }
}

fn run(id: i64, sha: u8, check: &str, conclusion: Option<CheckConclusion>) -> IssueOp {
    IssueOp::RecordCheck(CheckRunUpdate {
        run: CheckRunId(DbId(id)),
        suite: CheckSuiteId(DbId(1)),
        app: AppId(DbId(5)),
        head_sha: oid(sha),
        name: check.into(),
        version: 1,
        status: if conclusion.is_some() { CheckStatus::Completed } else { CheckStatus::InProgress },
        conclusion,
        started: Some(Timestamp(1_700_000_000_000)),
        completed: conclusion.map(|_| Timestamp(1_700_000_060_000)),
        external_id: None,
        details_url: Some(Url(format!("https://ci.example/run/{id}").into())),
        output: None,
    })
}

fn status(id: i64, sha: u8, context: &str, state: StatusState) -> IssueOp {
    IssueOp::RecordStatus(StatusUpdate {
        id: StatusId(DbId(id)),
        sha: oid(sha),
        context: context.into(),
        state,
        target_url: Some(Url("https://jenkins.example/1".into())),
        description: Some("build".into()),
        creator: AccountId(DbId(WRITER)),
    })
}

/// A repository with issue #1 (labelled `bug`, one comment), pull request #2 from `f` with a required `ci` run, a
/// non-required `lint` run, and a `jenkins` status, and a closed issue #3.
fn seeded() -> Chain {
    seeded_on(1)
}

/// `seeded` applied by `members` members.
fn seeded_on(members: usize) -> Chain {
    let mut c = Chain::new(members);
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/f", oid(2));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    c.commit(OWNER, protect(&["ci"])).unwrap();
    let bug = match c
        .commit(
            WRITER,
            IssueOp::DefineLabel {
                id: None,
                name: LabelName("bug".into()),
                color: [0xd7, 0x3a, 0x4a],
                description: None,
            },
        )
        .unwrap()
    {
        IssueOut::Id(id) => graftyard_git::issues::LabelId(id),
        o => panic!("{o:?}"),
    };
    c.commit(
        READER,
        IssueOp::OpenIssue {
            title: "it breaks".into(),
            body: "steps".into(),
            labels: smallvec![bug],
            assignees: smallvec![AccountId(DbId(WRITER))],
        },
    )
    .unwrap();
    c.commit(
        READER,
        IssueOp::Comment { on: CommentTarget::Issue(IssueNumber(1)), body: "me too".into(), reply_to: None },
    )
    .unwrap();
    c.commit(
        WRITER,
        IssueOp::OpenPr {
            head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name("refs/heads/f") },
            base: name("refs/heads/main"),
            title: "fix it".into(),
            body: "fixes #1".into(),
            draft: false,
            head_sha: oid(2),
            base_sha: oid(1),
        },
    )
    .unwrap();
    c.commit(WRITER, run(10, 2, "ci", Some(CheckConclusion::Success))).unwrap();
    c.commit(WRITER, run(11, 2, "lint", Some(CheckConclusion::Failure))).unwrap();
    c.commit(WRITER, status(12, 2, "jenkins", StatusState::Pending)).unwrap();
    c.commit(WRITER, status(13, 2, "jenkins", StatusState::Success)).unwrap();
    c.commit(
        READER,
        IssueOp::OpenIssue {
            title: "old".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    )
    .unwrap();
    c.commit(OWNER, IssueOp::Close { n: IssueNumber(3) }).unwrap();
    c
}

fn host() -> Host {
    Host::new("ghes.example.com", false).unwrap()
}

/// Replaces the capture fixture's node ids (`I_1`, `PR_1`, `R_1`) in `vars` with this repository's, as gh carries
/// the id from its previous reply into the next request, and points a pull request document at #2.
fn with_ids(d: &Doc, r: &Repo<'_>) -> Option<Map<String, Value>> {
    let mut vars = d.variables.clone();
    if let Some(v) = vars.as_mut() {
        if v.contains_key("pr_number") {
            v.insert("pr_number".into(), json!(2));
        }
        if d.name.starts_with("PullRequestProjectItems") {
            v.insert("number".into(), json!(2));
        }
    }
    let issue = r.item(IssueNumber(1)).unwrap().row.id.0;
    let pr = r.item(IssueNumber(2)).unwrap().row.id.0;
    let ids = [
        ("I_1", NodeId::scoped(NodeType::Issue, REPO, issue).encode()),
        ("PR_1", NodeId::scoped(NodeType::PullRequest, REPO, pr).encode()),
        ("R_1", NodeId::top(NodeType::Repository, REPO.0.0).encode()),
    ];
    let s = serde_json::to_string(&vars).unwrap();
    let s = ids.iter().fold(s, |s, (from, to)| s.replace(&format!("\"{from}\""), &format!("\"{to}\"")));
    serde_json::from_str(&s).unwrap()
}

fn ask(r: &Repo<'_>, d: &Doc, vars: Option<Map<String, Value>>) -> Value {
    let req = Request::parse(&d.query, vars.clone(), None).unwrap();
    match route(&req).unwrap() {
        None => query(&req, None),
        Some(t) => {
            match &t {
                Target::Name { owner, name } => assert_eq!((owner.as_str(), name.as_str()), ("o", "r")),
                Target::Id(id) => assert_eq!(*id, REPO.0.0),
            }
            query(&req, Some(r))
        }
    }
}

#[test]
fn every_captured_query_answers_without_errors() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let mut ran = 0;
    for f in every_doc() {
        let d = doc(&f);
        if d.query.trim_start().starts_with("mutation") {
            continue;
        }
        let vars = with_ids(&d, &r);
        let reply = ask(&r, &d, vars.clone());
        assert!(reply.get("errors").is_none(), "{f}: {reply}");
        keep(&f, &d, &vars, &reply);
        ran += 1;
    }
    assert_eq!(
        ran, 32,
        "32 of the 39 captured documents are queries (the 3 `gh release` ones too; tests/blobs.rs runs them on releases)"
    );
}

#[test]
fn lists_hold_exactly_the_rows_the_fold_holds() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let issues = ask(&r, &doc("IssueList-1"), doc("IssueList-1").variables);
    let nodes = &issues["data"]["repository"]["issues"]["nodes"];
    assert_eq!(nodes.as_array().unwrap().len(), 1, "only #1 is an open issue: {issues}");
    assert_eq!((nodes[0]["number"].clone(), nodes[0]["labels"]["nodes"][0]["name"].clone()), (json!(1), json!("bug")));
    assert_eq!(issues["data"]["repository"]["issues"]["totalCount"], 1);
    let mut closed = doc("IssueList-1").variables.unwrap();
    closed.insert("states".into(), json!(["CLOSED"]));
    let issues = ask(&r, &doc("IssueList-1"), Some(closed));
    assert_eq!(issues["data"]["repository"]["issues"]["nodes"][0]["number"], 3);
    // `--author` and `--assignee` filter by login.
    let mut by = doc("IssueList-1").variables.unwrap();
    by.insert("author".into(), json!("alice"));
    let none = ask(&r, &doc("IssueList-1"), Some(by.clone()));
    assert_eq!(none["data"]["repository"]["issues"]["totalCount"], 0, "alice opened no issue");
    by.remove("author");
    by.insert("assignee".into(), json!("alice"));
    assert_eq!(ask(&r, &doc("IssueList-1"), Some(by))["data"]["repository"]["issues"]["totalCount"], 1);
    let prs = ask(&r, &doc("PullRequestList-1"), doc("PullRequestList-1").variables);
    let nodes = &prs["data"]["repository"]["pullRequests"]["nodes"];
    assert_eq!(nodes.as_array().unwrap().len(), 1);
    assert_eq!((nodes[0]["number"].clone(), nodes[0]["headRefName"].clone()), (json!(2), json!("f")));
    let search = ask(&r, &doc("IssueSearch-1"), doc("IssueSearch-1").variables);
    let s = &search["data"]["search"];
    assert_eq!((s["issueCount"].clone(), s["nodes"][0]["number"].clone()), (json!(1), json!(1)));
}

#[test]
fn pr_view_and_issue_view_read_both_tiers() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let v = ask(&r, &doc("PullRequestByNumber-1"), with_ids(&doc("PullRequestByNumber-1"), &r));
    let p = &v["data"]["repository"]["pullRequest"];
    assert_eq!(p["number"], 2, "{v}");
    assert_eq!(p["title"], "fix it");
    assert_eq!(p["state"], "OPEN");
    assert_eq!(p["author"]["login"], "alice");
    assert_eq!(p["baseRefName"], "main");
    let ctx = &p["statusCheckRollup"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"];
    let names: Vec<&str> =
        ctx.as_array().unwrap().iter().map(|n| n["name"].as_str().or(n["context"].as_str()).unwrap()).collect();
    assert_eq!(names, ["ci", "lint", "jenkins"], "one row per run and the latest status per context");
    assert_eq!(ctx[2]["state"], "SUCCESS", "the newer jenkins status wins");
    let i = ask(&r, &doc("IssueByNumber-2"), doc("IssueByNumber-2").variables);
    let i = &i["data"]["repository"]["issue"];
    assert_eq!((i["__typename"].clone(), i["title"].clone()), (json!("Issue"), json!("it breaks")));
    assert_eq!(i["comments"]["nodes"][0]["body"], "me too");
    assert_eq!(i["comments"]["nodes"][0]["author"]["login"], "bob");
    assert_eq!(i["assignees"]["nodes"][0]["login"], "alice");
    let mut missing = doc("IssueByNumber-2").variables.unwrap();
    missing.insert("number".into(), json!(99));
    let gone = ask(&r, &doc("IssueByNumber-2"), Some(missing));
    assert_eq!(gone["errors"][0]["type"], "NOT_FOUND", "{gone}");
}

#[test]
fn pr_checks_marks_only_the_rule_s_checks_required() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let d = doc("PullRequestStatusChecks-1");
    let v = ask(&r, &d, with_ids(&d, &r));
    let nodes = v["data"]["node"]["statusCheckRollup"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"]
        .as_array()
        .unwrap()
        .clone();
    let req: Vec<(String, bool)> = nodes
        .iter()
        .map(|n| (n["name"].as_str().or(n["context"].as_str()).unwrap().into(), n["isRequired"].as_bool().unwrap()))
        .collect();
    assert_eq!(req, [("ci".into(), true), ("lint".into(), false), ("jenkins".into(), false)]);
}

#[test]
fn mutations_commit_then_render_from_acked() {
    let mut c = seeded();
    c.push("refs/heads/g", oid(4));
    let (h, dir) = (host(), Dir::new(WRITER));
    for (f, check) in
        [("IssueCreate-1", "issue"), ("PullRequestCreate-1", "pullRequest"), ("CommentCreate-1", "comment")]
    {
        let d = doc(f);
        let (planned, vars) = {
            let r = c.repo(0, &h, &dir);
            let mut vars = with_ids(&d, &r);
            if f == "PullRequestCreate-1" {
                // gh opens from `g`, since `f` already has an open pull request.
                vars.as_mut().unwrap()["input"]["headRefName"] = json!("g");
            }
            let req = Request::parse(&d.query, vars.clone(), None).unwrap();
            assert_eq!(route(&req).unwrap(), Some(Target::Id(REPO.0.0)));
            (plan(&req, &r).unwrap(), vars)
        };
        let Plan::Issue(op) = planned.plan.clone() else { panic!() };
        let out = c.commit(WRITER, *op).unwrap();
        let acked = ack(out);
        let r = c.repo(0, &h, &dir);
        let req = Request::parse(&d.query, vars.clone(), None).unwrap();
        let reply = render(&req, &planned, &acked, &r);
        assert!(reply.get("errors").is_none(), "{f}: {reply}");
        keep(f, &d, &vars, &reply);
        let url = match check {
            "issue" => reply["data"]["createIssue"]["issue"]["url"].clone(),
            "pullRequest" => reply["data"]["createPullRequest"]["pullRequest"]["url"].clone(),
            _ => reply["data"]["addComment"]["commentEdge"]["node"]["url"].clone(),
        };
        let want = match check {
            "issue" => "https://ghes.example.com/o/r/issues/4".to_string(),
            "pullRequest" => "https://ghes.example.com/o/r/pull/5".to_string(),
            _ => {
                let id = r.comments_of(IssueNumber(1)).last().unwrap().0.0.0;
                format!("https://ghes.example.com/o/r/issues/1#issuecomment-{id}")
            }
        };
        assert_eq!(url, json!(want), "{f}");
    }
    // A refused command renders GitHub's error and never a payload.
    let d = doc("PullRequestCreate-1");
    let r = c.repo(0, &h, &dir);
    let req = Request::parse(&d.query, with_ids(&d, &r), None).unwrap();
    let p = plan(&req, &r).unwrap();
    drop(r);
    let Plan::Issue(op) = p.plan.clone() else { panic!() };
    let err = c.commit(WRITER, *op).unwrap_err();
    assert_eq!(err, IssueErr::Exists);
    assert_eq!(refused(&p, &err)["errors"][0]["type"], "UNPROCESSABLE");
}

/// A hosted `createPullRequest` from a fork (AM3-WP3's draft, `gh pr create` from a fork): the edge finds the head's
/// repository and tip (`fork_head`, `HostedDir::heads`), and `plan` names that repository and tip in `HeadSpec`, for
/// `headRepositoryId` and for gh's `owner:branch` alike. Without the edge's read, both stay refused as on main.
#[test]
fn a_hosted_fork_head_plans_the_forks_repository_and_tip() {
    use graftyard_api::graphql::{ForkHead, fork_head};
    use graftyard_api::hosted::HostedDir;
    use graftyard_api::view::RepoRef;
    use graftyard_git::refs::{ObjectId, RefName};
    let c = seeded();
    let h = host();
    let dir = Dir::new(WRITER);
    let fork = graftyard_types::RepoId(DbId(9));
    let at = RepoRef { id: fork, owner: "o-agents".into(), owner_id: AccountId(DbId(77)), name: "r".into() };
    // The fork's `f` is not the base's `f` (`oid(2)`), so a plan that read the base's branch would differ.
    let tip = oid(9);
    let d = doc("PullRequestCreate-1");
    let r0 = c.repo(0, &h, &dir);
    let mut by_id = with_ids(&d, &r0).unwrap();
    drop(r0);
    by_id["input"]["headRepositoryId"] = json!(NodeId::top(NodeType::Repository, fork.0.0).encode());
    let mut by_owner = with_ids(&d, &c.repo(0, &h, &dir)).unwrap();
    by_owner["input"]["headRefName"] = json!("o-agents:f");
    let plan_with = |vars: &Map<String, Value>, heads: Vec<(RepoRef, RefName, ObjectId)>| {
        let hosted = HostedDir { home: Some(dir.home()), heads, ..Default::default() };
        let m = &c.members[0];
        let r = Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: &hosted };
        let req = Request::parse(&d.query, Some(vars.clone()), None).unwrap();
        plan(&req, &r).map(|p| p.plan)
    };
    let found = vec![(at.clone(), name("refs/heads/f"), tip)];
    for vars in [&by_id, &by_owner] {
        let Ok(Plan::Issue(op)) = plan_with(vars, found.clone()) else { panic!("{vars:?}") };
        let IssueOp::OpenPr { head, head_sha, base, .. } = *op else { panic!() };
        assert_eq!(
            (head.repo, head.branch, head_sha, base),
            (fork, name("refs/heads/f"), tip, name("refs/heads/main"))
        );
        // Nothing read: `headRepositoryId` is unresolved, and `o-agents:f` is no branch of the base.
        let refused = plan_with(vars, Vec::new()).unwrap_err();
        assert_eq!(refused["errors"][0]["path"][0], "createPullRequest", "{refused}");
    }
    // What the edge reads for each request: the fork by id or by owner, and nothing for a same-repository head.
    let fh = |v: &Map<String, Value>| fork_head(&Request::parse(&d.query, Some(v.clone()), None).unwrap(), REPO);
    assert_eq!(fh(&by_id), Some(ForkHead::Id { repo: fork, branch: "f".into() }));
    assert_eq!(fh(&by_owner), Some(ForkHead::Owner { owner: "o-agents".into(), branch: "f".into() }));
    assert_eq!(fh(&with_ids(&d, &c.repo(0, &h, &dir)).unwrap()), None);
    let mut home = by_id.clone();
    home["input"]["headRepositoryId"] = json!(NodeId::top(NodeType::Repository, REPO.0.0).encode());
    assert_eq!(fh(&home), None, "the addressed repository is no fork head");
}

/// The merge inputs of a planned `mergePullRequest`.
fn merge_of(p: &Planned) -> PlannedMerge {
    let Plan::Merge(m) = p.plan else { panic!("not a merge plan: {:?}", p.plan) };
    m
}

#[test]
fn merge_commits_the_merge_command_and_renders_its_payload() {
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let d = doc("PullRequestMerge-1");
    let vars = with_ids(&d, &r);
    let req = Request::parse(&d.query, vars.clone(), None).unwrap();
    let p = plan(&req, &r).unwrap();
    let m = merge_of(&p);
    assert_eq!(m, PlannedMerge { n: IssueNumber(2), method: MergeMethod::Merge, expected_head: None });
    // A method the repository does not allow is refused before any commit.
    let mut rebase = vars.clone().unwrap();
    rebase["input"]["mergeMethod"] = json!("REBASE");
    let rq = Request::parse(&d.query, Some(rebase), None).unwrap();
    assert_eq!(plan(&rq, &r).unwrap_err()["errors"][0]["type"], "UNPROCESSABLE");
    // The seeded rule requires `ci`, which passed, and conversation resolution, with none open: the merge commits.
    let mr = merge_request(&p.field, &m, &r).unwrap();
    assert_eq!((mr.base_old, mr.head), (oid(1), oid(2)));
    drop(r);
    let out = c.commit_merge(merge_command(&m, cache_plan(&mr), who(WRITER))).unwrap();
    let reply = render_merge(&req, &ack(out));
    assert_eq!(reply, json!({ "data": { "mergePullRequest": { "clientMutationId": null } } }));
    keep("PullRequestMerge-1", &d, &vars, &reply);
    let r = c.repo(0, &h, &dir);
    assert_eq!(r.ref_value(&name("refs/heads/main")), Some(out.merge_commit));
    let state = query(
        &Request::parse(
            "query { repository(owner: \"o\", name: \"r\") { pullRequest(number: 2) { state } } }",
            None,
            None,
        )
        .unwrap(),
        Some(&r),
    );
    assert_eq!(state["data"]["repository"]["pullRequest"]["state"], "MERGED");
    // A second merge of the merged pull request is refused before the git cache is asked.
    let e = merge_request(&p.field, &m, &r).unwrap_err();
    assert_eq!(e["errors"][0]["message"], "Pull request is not open");
}

/// The queue mutations name the pull request as GHES 3.22's inputs do: `pullRequestId`, and `id` for a dequeue.
#[test]
fn the_queue_mutations_read_the_pull_request_by_their_schema_input_names() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let pr = NodeId::scoped(NodeType::PullRequest, REPO, r.item(IssueNumber(2)).unwrap().row.id.0).encode();
    let q = "mutation($input: DequeuePullRequestInput!) { dequeuePullRequest(input: $input) { clientMutationId } }";
    let req = Request::parse(q, json!({ "input": { "id": pr } }).as_object().cloned(), None).unwrap();
    assert_eq!(route(&req).unwrap(), Some(graftyard_api::graphql::Target::Id(REPO.0.0)));
    assert_eq!(plan(&req, &r).unwrap().plan, Plan::Dequeue { n: IssueNumber(2) });
    let req = Request::parse(q, json!({ "input": { "pullRequestId": pr } }).as_object().cloned(), None).unwrap();
    assert_eq!(plan(&req, &r).unwrap_err()["errors"][0]["type"], "NOT_FOUND");
}

#[test]
fn a_merge_on_a_stale_plan_or_a_failing_check_renders_githubs_error() {
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let d = doc("PullRequestMerge-1");
    let req = Request::parse(&d.query, with_ids(&d, &r), None).unwrap();
    let p = plan(&req, &r).unwrap();
    let m = merge_of(&p);
    let mr = merge_request(&p.field, &m, &r).unwrap();
    drop(r);
    // The base moved after the plan.
    c.push("refs/heads/main", oid(9));
    let e = c.commit_merge(merge_command(&m, cache_plan(&mr), who(WRITER))).unwrap_err();
    let reply = refused_merge(&p, &e);
    assert_eq!(reply["errors"][0]["message"], "Base branch was modified. Review and try the merge again.");
    assert_eq!(reply["errors"][0]["type"], "UNPROCESSABLE");
    // The required check re-run as a new run, queued: refused with the protection text.
    c.commit(WRITER, run(14, 2, "ci", None)).unwrap();
    let r = c.repo(0, &h, &dir);
    let mr = merge_request(&p.field, &m, &r).unwrap();
    drop(r);
    let e = c.commit_merge(merge_command(&m, cache_plan(&mr), who(WRITER))).unwrap_err();
    assert_eq!(refused_merge(&p, &e)["errors"][0]["message"], "Required status check \"ci\" is in progress.");
    // A reader may not merge.
    let r = c.repo(0, &h, &dir);
    let mr = merge_request(&p.field, &m, &r).unwrap();
    drop(r);
    let e = c.commit_merge(merge_command(&m, cache_plan(&mr), who(READER))).unwrap_err();
    assert_eq!(refused_merge(&p, &e)["errors"][0]["type"], "FORBIDDEN");
}

/// A merge plans from `TierRows::merge_rows` alone exactly as from both whole tiers: the same `Planned`, the same
/// `MergeRequest`, and the same refusals (a closed pull request, a method the repository does not allow), so the edge
/// reads only those rows on a fresh leader. The pull request's id names only its own rows. REST's
/// `PUT /pulls/{n}/merge` names it by number (`MergeOf::Number`), and plans from those rows as from both tiers too.
#[test]
fn a_merge_plans_from_its_rows_as_from_both_tiers() {
    use graftyard_api::hosted::{HostedDir, MergeOf, TierRows};
    let mut c = seeded();
    // A second open pull request, whose rows a merge of #2 must not need.
    c.push("refs/heads/g", oid(5));
    c.commit(
        WRITER,
        IssueOp::OpenPr {
            head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name("refs/heads/g") },
            base: name("refs/heads/main"),
            title: "other".into(),
            body: "".into(),
            draft: false,
            head_sha: oid(5),
            base_sha: oid(1),
        },
    )
    .unwrap();
    // An outside collaborator (104), who reads the private repository through its row alone.
    c.collaborator(104, graftyard_identity::RepoPermission::Read);
    // The base's rule, which the edge reads for the code-owner and signature rules (M7-WP11), and another branch's,
    // which a merge into `main` does not need.
    let on = |pattern: &str| match protect(&[]) {
        IssueOp::SetRule { protection, .. } => IssueOp::SetRule { id: None, pattern: pattern.into(), protection },
        _ => unreachable!(),
    };
    c.commit(OWNER, on("release/*")).unwrap();
    c.commit(OWNER, on("main")).unwrap();
    let h = host();
    let dir = Dir::new(WRITER);
    let hosted = HostedDir { home: Some(dir.home()), viewer: Some(AccountId(DbId(WRITER))), ..Default::default() };
    let d = doc("PullRequestMerge-1");
    let plan_on = |core: &MemStore, meta: &MemStore, vars: &Option<Map<String, Value>>| {
        let r = Repo { host: &h, at: dir.home(), core, meta, dir: &hosted };
        let req = Request::parse(&d.query, vars.clone(), None).unwrap();
        plan(&req, &r).and_then(|p| merge_request(&p.field, &merge_of(&p), &r).map(|m| (p, m)))
    };
    let m = &c.members[0];
    let (vars, id) = {
        let r = c.repo(0, &h, &dir);
        (with_ids(&d, &r), r.item(IssueNumber(2)).unwrap().row.id)
    };
    let rows = TierRows::merge_rows(&m.core, Some(&m.meta), MergeOf::Id(id));
    let crossed: TierRows = serde_json::from_value(serde_json::to_value(&rows).unwrap()).unwrap();
    let (core, meta) = (TierRows::store(&crossed.core), TierRows::store(crossed.meta.as_ref().unwrap()));
    let small = plan_on(&core, &meta, &vars).unwrap();
    assert_eq!(small, plan_on(&m.core, &m.meta, &vars).unwrap());
    assert_eq!((small.1.n, small.1.base_old, small.1.head), (IssueNumber(2), oid(1), oid(2)));
    assert!(crossed.core.len() + crossed.meta.as_ref().unwrap().len() <= 9, "{crossed:?}");
    // `main`'s rules (the seeded one and this one) ride along, and `release/*`'s does not.
    let ruled: Vec<_> = graftyard_git::merge::rules_over(&core, &name("refs/heads/main"));
    assert_eq!(ruled, graftyard_git::merge::rules_over(&m.core, &name("refs/heads/main")));
    assert_eq!(
        (ruled.len(), crossed.core.iter().filter(|(t, _, _)| t == "rule").count()),
        (2, 2),
        "main's rules alone"
    );
    // The edge's read gate decides on these rows, and on the access rows alone, as on both tiers: `settings` and the
    // collaborator row ride along.
    let (outsider, gate) = (who(103), |core: &MemStore, p: &graftyard_identity::Principal| {
        let access = graftyard_git::issue_ops::Access { repo: REPO, owner: AccountId(DbId(OWNER)), core };
        graftyard_identity::authorize_read(Some(p), None, &[], &access)
    });
    let access = TierRows::store(&TierRows::access_rows(&m.core));
    for (p, want) in [(who(104), graftyard_identity::Decision::Allow), (outsider, graftyard_identity::Decision::Hidden)]
    {
        assert_eq!(gate(&core, &p), want);
        assert_eq!(gate(&access, &p), want);
        assert_eq!(gate(&m.core, &p), want);
    }
    let mut rebase = vars.clone().unwrap();
    rebase["input"]["mergeMethod"] = json!("REBASE");
    assert_eq!(plan_on(&core, &meta, &Some(rebase.clone())), plan_on(&m.core, &m.meta, &Some(rebase)));
    // REST by number: #2's rows plan as both tiers do, and #3's rows are not #2's.
    let rest_on = |core: &MemStore, meta: &MemStore, n: &str| {
        let r = Repo { host: &h, at: dir.home(), core, meta, dir: &hosted };
        graftyard_api::rest::plan_rest_merge(&r, n, &json!({ "merge_method": "squash" })).map_err(|e| e.status)
    };
    let by_n =
        |m: &graftyard_api::hosted::TierRows| (TierRows::store(&m.core), TierRows::store(m.meta.as_ref().unwrap()));
    let (core2, meta2) = by_n(&TierRows::merge_rows(&m.core, Some(&m.meta), MergeOf::Number(IssueNumber(2))));
    let rest = rest_on(&core2, &meta2, "2").unwrap();
    assert_eq!(rest, rest_on(&m.core, &m.meta, "2").unwrap());
    assert_eq!((rest.1.base_old, rest.1.head), (oid(1), oid(2)));
    {
        use graftyard_fold::Read;
        assert!(core2.prefix("pull_head", &[]).len() == 1 && meta2.prefix("issue", &[]).len() == 1, "only #2 rows");
    }
    let (core3, meta3) = by_n(&TierRows::merge_rows(&m.core, Some(&m.meta), MergeOf::Number(IssueNumber(3))));
    assert_eq!(rest_on(&core3, &meta3, "2"), Err(404), "#3's rows hold no #2");
    assert_eq!(rest_on(&core3, &meta3, "3").map(|r| r.1.head), rest_on(&m.core, &m.meta, "3").map(|r| r.1.head));
    // Once #2 merged, its rows refuse a second merge as both tiers do.
    c.commit_merge(merge_command(&merge_of(&small.0), cache_plan(&small.1), who(WRITER))).unwrap();
    let m = &c.members[0];
    let rows = TierRows::merge_rows(&m.core, Some(&m.meta), MergeOf::Id(id));
    let (core, meta) = (TierRows::store(&rows.core), TierRows::store(rows.meta.as_ref().unwrap()));
    let refused = plan_on(&core, &meta, &vars).unwrap_err();
    assert_eq!(refused, plan_on(&m.core, &m.meta, &vars).unwrap_err());
    assert_eq!(refused["errors"][0]["message"], "Pull request is not open");
    let (core2, meta2) = by_n(&TierRows::merge_rows(&m.core, Some(&m.meta), MergeOf::Number(IssueNumber(2))));
    assert_eq!(rest_on(&core2, &meta2, "2").err(), rest_on(&m.core, &m.meta, "2").err());
    assert!(rest_on(&core2, &meta2, "2").is_err(), "a merged pull request is refused by number too");
}

/// A fork head's merge request names the fork, and REST's `sha` is left to the fork's fresh tip (`MergeRequest::at_tip`,
/// which the edge reads through the fork's `fresh`): the head the base chain recorded at open is not the fork's tip, so
/// a `sha` other than it plans. A same-repository head still answers 409 here for a `sha` other than its head.
#[test]
fn a_fork_heads_rest_merge_checks_sha_against_the_forks_fresh_tip() {
    use graftyard_git::issues::{HeadSpec, IssueCapture, PrCapture, PrState};
    use graftyard_git::refs::ObjectId;
    use graftyard_git::repo::RepoEvent;
    use graftyard_types::RepoId;
    let mut c = seeded();
    let fork = RepoId(DbId(8));
    let capture = PrCapture {
        head_sha: oid(5),
        base_sha: oid(1),
        state: PrState::Open { draft: false },
        labels: Vec::new(),
        issue: IssueCapture {
            id: DbId(1 << 41),
            author: None,
            title: "from the fork".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
        changes_from: None,
    };
    let head = HeadSpec { repo: fork, branch: name("refs/heads/f") };
    let n = IssueNumber(4);
    let ev = RepoEvent::PrOpened { n, head: head.clone(), base: name("refs/heads/main"), capture };
    c.entry(EntryBody::Events(vec![ev]), TierSet::CORE.union(TierSet::METADATA));
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let sha = |s: ObjectId| json!({ "merge_method": "squash", "sha": s.hex() });
    let (_, req, given) = graftyard_api::rest::plan_rest_merge(&r, "4", &sha(oid(6))).unwrap();
    assert_eq!((req.head, req.fork.clone(), given), (oid(5), Some(head), Some(oid(6))));
    let req = req.at_tip(Some(oid(6)), given).unwrap();
    assert_eq!(req.head, oid(6), "planned at the fork's fresh tip");
    let e = graftyard_api::rest::plan_rest_merge(&r, "2", &sha(oid(6))).unwrap_err();
    assert_eq!(e.status, 409, "a same-repository head's `sha` is checked on the base chain");
}

/// F273: a fork pull request's head names the fork, as graft-m4a's fh2 draft did not (REST `head.repo` the base,
/// GraphQL `headRepository` null). The first render over the edge's directory asks for the fork
/// (`HostedDir::repos_asked`); once the edge has read it into `repos`, REST's single and list reads name the fork, its
/// org owner and `owner:branch` as the label, and GraphQL `headRepository` and `headRepositoryOwner` name them too.
/// The directory crosses to the leader with the fork, so a write's reply rendered there names it as well. A fork the
/// edge could not read renders as GitHub renders a deleted fork's head.
#[test]
fn a_fork_pull_requests_head_names_the_fork_on_rest_and_graphql() {
    use graftyard_api::hosted::HostedDir;
    use graftyard_api::rest::list_pulls;
    use graftyard_api::view::RepoRef;
    use graftyard_git::issues::{HeadSpec, IssueCapture, PrCapture, PrState};
    use graftyard_git::repo::RepoEvent;
    use graftyard_types::RepoId;
    let mut c = seeded();
    let fork = RepoId(DbId(8));
    let org = AccountId(DbId(77));
    let capture = PrCapture {
        head_sha: oid(5),
        base_sha: oid(1),
        state: PrState::Open { draft: true },
        labels: Vec::new(),
        issue: IssueCapture {
            id: DbId(1 << 41),
            author: Some(AccountId(DbId(WRITER))),
            title: "from the fork".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
        changes_from: None,
    };
    // The fork's branch has the same name as the base's own `f`, which pull request #2 heads from.
    let ev = RepoEvent::PrOpened {
        n: IssueNumber(4),
        head: HeadSpec { repo: fork, branch: name("refs/heads/f") },
        base: name("refs/heads/main"),
        capture,
    };
    c.entry(EntryBody::Events(vec![ev]), TierSet::CORE.union(TierSet::METADATA));
    let (h, dir) = (host(), Dir::new(WRITER));
    let hosted = HostedDir {
        home: Some(dir.home()),
        logins: [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned())].into(),
        ..Default::default()
    };
    let m = &c.members[0];
    let gq = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 4) {
        isCrossRepository headRepository { nameWithOwner } headRepositoryOwner { login } } } }"#;
    let renders = |d: &HostedDir| {
        let r = Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: d };
        let one = get_pull(&r, "4").value().clone();
        let listed = list_pulls(&r, "state=all").value().clone();
        let listed = listed.as_array().unwrap().iter().find(|p| p["number"] == 4).cloned().unwrap();
        let g = graftyard_api::graphql::query(&Request::parse(gq, None, None).unwrap(), Some(&r));
        (one, listed, g["data"]["repository"]["pullRequest"].clone())
    };

    // The edge's first render: the fork is unread, so it is asked for, and renders as a deleted fork's head.
    let (one, listed, g) = renders(&hosted);
    assert_eq!(*hosted.repos_asked.borrow(), vec![fork], "the render asks the edge for the fork, once");
    for v in [&one, &listed] {
        assert_eq!(
            (&v["head"]["repo"], &v["head"]["user"], &v["head"]["label"], &v["head"]["ref"]),
            (&Value::Null, &Value::Null, &json!("f"), &json!("f"))
        );
        assert_eq!(v["base"]["repo"]["full_name"], "o/r");
    }
    assert_eq!(g, json!({ "isCrossRepository": true, "headRepository": null, "headRepositoryOwner": null }));

    // The edge read the fork (`read_compares`) and renders again.
    let at = RepoRef { id: fork, owner: "o-agents".into(), owner_id: org, name: "r".into() };
    hosted.repos.borrow_mut().push((at, true));
    let (one, listed, g) = renders(&hosted);
    for v in [&one, &listed] {
        let head = &v["head"];
        assert_eq!(
            (&head["label"], &head["ref"], &head["sha"], &head["user"]["login"], &head["user"]["type"]),
            (&json!("o-agents:f"), &json!("f"), &json!(oid(5).hex()), &json!("o-agents"), &json!("Organization"))
        );
        let repo = &head["repo"];
        assert_eq!(
            (&repo["id"], &repo["full_name"], &repo["fork"], &repo["owner"]["login"]),
            (&json!(8), &json!("o-agents/r"), &json!(true), &json!("o-agents"))
        );
        assert_eq!(repo["node_id"], NodeId::top(NodeType::Repository, 8).encode());
        assert!(repo.get("permissions").is_none(), "the viewer's permissions are the base's only");
        assert_eq!(
            (&v["base"]["label"], &v["base"]["repo"]["full_name"], &v["base"]["user"]["login"]),
            (&json!("o:main"), &json!("o/r"), &json!("o"))
        );
    }
    assert_eq!(
        g,
        json!({ "isCrossRepository": true, "headRepository": { "nameWithOwner": "o-agents/r" },
            "headRepositoryOwner": { "login": "o-agents" } })
    );
    // A same-repository head is unchanged: #2's head is the base, with no ask.
    let r = Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: &hosted };
    let two = get_pull(&r, "2").value().clone();
    assert_eq!((&two["head"]["label"], &two["head"]["repo"]["full_name"]), (&json!("o:f"), &json!("o/r")));
    assert_eq!(two["head"]["repo"], two["base"]["repo"]);
    keep_rest("pull-fork-head", "/repos/{owner}/{repo}/pulls/{pull_number}", &get_pull(&r, "4"));
    keep_rest("pulls-fork-head", "/repos/{owner}/{repo}/pulls", &list_pulls(&r, "state=all"));

    // The directory crosses to the leader as JSON with the fork, which renders the same head there.
    let crossed: HostedDir = serde_json::from_value(serde_json::to_value(&hosted).unwrap()).unwrap();
    let on_leader = Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: &crossed };
    assert_eq!(get_pull(&on_leader, "4").value()["head"], one["head"]);
    // With no fork read, nothing extra crosses: a render's bytes stay what they were.
    let plain = HostedDir { home: Some(dir.home()), ..Default::default() };
    assert!(serde_json::to_value(&plain).unwrap().get("repos").is_none());
}

/// A fork's network reaches the edge with the access rows it already reads; a root adds no row and no bytes.
#[test]
fn access_rows_include_a_forks_network_row_but_no_root_row() {
    use graftyard_api::hosted::TierRows;
    use graftyard_git::repo::{RepoEvent, RepoFold};
    use graftyard_raft::{EntryBody, Fold, Format, LogEntry, PREV_ZERO, Term};
    use graftyard_types::{Index, NetworkId, RepoId};

    let repo = RepoId(DbId(7));
    let owner = AccountId(DbId(1));
    let network = NetworkId::of_root(RepoId(DbId(3)));
    let fork_of = Some((RepoId(DbId(3)), Index(9)));
    let mut fork = RepoFold::new(repo, owner);
    fork.apply_entry(&LogEntry {
        term: Term(2),
        index: Index(1),
        prev: PREV_ZERO,
        format: Format { family: 0x20, version: 34 },
        tiers: TierSet::CORE,
        at: Timestamp(1_000),
        requests: Default::default(),
        extend: None,
        body: EntryBody::Events(vec![RepoEvent::Genesis {
            owner,
            network,
            name: graftyard_identity::RepoName::parse("fork").unwrap(),
            fork_of,
        }]),
    });
    let rows = TierRows::access_rows(&fork.core);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "fork");
    assert!(rows[0].1.is_empty());
    assert_eq!(
        graftyard_git::tiers::fork(&TierRows::store(&rows)),
        Some(graftyard_git::tiers::ForkRow { network, fork_of })
    );

    let root = RepoFold::new(repo, owner);
    assert!(TierRows::access_rows(&root.core).is_empty());
}

/// An agent push reads its policy and every task, and no settings, open-task index, ref, or issue rows. The narrow
/// store answers the policy and session lookups exactly as the full tiers do.
#[test]
fn an_agent_push_reads_only_its_policy_and_task_rows() {
    use graftyard_api::hosted::TierRows;
    use graftyard_git::agent::AgentPolicy;
    use graftyard_git::repo::RepoEvent;
    use graftyard_git::task::{AgentTask, TaskActor, TaskApiState, TaskKind, task_key};
    use graftyard_identity::{InstallationId, SessionId, UserId};
    use graftyard_types::Index;

    let mut c = seeded();
    let policy = AgentPolicy { extra_paths: vec!["agent-owned/**".into()], ..AgentPolicy::default() };
    c.entry(EntryBody::Events(vec![RepoEvent::AgentPolicy(policy.clone())]), TierSet::CORE);

    let app = AppId(DbId(5));
    let other_app = AppId(DbId(6));
    let task = |name: &str, app| {
        let session = SessionId::External { app, name: name.into() };
        AgentTask {
            session,
            kind: TaskKind::External,
            state: TaskApiState::InProgress,
            prefix: None,
            requester: Some(UserId(AccountId(DbId(WRITER)))),
            app,
            installation: InstallationId(DbId(900 + app.0.0)),
            creator: TaskActor::User(UserId(AccountId(DbId(WRITER)))),
            issue: None,
            snapshot: Index(1),
            prompt: None,
            pr: None,
            summary: format!("task {name}").into(),
        }
    };
    let owned = task("owned", app);
    let other = task("other", other_app);
    let owned_id = owned.session.clone();
    c.entry(
        EntryBody::Events(vec![RepoEvent::TaskCreated(owned), RepoEvent::TaskCreated(other)]),
        TierSet::CORE.union(TierSet::METADATA),
    );

    let m = &c.members[0];
    let rows = TierRows::agent_rows(&m.core);
    let actual: Vec<_> = rows.iter().map(|(table, key, _)| (table.as_str(), key.clone())).collect();
    assert_eq!(
        actual,
        vec![
            ("agent_policy", Vec::new()),
            ("agent_task", task_key(&owned_id)),
            ("agent_task", task_key(&SessionId::External { app: other_app, name: "other".into() })),
        ]
    );

    let narrow = TierRows::store(&rows);
    assert_eq!(graftyard_git::tiers::agent_policy(&narrow), policy);
    assert_eq!(graftyard_git::tiers::agent_policy(&narrow), graftyard_git::tiers::agent_policy(&m.core));
    let full_sessions = graftyard_git::task::app_sessions(&m.core, app);
    assert_eq!(full_sessions, vec![owned_id]);
    assert_eq!(graftyard_git::task::app_sessions(&narrow, app), full_sessions);
}

#[test]
fn an_unserved_field_is_undefined_field_not_null() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let q = "query { repository(owner: \"o\", name: \"r\") { pullRequest(number: 2) { number viewerCanUpdate } } }";
    let reply = query(&Request::parse(q, None, None).unwrap(), Some(&r));
    assert_eq!(reply["errors"][0]["type"], "undefinedField");
    assert!(reply.get("data").is_none());
}

/// Renovate 45.13.1's `repoInfoQuery` (`lib/modules/platform/github/graphql.ts`), which it sends before anything else
/// and aborts on any error in: every field it selects resolves, and the default branch's tip is `target.oid`, which
/// its fork mode branches from (M7-WP11, BF-83).
#[test]
fn renovate_s_repo_info_query_resolves_every_field() {
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let q = r#"query($owner: String!, $name: String!, $user: String) {
  repository(owner: $owner, name: $name) {
    id sshUrl isFork parent { nameWithOwner } isArchived nameWithOwner hasIssuesEnabled hasVulnerabilityAlertsEnabled
    autoMergeAllowed mergeCommitAllowed rebaseMergeAllowed squashMergeAllowed mergeQueue { id }
    defaultBranchRef { name target { oid } }
    issues(orderBy: { field: UPDATED_AT, direction: DESC }, filterBy: { createdBy: $user }, first: 5) {
      nodes { id number state title body updatedAt }
    }
  }
}"#;
    let vars = json!({ "owner": "o", "name": "r", "user": "writer" }).as_object().cloned();
    let ask = |c: &Chain| query(&Request::parse(q, vars.clone(), None).unwrap(), Some(&c.repo(0, &h, &dir)));
    let v = ask(&c);
    assert!(v.get("errors").is_none(), "{v}");
    let d = Doc { name: "renovate-repoInfoQuery".into(), query: q.into(), variables: vars.clone() };
    keep("renovate-repoInfoQuery", &d, &vars, &v);
    let repo = &v["data"]["repository"];
    assert_eq!(
        (&repo["isFork"], &repo["isArchived"], &repo["autoMergeAllowed"], &repo["mergeQueue"]),
        (&json!(false), &json!(false), &json!(false), &Value::Null)
    );
    assert_eq!(repo["defaultBranchRef"], json!({ "name": "main", "target": { "oid": oid(1).hex() } }));
    // The tip follows the branch, and an archived repository says so, which Renovate stops on.
    c.push("refs/heads/main", oid(9));
    c.commit(OWNER, IssueOp::Settings(RepoSettings { archived: true, allow_auto_merge: true, ..settings() })).unwrap();
    let repo = ask(&c)["data"]["repository"].clone();
    assert_eq!(repo["defaultBranchRef"]["target"]["oid"], json!(oid(9).hex()));
    assert_eq!((&repo["isArchived"], &repo["autoMergeAllowed"]), (&json!(true), &json!(true)));
}

#[test]
fn node_ids_in_either_format_reach_the_pull_request_but_a_legacy_one_cannot_route() {
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let pr = r.item(IssueNumber(2)).unwrap().row.id.0;
    let q = "query($id: ID!) { node(id: $id) { ... on PullRequest { number } } }";
    let ask_id = |id: String| {
        let vars = json!({ "id": id }).as_object().cloned();
        let req = Request::parse(q, vars, None).unwrap();
        (route(&req).unwrap(), query(&req, Some(&r)))
    };
    let (t, reply) = ask_id(NodeId::scoped(NodeType::PullRequest, REPO, pr).encode());
    assert_eq!((t, &reply["data"]["node"]["number"]), (Some(Target::Id(REPO.0.0)), &json!(2)));
    // A legacy id carries no repository id, so the edge cannot route it alone; on the repository's tiers it resolves.
    let (t, reply) = ask_id(NodeId::encode_legacy(NodeType::PullRequest, pr));
    assert_eq!((t, &reply["data"]["node"]["number"]), (None, &json!(2)), "{reply}");
    let (_, reply) = ask_id(NodeId::encode_legacy(NodeType::Issue, pr));
    assert_eq!(reply["errors"][0]["type"], "NOT_FOUND", "a pull request's id as an issue's names nothing");
}

#[test]
fn commit_statuses_list_newest_first_and_page() {
    let mut c = seeded();
    for i in 0..5 {
        c.commit(WRITER, status(20 + i, 2, &format!("s{i}"), StatusState::Success)).unwrap();
    }
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let page = list_commit_statuses(&r, &oid(2).hex(), Page::parse("per_page=3"));
    assert_eq!(page.status, 200);
    let ids: Vec<i64> = page.value().as_array().unwrap().iter().map(|s| s["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [24, 23, 22]);
    assert!(next(&page).unwrap().contains("page=2"));
    keep_rest("statuses-page1", "/repos/{owner}/{repo}/commits/{ref}/statuses", &page);
    let rest = list_commit_statuses(&r, "f", Page::parse("per_page=3&page=3"));
    let ids: Vec<i64> = rest.value().as_array().unwrap().iter().map(|s| s["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [12], "by branch name: seven statuses, so page 3 holds the oldest");
    assert_eq!(next(&rest), None, "page 3 is the last");
    assert!(rest.header("link").unwrap().contains("rel=\"prev\""));
    assert_eq!(list_commit_statuses(&r, "nope", Page::parse("")).status, 404);
}

/// Every core row, without the tier's own bookkeeping row (`applied` moves with every entry).
fn core_rows(m: &MemStore) -> MemStore {
    let mut rows = m.clone();
    rows.0.remove(META);
    rows.0.remove(graftyard_fold::DIGESTS);
    rows
}

/// Every context `gh pr checks` reads, paging its own document with `endCursor` as gh does. A commit with no checks
/// has a null rollup, as on GitHub.
fn pr_checks_contexts(r: &Repo<'_>) -> Vec<Value> {
    let d = doc("PullRequestStatusChecks-1");
    let mut vars = with_ids(&d, r).unwrap();
    let mut out = Vec::new();
    loop {
        let v = ask(r, &d, Some(vars.clone()));
        let rollup = &v["data"]["node"]["statusCheckRollup"]["nodes"][0]["commit"]["statusCheckRollup"];
        if rollup.is_null() && v.get("errors").is_none() {
            return out;
        }
        let page = &rollup["contexts"];
        out.extend(page["nodes"].as_array().unwrap_or_else(|| panic!("{v}")).iter().cloned());
        if page["pageInfo"]["hasNextPage"] != true {
            return out;
        }
        vars.insert("endCursor".into(), page["pageInfo"]["endCursor"].clone());
    }
}

/// BF-22's pure half: 10,000 non-required check runs and statuses on the head of an open pull request, read back by
/// `gh pr checks` and `GET /commits/{sha}/statuses`, then pruned once entry time passes `check_retention_days`.
#[test]
fn bf22_non_required_checks_live_in_metadata_and_prune_on_every_member() {
    const EACH: i64 = 5_000;
    let mut c = seeded_on(2);
    let core_before = core_rows(&c.members[0].core);
    let core_sum = meta(&c.members[0].core).sum;
    let ops: Vec<IssueOp> = (0..EACH)
        .map(|i| run(1_000 + i, 2, &format!("lint-{i}"), Some(CheckConclusion::Success)))
        .chain((0..EACH).map(|i| status(100_000 + i, 2, &format!("ctx-{i}"), StatusState::Success)))
        .collect();
    for chunk in ops.chunks(100) {
        for out in c.commit_all(chunk.iter().map(|op| (WRITER, op.clone())).collect()) {
            out.unwrap();
        }
    }
    assert_eq!(c.members[0], c.members[1]);
    assert_eq!(core_rows(&c.members[0].core), core_before, "a non-required check wrote a core row");
    assert_eq!(meta(&c.members[0].core).sum, core_sum);

    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(1, &h, &dir);
    let mut ids = Vec::new();
    for page in 1.. {
        let p = list_commit_statuses(&r, &oid(2).hex(), Page::parse(&format!("per_page=100&page={page}")));
        assert_eq!(p.status, 200);
        ids.extend(p.value().as_array().unwrap().iter().map(|s| s["id"].as_i64().unwrap()));
        if next(&p).is_none() {
            break;
        }
    }
    let want: Vec<i64> = (100_000..100_000 + EACH).rev().chain([13, 12]).collect();
    assert_eq!(ids, want, "every status, newest first");
    let ctx = pr_checks_contexts(&r);
    let runs = ctx.iter().filter(|n| n["__typename"] == "CheckRun").count();
    let statuses = ctx.iter().filter(|n| n["__typename"] == "StatusContext").count();
    assert_eq!((runs, statuses), (EACH as usize + 2, EACH as usize + 1), "ci, lint, and jenkins plus the new rows");
    let required: Vec<&str> =
        ctx.iter().filter(|n| n["isRequired"] == true).map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(required, ["ci"]);

    c.now = Timestamp(c.now.0 + 91 * DAY);
    c.entry(EntryBody::Noop, TierSet::NONE);
    let r = c.repo(1, &h, &dir);
    assert!(r.check_runs(&oid(2)).is_empty() && r.check_suites(&oid(2)).is_empty());
    assert_eq!(list_commit_statuses(&r, &oid(2).hex(), Page::parse("")).value(), &json!([]));
    assert!(pr_checks_contexts(&r).is_empty());
    for t in ["check_run", "check_suite", "status", "check_expiry"] {
        assert!(c.members.iter().all(|m| m.meta.0.get(t).is_none_or(|rows| rows.is_empty())), "{t} not pruned");
    }
    assert_eq!(core_rows(&c.members[0].core), core_before, "pruning touched the core tier");
    assert_eq!(meta(&c.members[0].core).sum, core_sum);
    for tier in [Tier::Core, Tier::Metadata] {
        let store = |i: usize| if tier == Tier::Core { &c.members[i].core } else { &c.members[i].meta };
        assert_eq!(fold_digest(store(0), tier), fold_digest(store(1), tier), "{tier:?}");
    }
}

/// The whole-tier read leaves out the metadata tables no view reads (`UNSERVED`: each agent ref's `PathSet` and each
/// commit's provenance), and every captured query answers from the rows it does read as from the member's own tiers.
#[test]
fn the_tier_read_leaves_out_path_sets_and_provenance_only() {
    use graftyard_api::hosted::{Budget, TierRows};
    use graftyard_fold::{Store, Stored, Val};
    use graftyard_git::tiers::{CORE, METADATA};
    let mut c = seeded();
    let row = |b: &[u8]| Stored { written: graftyard_types::Index(1), cols: vec![Val::Blob(b.into())] };
    let m = &mut c.members[0];
    m.meta.put("path_set", vec![Val::Blob(b"refs/heads/claude/a".as_slice().into())], row(&[7; 2_000]));
    m.meta.put("provenance", vec![Val::Blob([1; 20].as_slice().into())], row(&[8; 64]));
    let (core, ok1) = TierRows::dump(&c.members[0].core, &CORE, &mut Budget::rows(100_000));
    let (meta, ok2) = TierRows::dump(&c.members[0].meta, &METADATA, &mut Budget::rows(100_000));
    assert!(ok1 && ok2);
    let tables: std::collections::BTreeSet<&str> = meta.iter().map(|(t, _, _)| t.as_str()).collect();
    assert!(!tables.contains("path_set") && !tables.contains("provenance"), "{tables:?}");
    assert!(tables.contains("comment") && tables.contains("issue"), "{tables:?}");
    let (core, meta) = (TierRows::store(&core), TierRows::store(&meta));
    let (h, dir) = (host(), Dir::new(WRITER));
    let full = c.repo(0, &h, &dir);
    let read = graftyard_api::view::Repo { host: &h, at: dir.home(), core: &core, meta: &meta, dir: &dir };
    for f in every_doc() {
        let d = doc(&f);
        if d.query.trim_start().starts_with("mutation") {
            continue;
        }
        let vars = with_ids(&d, &full);
        assert_eq!(ask(&read, &d, vars.clone()), ask(&full, &d, vars), "{f}");
    }
}

/// The hosted path: the edge reads the tiers as `TierRows` JSON and plans, the command crosses as JSON with its
/// `Render`, and the member renders from `&Acked` over its own tiers. The reply equals the in-process render.
#[test]
fn a_hosted_mutation_renders_on_the_member_as_in_process() {
    use graftyard_api::hosted::{Budget, HostedDir, Render, TierRows, What, render_ok};
    use graftyard_git::tiers::{CORE, METADATA};
    let mut c = seeded();
    let h = host();
    let dir = Dir::new(WRITER);
    let rows = |c: &Chain| {
        let (mut budget, m) = (Budget::rows(100_000), &c.members[0]);
        let (core, ok1) = TierRows::dump(&m.core, &CORE, &mut budget);
        let (meta, ok2) = TierRows::dump(&m.meta, &METADATA, &mut budget);
        let t = TierRows { index: 1, core, meta: Some(meta), complete: ok1 && ok2, picks: None };
        serde_json::from_value::<TierRows>(serde_json::to_value(&t).unwrap()).unwrap()
    };
    let t = rows(&c);
    assert!(t.complete);
    // Packed, the member's answer is one JSON string, and it reads back as the same rows; an unpacked answer from a
    // member built before `packed` reads the same.
    let packed = t.packed();
    assert!(packed.is_string());
    assert_eq!(TierRows::from_value(&packed).unwrap(), t);
    assert_eq!(TierRows::from_value(&serde_json::to_value(&t).unwrap()).unwrap(), t);
    let (core, meta) = (TierRows::store(&t.core), TierRows::store(t.meta.as_ref().unwrap()));
    // The rows `Repo` reads are the member's; the written index and the tier's `META` row do not cross.
    let again = |s: &MemStore, schema| TierRows::dump(s, schema, &mut Budget::rows(100_000)).0;
    assert_eq!(again(&core, &CORE), again(&c.members[0].core, &CORE));
    assert_eq!(again(&meta, &METADATA), again(&c.members[0].meta, &METADATA));
    assert!(!t.core.is_empty() && !t.meta.as_ref().unwrap().is_empty());
    // The owner's `Authz` fold crosses too; its maps have tuple keys, which plain JSON cannot hold.
    let mut authz = graftyard_identity::AuthzFold::new(AccountId(DbId(1)));
    authz.opened = Some(graftyard_identity::AccountKind::Org);
    authz.grants.insert(
        (dir.home().id, graftyard_identity::UserId(AccountId(DbId(WRITER)))),
        graftyard_identity::RepoPermission::Write,
    );
    let hosted = HostedDir {
        home: Some(dir.home()),
        authz: Some(authz),
        viewer: Some(AccountId(DbId(WRITER))),
        ..Default::default()
    };
    let crossed: HostedDir = serde_json::from_value(serde_json::to_value(&hosted).unwrap()).unwrap();
    assert_eq!(crossed, hosted);
    let d = doc("CommentCreate-1");
    let (planned, vars) = {
        let r = Repo { host: &h, at: dir.home(), core: &core, meta: &meta, dir: &hosted };
        let vars = with_ids(&d, &r);
        let req = Request::parse(&d.query, vars.clone(), None).unwrap();
        (plan(&req, &r).unwrap(), vars)
    };
    let render_req = Render {
        host: h.name().to_owned(),
        isolation: false,
        dir: hosted.clone(),
        what: What::Graphql {
            query: d.query.clone(),
            variables: vars.clone().map(Value::Object).unwrap_or(Value::Null),
            field: planned.field.clone(),
            subject: planned.subject.map(|n| n.0),
        },
        doc: None,
    };
    let render_req: Render = serde_json::from_value(serde_json::to_value(&render_req).unwrap()).unwrap();
    let Plan::Issue(op) = planned.plan.clone() else { panic!() };
    let acked = ack(c.commit(WRITER, *op).unwrap());
    let m = &c.members[0];
    let wire = render_ok(&render_req, &acked, &m.core, &m.meta);
    let req = Request::parse(&d.query, vars, None).unwrap();
    let direct =
        render(&req, &planned, &acked, &Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: &hosted });
    assert_eq!(wire.status, 200);
    assert_eq!(wire.body.as_ref(), Some(&direct));
    assert!(direct["data"]["addComment"]["commentEdge"]["node"]["url"].as_str().unwrap().contains("#issuecomment-"));
    // A refusal renders GitHub's error from the same request.
    let e = graftyard_api::hosted::render_err(&render_req, &IssueErr::NotFound);
    assert_eq!(e.body.unwrap()["errors"][0]["type"], "NOT_FOUND");
}

#[test]
fn mergeable_reads_the_test_merge_of_the_current_head_and_base_tip() {
    use graftyard_git::issues::MergeabilityResult;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let d = doc("PullRequestByNumber-2");
    let state = doc("PullRequestByNumber-4");
    let ask_pr = |c: &Chain| {
        let r = c.repo(0, &h, &dir);
        let m = ask(&r, &d, with_ids(&d, &r))["data"]["repository"]["pullRequest"]["mergeable"].clone();
        let s = ask(&r, &state, with_ids(&state, &r))["data"]["repository"]["pullRequest"]["mergeStateStatus"].clone();
        (m, s)
    };
    assert_eq!(ask_pr(&c), (json!("UNKNOWN"), json!("UNKNOWN")), "no test merge yet");
    let merged = |c: &mut Chain, base, head, result| {
        let ev = graftyard_git::repo::RepoEvent::TestMerged { n: IssueNumber(2), base, head, result, pack: None };
        c.entry(EntryBody::Events(vec![ev]), TierSet::CORE);
    };
    merged(&mut c, oid(1), oid(2), MergeabilityResult::Clean { merge: oid(9) });
    assert_eq!(ask_pr(&c), (json!("MERGEABLE"), json!("CLEAN")));
    merged(&mut c, oid(1), oid(2), MergeabilityResult::Conflict { paths: smallvec!["f".into()] });
    assert_eq!(ask_pr(&c), (json!("CONFLICTING"), json!("DIRTY")));
    // The base moves: the recorded pair is stale, so `mergeable` is unknown until the next test merge.
    c.push("refs/heads/main", oid(5));
    assert_eq!(ask_pr(&c), (json!("UNKNOWN"), json!("UNKNOWN")));
    merged(&mut c, oid(5), oid(2), MergeabilityResult::Clean { merge: oid(8) });
    assert_eq!(ask_pr(&c).0, json!("MERGEABLE"));
    // A head push makes it stale again.
    c.push("refs/heads/f", oid(6));
    assert_eq!(ask_pr(&c).0, json!("UNKNOWN"));
}

/// A29 and A30 on the edge's read: a single-PR read that renders `mergeable` or `mergeStateStatus` with no current test
/// merge asks for that PR's merge at its (base tip, head); a list that renders it asks for nothing to compute, only a
/// count; a read that does not select it, or a PR whose current merge is recorded, asks nothing.
#[test]
fn a_read_asks_for_the_merge_its_mergeable_lacks_and_a_list_only_counts() {
    use graftyard_api::graphql::query_asks;
    use graftyard_git::issues::MergeabilityResult;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let run = |c: &Chain, q: &str| {
        let r = c.repo(0, &h, &dir);
        query_asks(&Request::parse(q, None, None).unwrap(), Some(&r)).1
    };
    let single = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) { mergeable } } }"#;
    let state = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) { mergeStateStatus } } }"#;
    let title = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) { title } } }"#;
    let list = r#"query { repository(owner: "o", name: "r") { pullRequests(first: 10) { nodes { mergeable } } } }"#;
    let a = run(&c, single);
    assert_eq!(a.single.into_iter().collect::<Vec<_>>(), vec![(IssueNumber(2), (oid(1), oid(2)))], "base tip, head");
    assert!(a.listed.is_empty());
    assert_eq!(run(&c, state).single.len(), 1, "mergeStateStatus reads the merge too");
    assert_eq!(run(&c, title), Default::default(), "no field that reads the merge, no ask");
    let l = run(&c, list);
    assert!(l.single.is_empty(), "a list never asks for a compute");
    assert_eq!(l.listed.into_iter().collect::<Vec<_>>(), vec![IssueNumber(2)]);
    // Outside `query_asks` nothing is recorded, and the next `query_asks` starts empty.
    let r = c.repo(0, &h, &dir);
    let _ = graftyard_api::graphql::query(&Request::parse(single, None, None).unwrap(), Some(&r));
    assert_eq!(run(&c, title), Default::default());
    // Its current merge recorded: nothing to ask.
    let ev = graftyard_git::repo::RepoEvent::TestMerged {
        n: IssueNumber(2),
        base: oid(1),
        head: oid(2),
        result: MergeabilityResult::Clean { merge: oid(9) },
        pack: None,
    };
    c.entry(EntryBody::Events(vec![ev]), TierSet::CORE);
    assert_eq!(run(&c, single), Default::default());
    assert_eq!(run(&c, list), Default::default());
    // The base moves: the recorded pair is stale, and the ask names the new tip.
    c.push("refs/heads/main", oid(5));
    assert_eq!(run(&c, single).single.get(&IssueNumber(2)), Some(&(oid(5), oid(2))));
}

/// merge-budget-3 item 1: REST `GET pulls/{n}` asks for the same test merge GraphQL's single-PR read asks for, at the
/// same (base tip, head), and only when that read would: a PR with its current merge recorded, an issue, an unknown
/// number, or a PR from another repository asks nothing. Until the merge is recorded the reply is GHES 3.22's
/// `mergeable` null and `mergeable_state` "unknown"; once it is, `mergeable` is its result and `mergeable_state` the
/// lower case of GraphQL's `mergeStateStatus` (blocked by an unmet required check), and a base that moves past the
/// record makes it null again.
#[test]
fn a_rest_pull_read_asks_for_the_merge_graphql_asks_for_and_keeps_mergeable_null() {
    use graftyard_api::graphql::query_asks;
    use graftyard_api::rest::{get_pull, get_pull_asks};
    use graftyard_git::issues::MergeabilityResult;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let gql = |c: &Chain| {
        let r = c.repo(0, &h, &dir);
        let q = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) { mergeable } } }"#;
        query_asks(&Request::parse(q, None, None).unwrap(), Some(&r)).1
    };
    let rest = |c: &Chain, n: &str| {
        let r = c.repo(0, &h, &dir);
        let (reply, asks) = get_pull_asks(&r, n);
        assert_eq!(reply.value(), get_pull(&r, n).value(), "the same bytes as before");
        (reply, asks)
    };
    let (reply, asks) = rest(&c, "2");
    assert_eq!(asks, gql(&c), "the merge GraphQL asks for");
    assert_eq!(asks.single.into_iter().collect::<Vec<_>>(), vec![(IssueNumber(2), (oid(1), oid(2)))], "base tip, head");
    assert_eq!((&reply.value()["mergeable"], &reply.value()["mergeable_state"]), (&json!(null), &json!("unknown")));
    assert_eq!(rest(&c, "1").1, Default::default(), "an issue asks nothing");
    assert_eq!(rest(&c, "99").1, Default::default());
    // The base moves: the ask names the new tip.
    c.push("refs/heads/main", oid(5));
    assert_eq!(rest(&c, "2").1.single.get(&IssueNumber(2)), Some(&(oid(5), oid(2))));
    let state = |c: &Chain| {
        let r = c.repo(0, &h, &dir);
        let q = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) { mergeStateStatus } } }"#;
        let v = graftyard_api::graphql::query_asks(&Request::parse(q, None, None).unwrap(), Some(&r)).0;
        v["data"]["repository"]["pullRequest"]["mergeStateStatus"].as_str().unwrap().to_ascii_lowercase()
    };
    let merged = |c: &mut Chain, base: u8, result: MergeabilityResult| {
        let ev = graftyard_git::repo::RepoEvent::TestMerged {
            n: IssueNumber(2),
            base: oid(base),
            head: oid(2),
            result,
            pack: None,
        };
        c.entry(EntryBody::Events(vec![ev]), TierSet::CORE);
    };
    // Its current merge recorded: nothing to ask, and REST answers the result as GraphQL does.
    merged(&mut c, 5, MergeabilityResult::Clean { merge: oid(9) });
    let (reply, asks) = rest(&c, "2");
    assert_eq!(asks, Default::default());
    assert_eq!(asks, gql(&c));
    assert_eq!((&reply.value()["mergeable"], &reply.value()["mergeable_state"]), (&json!(true), &json!("clean")));
    assert_eq!(reply.value()["mergeable_state"], json!(state(&c)));
    // The required `ci` re-run, in progress: still mergeable, but blocked, as GraphQL says.
    c.commit(WRITER, run(30, 2, "ci", None)).unwrap();
    let reply = rest(&c, "2").0;
    assert_eq!((&reply.value()["mergeable"], &reply.value()["mergeable_state"]), (&json!(true), &json!("blocked")));
    assert_eq!(reply.value()["mergeable_state"], json!(state(&c)));
    // A conflict at a newer base tip: false and dirty.
    c.push("refs/heads/main", oid(6));
    merged(&mut c, 6, MergeabilityResult::Conflict { paths: Default::default() });
    let reply = rest(&c, "2").0;
    assert_eq!((&reply.value()["mergeable"], &reply.value()["mergeable_state"]), (&json!(false), &json!("dirty")));
    assert_eq!(reply.value()["mergeable_state"], json!(state(&c)));
    // The base moves past the record: null again, and the ask names the new tip.
    c.push("refs/heads/main", oid(7));
    let (reply, asks) = rest(&c, "2");
    assert_eq!((&reply.value()["mergeable"], &reply.value()["mergeable_state"]), (&json!(null), &json!("unknown")));
    assert_eq!(asks.single.get(&IssueNumber(2)), Some(&(oid(7), oid(2))));
}

/// BF-77's token half (`decisions/DECISIONS.md`, "`app-bot`"): `POST /repos/{o}/{r}/issues` plans `createIssue`'s
/// `OpenIssue` from GHES's body and renders the pinned `issue` with `Location` from `&Acked`; and a status an App sets
/// names its bot account, which renders as GitHub's `github-actions[bot]`.
#[test]
fn rest_issue_create_and_a_bot_status_render_ghes_shapes() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::plan_create_issue;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let body = json!({ "title": "from rest", "body": "b", "labels": ["BUG"], "assignees": ["alice"] });
    let op = plan_create_issue(&c.repo(0, &h, &dir), &body).unwrap();
    let IssueOp::OpenIssue { labels, assignees, .. } = &op else { panic!("{op:?}") };
    assert_eq!((labels.len(), assignees.as_slice()), (1, &[AccountId(DbId(WRITER))][..]), "by name and login");
    // A numeric title is GHES's `oneOf`; what `createIssue` refuses, or a name the repository lacks, is 422.
    let IssueOp::OpenIssue { title, .. } = plan_create_issue(&c.repo(0, &h, &dir), &json!({ "title": 7 })).unwrap()
    else {
        panic!()
    };
    assert_eq!(&*title, "7");
    for bad in [
        json!({}),
        json!({ "title": "t", "milestone": 1 }),
        json!({ "title": "t", "labels": ["nope"] }),
        json!({ "title": "t", "assignee": "nobody" }),
    ] {
        assert_eq!(plan_create_issue(&c.repo(0, &h, &dir), &bad).unwrap_err().status, 422, "{bad}");
    }
    let out = c.commit(WRITER, op).unwrap();
    let mut logins: std::collections::BTreeMap<i64, String> =
        [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned()), (READER, "bob".to_owned())].into();
    let app = graftyard_identity::stateless::ACTIONS_APP;
    logins.insert(app.bot().0.0, "github-actions[bot]".into());
    let hosted = HostedDir { home: Some(dir.home()), logins, ..Default::default() };
    let render =
        |what: What| Render { host: h.name().to_owned(), isolation: false, dir: hosted.clone(), what, doc: None };
    let m = &c.members[0];
    let reply = render_ok(&render(What::IssueCreated), &ack(out), &m.core, &m.meta).reply();
    assert_eq!(reply.status, 201);
    let v = reply.value();
    assert_eq!((v["number"].clone(), v["title"].clone()), (json!(4), json!("from rest")));
    assert_eq!((v["user"]["login"].clone(), v["assignees"][0]["login"].clone()), (json!("alice"), json!("alice")));
    assert_eq!(v["labels"][0]["name"], "bug");
    assert_eq!(
        reply.headers.iter().find(|(k, _)| *k == "location").map(|(_, l)| l.as_str()),
        Some("https://ghes.example.com/api/v3/repos/o/r/issues/4")
    );
    keep_rest_as("issue-created", "POST", "/repos/{owner}/{repo}/issues", &reply);
    // An installation token without `issues: write`: GitHub's 403.
    let forbidden = render_err(&render(What::IssueCreated), &IssueErr::Forbidden).reply();
    assert_eq!(
        (forbidden.status, forbidden.value()["message"].clone()),
        (403, json!("Resource not accessible by integration"))
    );

    // The Actions App's status, as `decide` commits it for a `GITHUB_TOKEN` with `statuses: write`.
    let st = StatusUpdate {
        id: StatusId(DbId(20)),
        sha: oid(2),
        context: "bf77".into(),
        state: StatusState::Success,
        target_url: None,
        description: None,
        creator: app.bot(),
    };
    c.entry(EntryBody::Events(vec![graftyard_git::repo::RepoEvent::Status(st)]), TierSet::METADATA);
    let m = &c.members[0];
    let sha = oid(2);
    let reply =
        render_ok(&render(What::StatusCreated { sha, id: 20 }), &ack(IssueOut::Id(DbId(20))), &m.core, &m.meta).reply();
    assert_eq!(reply.status, 201);
    let creator = reply.value()["creator"].clone();
    assert_eq!(creator["login"], "github-actions[bot]");
    assert_eq!((creator["id"].clone(), creator["type"].clone()), (json!(2), json!("Bot")));
    assert_eq!(creator["html_url"], "https://ghes.example.com/apps/github-actions");
    assert_eq!(creator["url"], "https://ghes.example.com/api/v3/users/github-actions%5Bbot%5D");
    let node = NodeId::parse(creator["node_id"].as_str().unwrap()).unwrap();
    assert_eq!((node.ty, node.id()), (NodeType::Bot, 2));
    keep_rest_as("status-created-bot", "POST", "/repos/{owner}/{repo}/statuses/{sha}", &reply);
    // A user's status keeps a user's `simple-user`.
    let r = c.repo(0, &h, &dir);
    let user = list_commit_statuses(&r, &sha.hex(), Page::parse("per_page=100")).value().clone();
    let mine = user.as_array().unwrap().iter().find(|s| s["context"] == "jenkins").unwrap();
    assert_eq!((mine["creator"]["login"].clone(), mine["creator"]["type"].clone()), (json!("alice"), json!("User")));
}

/// F264: `POST /repos/{o}/{r}/pulls` plans the `OpenPr` GraphQL `createPullRequest` plans for the same head and base,
/// with Renovate's `owner:branch` head, and renders the pinned `pull-request` with `Location` from `&Acked`. Its
/// refusals are GHES's 422s, and a second create for the same head and base names "A pull request already exists",
/// which Renovate reads as one.
#[test]
fn rest_pull_create_is_create_pull_request_s_command_and_renders_the_pull_request() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::plan_create_pull;
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/f", oid(2));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    let (h, dir) = (host(), Dir::new(WRITER));
    let body = json!({ "title": "Update left-pad", "head": "o:f", "base": "main", "body": "b", "draft": false });
    let op = plan_create_pull(&c.repo(0, &h, &dir), &body).unwrap();
    // GraphQL's command for the same request, planned by `createPullRequest`.
    let q =
        r#"mutation($input: CreatePullRequestInput!) { createPullRequest(input: $input) { pullRequest { number } } }"#;
    let id = NodeId::top(NodeType::Repository, REPO.0.0).encode();
    let vars = json!({ "input": { "repositoryId": id, "headRefName": "f", "baseRefName": "main", "title": "Update left-pad",
        "body": "b" } });
    let gql = plan(&Request::parse(q, vars.as_object().cloned(), None).unwrap(), &c.repo(0, &h, &dir)).unwrap();
    assert_eq!(gql.plan, Plan::Issue(Box::new(op.clone())), "the same OpenPr as createPullRequest");
    let refused = |b: Value| plan_create_pull(&c.repo(0, &h, &dir), &b).unwrap_err();
    for (bad, field) in [
        (json!({ "title": "t", "base": "main" }), "head"),
        (json!({ "title": "t", "head": "f" }), "base"),
        (json!({ "head": "f", "base": "main" }), "title"),
        (json!({ "title": "t", "head": "nope", "base": "main" }), "head"),
        (json!({ "title": "t", "head": "f", "base": "nope" }), "base"),
        (json!({ "title": "t", "head": "stranger:f", "base": "main" }), "head"),
        (json!({ "head": "f", "base": "main", "issue": 1 }), "issue"),
    ] {
        let r = refused(bad.clone());
        assert_eq!((r.status, r.value()["errors"][0]["field"].clone()), (422, json!(field)), "{bad}");
    }
    let out = c.commit(WRITER, op.clone()).unwrap();
    let hosted = HostedDir {
        home: Some(dir.home()),
        logins: [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned())].into(),
        ..Default::default()
    };
    let render =
        Render { host: h.name().to_owned(), isolation: false, dir: hosted, what: What::PullCreated, doc: None };
    let m = &c.members[0];
    let reply = render_ok(&render, &ack(out), &m.core, &m.meta).reply();
    assert_eq!(reply.status, 201);
    let v = reply.value();
    assert_eq!((&v["number"], &v["title"], &v["state"]), (&json!(1), &json!("Update left-pad"), &json!("open")));
    assert_eq!(
        (&v["head"]["ref"], &v["head"]["sha"], &v["base"]["ref"]),
        (&json!("f"), &json!(oid(2).hex()), &json!("main"))
    );
    assert_eq!(v["user"]["login"], "alice");
    assert_eq!(
        reply.headers.iter().find(|(k, _)| *k == "location").map(|(_, l)| l.as_str()),
        Some("https://ghes.example.com/api/v3/repos/o/r/pulls/1")
    );
    keep_rest_as("pull-created", "POST", "/repos/{owner}/{repo}/pulls", &reply);
    // The same head and base again: `decide` refuses `Exists`, rendered as GitHub's text Renovate looks for.
    let again = c.commit(WRITER, op).unwrap_err();
    let dup = render_err(&render, &again).reply();
    assert_eq!(dup.status, 422);
    assert!(dup.value()["errors"][0]["message"].as_str().unwrap().starts_with("A pull request already exists"));
    keep_rest_as("pull-create-exists", "POST", "/repos/{owner}/{repo}/pulls", &dup);
    let forbidden = render_err(&render, &IssueErr::Forbidden).reply();
    assert_eq!(forbidden.status, 403);
    keep_rest_as("pull-create-forbidden", "POST", "/repos/{owner}/{repo}/pulls", &forbidden);
}

/// REST `GET pulls/{n}/files`: the git cache's diff (`/ui/diff`) as GHES `diff-entry` items with their URLs at the
/// pull request's head, 30 a page by default and `per_page` at most 100, with `Link` while more remain; the base and
/// head it reads are the pull request's, and an issue's number or a missing one is 404.
#[test]
fn rest_pull_files_pages_the_git_cache_s_diff_as_diff_entries() {
    use graftyard_api::ui::{pull_shas, rest_files};
    let c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let (base, head) = pull_shas(&r, "2").unwrap();
    assert_eq!((base, head), (oid(1), oid(2)), "pull request 2 is f onto main");
    assert!(pull_shas(&r, "1").is_none(), "issue 1 is not a pull request");
    let entry = |i: usize| {
        json!({ "sha": oid(3).hex(), "filename": format!("src/f {i}.rs"), "status": "modified", "additions": 2,
            "deletions": 1, "changes": 3, "patch": "@@ -1 +1,2 @@\n-a\n+b\n+c" })
    };
    let shard = json!({ "files": (0..75).map(entry).collect::<Vec<_>>(), "truncated": false });
    let first = rest_files(&r, "2", head, &shard, "");
    assert_eq!(first.status, 200);
    let items = first.value().as_array().unwrap();
    assert_eq!(items.len(), 30);
    let f = &items[0];
    assert_eq!(f["filename"], "src/f 0.rs");
    let at = head.hex();
    assert_eq!(f["blob_url"], format!("https://ghes.example.com/o/r/blob/{at}/src/f%200.rs"));
    assert_eq!(f["raw_url"], format!("https://ghes.example.com/o/r/raw/{at}/src/f%200.rs"));
    assert_eq!(f["contents_url"], format!("https://ghes.example.com/api/v3/repos/o/r/contents/src/f%200.rs?ref={at}"));
    keep_rest("pull-files", "/repos/{owner}/{repo}/pulls/{pull_number}/files", &first);
    let link = next(&first).expect("a next page");
    assert!(link.contains("/pulls/2/files?") && link.contains("page=2"), "{link}");
    let last = rest_files(&r, "2", head, &shard, "per_page=50&page=2");
    let items = last.value().as_array().unwrap();
    assert_eq!((items.len(), &items[0]["filename"]), (25, &json!("src/f 50.rs")));
    assert_eq!(next(&last), None, "the last page has no next");
    let many = json!({ "files": (0..150).map(entry).collect::<Vec<_>>(), "truncated": false });
    let max = rest_files(&r, "2", head, &many, "per_page=500");
    assert_eq!(max.value().as_array().unwrap().len(), 100, "per_page is at most 100");
}

/// F264's note: a repository with no `RepoSettings` row (made without settings) names REST's default branch on
/// GraphQL too, so Renovate does not read it as empty; a row's own default branch wins once written.
#[test]
fn default_branch_ref_without_settings_is_rest_s_default_branch() {
    use graftyard_api::repos::full_repository;
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/dev", oid(3));
    let (h, dir) = (host(), Dir::new(WRITER));
    let q = r#"query { repository(owner: "o", name: "r") { defaultBranchRef { name target { oid } } } }"#;
    let ask = |c: &Chain| query(&Request::parse(q, None, None).unwrap(), Some(&c.repo(0, &h, &dir)));
    let rest = full_repository(&c.repo(0, &h, &dir))["default_branch"].clone();
    assert_eq!(rest, json!("main"));
    assert_eq!(
        ask(&c)["data"]["repository"]["defaultBranchRef"],
        json!({ "name": rest, "target": { "oid": oid(1).hex() } })
    );
    c.commit(OWNER, IssueOp::Settings(RepoSettings { default_branch: name("refs/heads/dev"), ..settings() })).unwrap();
    let rest = full_repository(&c.repo(0, &h, &dir))["default_branch"].clone();
    assert_eq!(rest, json!("dev"));
    assert_eq!(
        ask(&c)["data"]["repository"]["defaultBranchRef"],
        json!({ "name": rest, "target": { "oid": oid(3).hex() } })
    );
}

/// F137: `POST /repos/{o}/{r}/issues/{n}/comments` plans `addComment`'s `Comment` on an issue or a pull request's
/// conversation and renders the pinned `issue-comment` with `Location` from `&Acked`. A missing item is 404 and a
/// missing `body` 422, before any commit.
#[test]
fn rest_issue_comment_create_renders_the_issue_comment() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::plan_create_issue_comment;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let hosted =
        HostedDir { home: Some(dir.home()), logins: [(WRITER, "alice".to_owned())].into(), ..Default::default() };
    let render = |n| Render {
        host: h.name().to_owned(),
        isolation: false,
        dir: hosted.clone(),
        what: What::IssueCommentCreated { n },
        doc: None,
    };
    for bad in [json!({}), json!({ "body": 7 })] {
        let e = plan_create_issue_comment(&c.repo(0, &h, &dir), "1", &bad).unwrap_err();
        assert_eq!((e.status, e.value()["errors"][0]["field"].clone()), (422, json!("body")), "{bad}");
    }
    for missing in ["99", "x"] {
        assert_eq!(
            plan_create_issue_comment(&c.repo(0, &h, &dir), missing, &json!({ "body": "b" })).unwrap_err().status,
            404
        );
    }
    // Issue 1 has bob's comment; pull request 2 has none. Each new comment is on its own item, after the others.
    for (n, kind, count) in [(1u32, "issues", 2), (2, "pull", 1)] {
        let op =
            plan_create_issue_comment(&c.repo(0, &h, &dir), &n.to_string(), &json!({ "body": "from rest" })).unwrap();
        let out = c.commit(WRITER, op).unwrap();
        let IssueOut::Id(id) = out else { panic!("{out:?}") };
        let m = &c.members[0];
        let reply = render_ok(&render(n), &ack(out), &m.core, &m.meta).reply();
        assert_eq!(reply.status, 201);
        let v = reply.value();
        assert_eq!(
            (v["id"].clone(), v["body"].clone(), v["user"]["login"].clone()),
            (json!(id.0), json!("from rest"), json!("alice"))
        );
        let url = format!("https://ghes.example.com/api/v3/repos/o/r/issues/comments/{}", id.0);
        assert_eq!(
            (v["url"].as_str(), v["issue_url"].clone()),
            (Some(url.as_str()), json!(format!("https://ghes.example.com/api/v3/repos/o/r/issues/{n}")))
        );
        assert_eq!(v["html_url"], format!("https://ghes.example.com/o/r/{kind}/{n}#issuecomment-{}", id.0));
        assert_eq!(reply.headers.iter().find(|(k, _)| *k == "location").map(|(_, l)| l.as_str()), Some(url.as_str()));
        let list = list_issue_comments(&c.repo(0, &h, &dir), &n.to_string(), "").value().clone();
        assert_eq!((list.as_array().unwrap().len(), list[count - 1]["id"].clone()), (count, json!(id.0)), "{n}");
        keep_rest_as(
            &format!("issue-comment-created-{n}"),
            "POST",
            "/repos/{owner}/{repo}/issues/{issue_number}/comments",
            &reply,
        );
    }
    let forbidden = render_err(&render(1), &IssueErr::Forbidden).reply();
    assert_eq!(
        (forbidden.status, forbidden.value()["message"].clone()),
        (403, json!("Resource not accessible by integration"))
    );
    assert_eq!(render_err(&render(1), &IssueErr::Invalid("a body")).reply().status, 422);
}

/// F20's REST assignment: `POST .../assignees` adds and answers 201 with the issue, `DELETE` removes and answers 200,
/// an assignees-only `PATCH` replaces the set, and a login no account claims is dropped, as GHES 3.22 drops it. A
/// `PATCH` that sets any other field is not this route.
#[test]
fn rest_assignees_add_remove_and_replace_render_the_issue() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_ok};
    use graftyard_api::rest::plan_issue_assignees;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let (alice, bob) = (AccountId(DbId(WRITER)), AccountId(DbId(READER)));
    let plan = |c: &Chain, m: &str, body: Value| plan_issue_assignees(&c.repo(0, &h, &dir), m, "1", &body);
    // A reader is dropped by `decide`, as GHES drops an assignee without push access.
    let op = plan(&c, "POST", json!({ "assignees": ["bob"] })).unwrap().unwrap();
    c.commit(WRITER, op).unwrap();
    assert_eq!(c.repo(0, &h, &dir).assignees_of(IssueNumber(1)), [alice]);
    c.collaborator(READER, graftyard_identity::RepoPermission::Write);
    assert!(plan(&c, "PATCH", json!({ "title": "t", "assignees": ["bob"] })).is_none());
    assert_eq!(plan_issue_assignees(&c.repo(0, &h, &dir), "POST", "99", &json!({})).unwrap().unwrap_err().status, 404);
    // Issue 1 opened with alice. `POST` of bob and an unknown login adds bob only.
    let op = plan(&c, "POST", json!({ "assignees": ["bob", "nobody"] })).unwrap().unwrap();
    let IssueOp::Assign { add, remove, .. } = &op else { panic!("{op:?}") };
    assert_eq!((add.as_slice(), remove.as_slice()), (&[bob][..], &[][..]));
    // `PATCH` with only `assignees` replaces: bob added, alice removed.
    let op2 = plan(&c, "PATCH", json!({ "assignees": [{ "login": "bob" }] })).unwrap().unwrap();
    let IssueOp::Assign { add, remove, .. } = &op2 else { panic!("{op2:?}") };
    assert_eq!((add.as_slice(), remove.as_slice()), (&[bob][..], &[alice][..]));
    let out = c.commit(WRITER, op).unwrap();
    let logins: std::collections::BTreeMap<i64, String> =
        [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned()), (READER, "bob".to_owned())].into();
    let hosted = HostedDir { home: Some(dir.home()), logins, ..Default::default() };
    let render =
        |what: What| Render { host: h.name().to_owned(), isolation: false, dir: hosted.clone(), what, doc: None };
    let m = &c.members[0];
    let reply = render_ok(&render(What::IssueAssigned { n: 1, created: true }), &ack(out), &m.core, &m.meta).reply();
    assert_eq!(reply.status, 201);
    let mut got: Vec<String> =
        reply.value()["assignees"].as_array().unwrap().iter().map(|a| a["login"].as_str().unwrap().into()).collect();
    got.sort();
    assert_eq!(got, ["alice", "bob"]);
    keep_rest_as("issue-assignees-added", "POST", "/repos/{owner}/{repo}/issues/{issue_number}/assignees", &reply);
    // `DELETE` of alice: 200, bob alone.
    let op = plan(&c, "DELETE", json!({ "assignees": ["alice"] })).unwrap().unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let reply = render_ok(&render(What::IssueAssigned { n: 1, created: false }), &ack(out), &m.core, &m.meta).reply();
    assert_eq!((reply.status, reply.value()["assignees"].as_array().unwrap().len()), (200, 1));
    assert_eq!(reply.value()["assignee"]["login"], "bob");
}

/// The directory the edge builds for AM3-WP6's documents (`agent_reads`): the owner's and the install's `Authz` folds,
/// and the logins it read, with `graftyard-agent[bot]`'s when `bot`.
fn agent_dir(c: &Chain, bot: bool) -> graftyard_api::hosted::HostedDir {
    let (owner, install) = c.folds();
    let mut logins: std::collections::BTreeMap<i64, String> =
        [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned()), (READER, "bob".to_owned())].into();
    if bot {
        logins.insert(-AGENT, "graftyard-agent[bot]".into());
    }
    let home = Some(Dir::new(WRITER).home());
    graftyard_api::hosted::HostedDir { home, authz: Some(owner), install: Some(install), logins, ..Default::default() }
}

fn over<'a>(c: &'a Chain, h: &'a Host, d: &'a graftyard_api::hosted::HostedDir) -> Repo<'a> {
    Repo { host: h, at: d.home.clone().unwrap(), core: &c.members[0].core, meta: &c.members[0].meta, dir: d }
}

const SUGGESTED: &str = "query($caps: [RepositorySuggestedActorFilter!]!, $q: String, $names: String, $first: Int,
    $after: String) { repository(owner: \"o\", name: \"r\") { suggestedActors(capabilities: $caps, query: $q,
    loginNames: $names, first: $first, after: $after) { totalCount pageInfo { hasNextPage endCursor }
    nodes { login __typename ... on Bot { id databaseId url resourcePath } ... on User { id } }
    edges { cursor node { login } } } } }";

/// `suggestedActors` over `c` as the edge reads it, and the logins it lists, in order.
fn suggested(c: &Chain, vars: Value) -> (Value, Vec<String>) {
    let (h, d) = (host(), agent_dir(c, false));
    let r = over(c, &h, &d);
    let req = Request::parse(SUGGESTED, vars.as_object().cloned(), None).unwrap();
    let v = query(&req, Some(&r));
    assert!(v.get("errors").is_none(), "{v}");
    let logins = v["data"]["repository"]["suggestedActors"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["login"].as_str().unwrap().to_owned())
        .collect();
    (v, logins)
}

/// AM3-WP6 (journey A3 step 1): `suggestedActors(capabilities: [CAN_BE_ASSIGNED])` lists the writers and
/// `graftyard-agent`'s bot exactly where `Assign`'s `decide` keeps it: in-repo only with `graftyard-workspace`
/// installed too, under `Fork` with `graftyard-agent` alone. A reader is never listed; `query` and `loginNames`
/// filter by login, and the connection pages with `first` and `after` and serves `edges`.
#[test]
fn suggested_actors_lists_writers_and_the_agent_only_where_decide_keeps_it() {
    use graftyard_identity::WorkspaceMode::{Fork, InRepo};
    let caps = json!({ "caps": ["CAN_BE_ASSIGNED"], "first": 100 });
    let bot = AccountId(DbId(-AGENT));
    // No agent App: the owner and the writer; bob reads only.
    let mut c = seeded();
    assert_eq!(suggested(&c, caps.clone()).1, ["alice", "o"]);
    // Both Apps installed in-repo: the bot first, as a `Bot`.
    c.agents(true, InRepo);
    let (v, logins) = suggested(&c, caps.clone());
    keep(
        "am3-wp6-suggested-actors",
        &Doc { name: "SuggestedActors".into(), query: SUGGESTED.into(), variables: None },
        &caps.as_object().cloned(),
        &v,
    );
    assert_eq!(logins, ["graftyard-agent", "alice", "o"]);
    let s = &v["data"]["repository"]["suggestedActors"];
    let b = &s["nodes"][0];
    assert_eq!((b["__typename"].clone(), b["databaseId"].clone()), (json!("Bot"), json!(AGENT)));
    assert_eq!(b["id"], NodeId::top(NodeType::Bot, AGENT).encode());
    assert_eq!(
        (b["url"].as_str(), b["resourcePath"].as_str()),
        (Some("https://ghes.example.com/apps/graftyard-agent"), Some("/apps/graftyard-agent"))
    );
    assert_eq!((s["totalCount"].clone(), s["edges"][2]["node"]["login"].clone()), (json!(3), json!("o")));
    // A reader made a writer is listed.
    c.collaborator(READER, graftyard_identity::RepoPermission::Write);
    assert_eq!(suggested(&c, caps.clone()).1, ["graftyard-agent", "alice", "bob", "o"]);
    // `query` is a login prefix, case-insensitive; `loginNames` names logins, a bot's with or without `[bot]`.
    assert_eq!(suggested(&c, json!({ "caps": ["CAN_BE_ASSIGNED"], "q": "AL" })).1, ["alice"]);
    assert_eq!(suggested(&c, json!({ "caps": ["CAN_BE_ASSIGNED"], "q": "graf" })).1, ["graftyard-agent"]);
    let names = json!({ "caps": ["CAN_BE_ASSIGNED"], "names": "o, graftyard-agent[bot]" });
    assert_eq!(suggested(&c, names).1, ["graftyard-agent", "o"]);
    // `CAN_BE_AUTHOR` alone lists no one rather than guess.
    let (v, none) = suggested(&c, json!({ "caps": ["CAN_BE_AUTHOR"] }));
    assert_eq!((none.len(), v["data"]["repository"]["suggestedActors"]["totalCount"].clone()), (0, json!(0)));
    // `first` and `after` page; the edge cursor and `endCursor` continue from the same place.
    let (v, one) = suggested(&c, json!({ "caps": ["CAN_BE_ASSIGNED"], "first": 1 }));
    let page = &v["data"]["repository"]["suggestedActors"];
    assert_eq!((one, page["pageInfo"]["hasNextPage"].clone()), (vec!["graftyard-agent".to_owned()], json!(true)));
    assert_eq!(page["edges"][0]["cursor"], page["pageInfo"]["endCursor"]);
    let after = json!({ "caps": ["CAN_BE_ASSIGNED"], "first": 2, "after": page["pageInfo"]["endCursor"] });
    assert_eq!(suggested(&c, after).1, ["alice", "bob"]);
    let q = SUGGESTED
        .replace("$first: Int,", "$first: Int, $last: Int,")
        .replace("first: $first,", "first: $first, last: $last,");
    let r = (host(), agent_dir(&c, false));
    let vars = json!({ "caps": ["CAN_BE_ASSIGNED"], "last": 2 }).as_object().cloned();
    let v = query(&Request::parse(&q, vars, None).unwrap(), Some(&over(&c, &r.0, &r.1)));
    let tail: Vec<&str> = v["data"]["repository"]["suggestedActors"]["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["node"]["login"].as_str().unwrap())
        .collect();
    assert_eq!(tail, ["bob", "o"], "{v}");

    // `graftyard-workspace` not installed in-repo: no bot listed, and `decide` drops the bot's add.
    let mut c = seeded();
    c.agents(false, InRepo);
    assert_eq!(suggested(&c, caps.clone()).1, ["alice", "o"]);
    let assign = IssueOp::Assign { n: IssueNumber(1), add: smallvec![bot], remove: SmallVec::new() };
    c.commit(WRITER, assign.clone()).unwrap();
    assert_eq!(c.repo(0, &host(), &Dir::new(WRITER)).assignees_of(IssueNumber(1)), [AccountId(DbId(WRITER))]);
    // Under `Fork`, `graftyard-agent` alone: listed, and `decide` keeps the add.
    let mut c = seeded();
    c.agents(false, Fork);
    assert_eq!(suggested(&c, caps).1, ["graftyard-agent", "alice", "o"]);
    c.commit(WRITER, assign).unwrap();
    assert!(c.repo(0, &host(), &Dir::new(WRITER)).assignees_of(IssueNumber(1)).contains(&bot));
}

/// AM3-WP6: `replaceActorsForAssignable` makes the issue's assignees exactly the actors it names, by login or id, as
/// one `Assign`; its payload renders from `&Acked`, `assignees` without the bot (a `UserConnection`) and
/// `assignedActors` with it, as a `Bot`. `agentAssignment` is served on it and on `addAssigneesToAssignable` only for
/// what Graftyard honours, and every other value is refused UNPROCESSABLE before anything commits.
#[test]
fn replace_actors_for_assignable_assigns_the_agent_and_agent_assignment_serves_only_what_graftyard_honours() {
    let mut c = seeded();
    c.agents(true, graftyard_identity::WorkspaceMode::InRepo);
    let (h, alice, bot) = (host(), AccountId(DbId(WRITER)), AccountId(DbId(-AGENT)));
    let dir = Dir::new(WRITER);
    let (issue_id, repo_id) = {
        let r = c.repo(0, &h, &dir);
        let id = NodeId::scoped(NodeType::Issue, REPO, r.item(IssueNumber(1)).unwrap().row.id.0).encode();
        (id, NodeId::top(NodeType::Repository, REPO.0.0).encode())
    };
    let q = |field: &str, select: &str| {
        let mut ty = field.to_owned();
        ty[..1].make_ascii_uppercase();
        format!("mutation($input: {ty}Input!) {{ {field}(input: $input) {{ clientMutationId {select} }} }}")
    };
    let sel = "assignable { ... on Issue { assignees(first: 10) { nodes { login } } assignedActors(first: 10) {
        totalCount nodes { __typename ... on Bot { login id } ... on User { login } } } } }";
    let replace = q("replaceActorsForAssignable", sel);
    let planned = |c: &Chain, doc: &str, input: Value| {
        let d = agent_dir(c, false);
        let r = over(c, &h, &d);
        plan(&Request::parse(doc, json!({ "input": input }).as_object().cloned(), None).unwrap(), &r)
    };
    // The edge resolved `graftyard-agent[bot]` into the directory (`agent_reads`); the assignment the client may send.
    let input = json!({ "assignableId": issue_id, "actorLogins": ["graftyard-agent[bot]"], "agentAssignment":
        { "targetRepositoryId": repo_id, "baseRef": "main", "customInstructions": "", "customAgent": null } });
    let mut d = agent_dir(&c, false);
    d.logins.insert(-AGENT, "graftyard-agent[bot]".into());
    let p = {
        let r = over(&c, &h, &d);
        plan(&Request::parse(&replace, json!({ "input": input }).as_object().cloned(), None).unwrap(), &r).unwrap()
    };
    let Plan::Issue(op) = p.plan.clone() else { panic!() };
    assert_eq!(*op, IssueOp::Assign { n: IssueNumber(1), add: smallvec![bot], remove: smallvec![alice] });
    let acked = ack(c.commit(WRITER, *op).unwrap());
    // The leader renders with the edge's directory as it crosses the binding: no install fold, the bot's login.
    let mut leader = agent_dir(&c, true);
    leader.install = None;
    let vars = json!({ "input": input }).as_object().cloned();
    let reply = render(&Request::parse(&replace, vars.clone(), None).unwrap(), &p, &acked, &over(&c, &h, &leader));
    assert!(reply.get("errors").is_none(), "{reply}");
    keep(
        "am3-wp6-replace-actors",
        &Doc { name: "ReplaceActors".into(), query: replace.clone(), variables: None },
        &vars,
        &reply,
    );
    let a = &reply["data"]["replaceActorsForAssignable"]["assignable"];
    assert_eq!(a["assignees"]["nodes"], json!([]), "a bot is no `User`");
    assert_eq!(a["assignedActors"]["totalCount"], 1);
    let b = &a["assignedActors"]["nodes"][0];
    assert_eq!((b["__typename"].as_str(), b["login"].as_str()), (Some("Bot"), Some("graftyard-agent")));
    assert_eq!(b["id"], NodeId::top(NodeType::Bot, AGENT).encode());
    // Back to alice by her `User` id: the bot is removed, as GHES replaces the set.
    let back = json!({ "assignableId": issue_id, "actorIds": [NodeId::top(NodeType::User, WRITER).encode()] });
    let Plan::Issue(op) = planned(&c, &replace, back).unwrap().plan else { panic!() };
    assert_eq!(*op, IssueOp::Assign { n: IssueNumber(1), add: smallvec![alice], remove: smallvec![bot] });
    c.commit(WRITER, *op).unwrap();
    assert_eq!(c.repo(0, &h, &dir).assignees_of(IssueNumber(1)), [alice]);
    // A login no account claims is NOT_FOUND, before any commit.
    let ghost = json!({ "assignableId": issue_id, "actorLogins": ["nobody"] });
    assert_eq!(planned(&c, &replace, ghost).unwrap_err()["errors"][0]["type"], "NOT_FOUND");

    // `agentAssignment`: each value Graftyard cannot honour is refused by name, on both mutations.
    let bot_id = NodeId::top(NodeType::Bot, AGENT).encode();
    let other = NodeId::top(NodeType::Repository, 99).encode();
    let add = q("addAssigneesToAssignable", "assignable { ... on Issue { number } }");
    for (assignment, why) in [
        (json!({ "targetRepositoryId": other }), "agentAssignment.targetRepositoryId is not served"),
        (json!({ "baseRef": "dev" }), "agentAssignment.baseRef is not served"),
        (json!({ "customAgent": "reviewer" }), "agentAssignment.customAgent is not served"),
        (json!({ "customInstructions": "be brief" }), "agentAssignment.customInstructions is not served"),
        (json!({ "model": "x" }), "agentAssignment.model is not served"),
    ] {
        for (doc, ids) in [(&replace, "actorIds"), (&add, "assigneeIds")] {
            let input = json!({ "assignableId": issue_id, ids: [bot_id], "agentAssignment": assignment });
            let e = planned(&c, doc, input).unwrap_err();
            assert_eq!(
                (e["errors"][0]["type"].as_str(), e["errors"][0]["message"].as_str()),
                (Some("UNPROCESSABLE"), Some(why)),
                "{doc}"
            );
        }
    }
    // An assignment that assigns no agent is refused; with the bot's id it plans the add.
    let input = json!({ "assignableId": issue_id, "assigneeIds": [NodeId::top(NodeType::User, WRITER).encode()],
        "agentAssignment": {} });
    let e = planned(&c, &add, input).unwrap_err();
    assert_eq!(e["errors"][0]["message"], "agentAssignment needs graftyard-agent[bot] among the assignees");
    let input = json!({ "assignableId": issue_id, "assigneeIds": [bot_id], "agentAssignment": { "baseRef": "main" } });
    let Plan::Issue(op) = planned(&c, &add, input).unwrap().plan else { panic!() };
    assert_eq!(*op, IssueOp::Assign { n: IssueNumber(1), add: smallvec![bot], remove: SmallVec::new() });
    // Where `decide` would drop the bot (`graftyard-workspace` not installed in-repo), the assignment is refused.
    let mut bare = seeded();
    bare.agents(false, graftyard_identity::WorkspaceMode::InRepo);
    let input = json!({ "assignableId": issue_id, "assigneeIds": [bot_id], "agentAssignment": {} });
    assert_eq!(planned(&bare, &add, input).unwrap_err()["errors"][0]["type"], "UNPROCESSABLE");
}

/// F141: an issue `PATCH` whose body names exactly one of `title` and `body` is one title or body `Change`, and its 200
/// is the issue after the entry. Two fields, `state`, or an assignees-only body are not this route (M4-WP4's atomic
/// update and F20's assignment own them), so a two-field `PATCH` never splits into commands that are not atomic.
#[test]
fn rest_issue_patch_of_one_field_is_one_change() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_ok};
    use graftyard_api::rest::plan_issue_edit;
    use graftyard_git::issues::IssueChange;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let plan = |c: &Chain, n: &str, body: Value| plan_issue_edit(&c.repo(0, &h, &dir), n, &body);
    for multi in [
        json!({ "title": "t", "body": "b" }),
        json!({ "state": "closed" }),
        json!({ "title": "t", "state": "closed" }),
        json!({ "assignees": ["bob"] }),
        json!({}),
        json!("title"),
    ] {
        assert!(plan(&c, "1", multi.clone()).is_none(), "{multi}");
    }
    assert_eq!(plan(&c, "99", json!({ "body": "b" })).unwrap().unwrap_err().status, 404);
    assert_eq!(plan(&c, "1", json!({ "title": ["t"] })).unwrap().unwrap_err().status, 422);
    let IssueOp::Change { change: IssueChange::Title(t), .. } = plan(&c, "1", json!({ "title": 42 })).unwrap().unwrap()
    else {
        panic!("a numeric title is a title change")
    };
    assert_eq!(&*t, "42");
    let IssueOp::Change { change: IssueChange::Body(b), .. } = plan(&c, "1", json!({ "body": null })).unwrap().unwrap()
    else {
        panic!("a null body clears it")
    };
    assert_eq!(&*b, "");
    // The issue's author, a reader, edits its body: committed, and the 200 renders the new body.
    let op = plan(&c, "1", json!({ "body": "steps, again" })).unwrap().unwrap();
    let out = c.commit(READER, op).unwrap();
    let logins: std::collections::BTreeMap<i64, String> =
        [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned()), (READER, "bob".to_owned())].into();
    let hosted = HostedDir { home: Some(dir.home()), logins, ..Default::default() };
    let render = Render {
        host: h.name().to_owned(),
        isolation: false,
        dir: hosted,
        what: What::IssueAssigned { n: 1, created: false },
        doc: None,
    };
    let m = &c.members[0];
    let reply = render_ok(&render, &ack(out), &m.core, &m.meta).reply();
    assert_eq!(
        (reply.status, reply.value()["body"].clone(), reply.value()["title"].clone()),
        (200, json!("steps, again"), json!("it breaks"))
    );
    keep_rest_as("issue-patched", "PATCH", "/repos/{owner}/{repo}/issues/{issue_number}", &reply);
}

/// F137's REST edits: a multi-field `PATCH /issues/{n}` is one `Edit` whose 200 is the issue after the entry, a single
/// `title` is the `Change` it always was, a comment `PATCH` answers 200 with the comment and `DELETE` 204, a lock
/// answers 204 with the issue routes' errors, and `GET .../assignees/{login}` is 204 only for a write-or-more account.
#[test]
fn rest_issue_edits_commit_and_render_as_ghes_does() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::{
        check_assignee, get_issue, plan_delete_issue_comment, plan_edit_issue_comment, plan_issue_lock,
        plan_issue_update,
    };
    use graftyard_git::issues::{IssueChange, LockReason};
    use graftyard_identity::RepoPermission;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let logins: std::collections::BTreeMap<i64, String> =
        [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned()), (READER, "bob".to_owned())].into();
    let hosted = HostedDir { home: Some(dir.home()), logins, ..Default::default() };
    let render =
        |what: What| Render { host: h.name().to_owned(), isolation: false, dir: hosted.clone(), what, doc: None };

    // A single title is the `Change` it always was; title with state is one `Edit`.
    let op = plan_issue_update(&c.repo(0, &h, &dir), "1", &json!({ "title": "t" })).unwrap();
    assert!(matches!(op, IssueOp::Change { change: IssueChange::Title(_), .. }), "{op:?}");
    assert_eq!(plan_issue_update(&c.repo(0, &h, &dir), "99", &json!({ "title": "t" })).unwrap_err().status, 404);
    for bad in [json!({ "title": ["x"] }), json!({ "labels": ["nope"] }), json!({ "state": "shut" })] {
        assert_eq!(plan_issue_update(&c.repo(0, &h, &dir), "1", &bad).unwrap_err().status, 422, "{bad}");
    }
    // `state: open` on an open issue changes nothing, so title plus that state is still the one `Change`.
    let op = plan_issue_update(&c.repo(0, &h, &dir), "1", &json!({ "title": "t", "state": "open" })).unwrap();
    assert!(matches!(op, IssueOp::Change { .. }), "{op:?}");
    let body = json!({ "title": "renamed", "body": "new steps", "state": "closed", "state_reason": "not_planned",
        "labels": [], "assignees": ["alice", "nobody"] });
    let op = plan_issue_update(&c.repo(0, &h, &dir), "1", &body).unwrap();
    assert!(matches!(op, IssueOp::Edit { .. }), "{op:?}");
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let reply = render_ok(&render(What::IssueUpdated { n: 1 }), &ack(out), &m.core, &m.meta).reply();
    assert_eq!(reply.status, 200);
    let v = reply.value();
    assert_eq!(
        (v["title"].clone(), v["body"].clone(), v["state"].clone(), v["state_reason"].clone()),
        (json!("renamed"), json!("new steps"), json!("closed"), json!("not_planned"))
    );
    assert_eq!((v["labels"].clone(), v["assignees"][0]["login"].clone()), (json!([]), json!("alice")));
    assert_eq!(v["assignees"].as_array().unwrap().len(), 1);
    keep_rest_as("issue-updated", "PATCH", "/repos/{owner}/{repo}/issues/{issue_number}", &reply);
    let e = render_err(&render(What::IssueUpdated { n: 1 }), &IssueErr::Forbidden).reply();
    assert_eq!((e.status, e.value()["message"].clone()), (403, json!("Resource not accessible by integration")));

    // A lock with no reason locks; `DELETE` unlocks; an unknown reason is 422.
    for (lock, body, locked) in
        [(true, json!({}), true), (false, Value::Null, false), (true, json!({ "lock_reason": "spam" }), true)]
    {
        let op = plan_issue_lock(&c.repo(0, &h, &dir), "1", lock, &body).unwrap();
        let out = c.commit(WRITER, op).unwrap();
        let m = &c.members[0];
        let reply = render_ok(&render(What::IssueLocked), &ack(out), &m.core, &m.meta).reply();
        assert_eq!(reply.status, 204);
        assert_eq!(get_issue(&c.repo(0, &h, &dir), "1").value()["locked"], json!(locked), "{lock} {body}");
    }
    let op = plan_issue_lock(&c.repo(0, &h, &dir), "1", true, &json!({})).unwrap();
    assert!(matches!(op, IssueOp::Change { change: IssueChange::Locked(Some(LockReason::Unspecified)), .. }));
    assert_eq!(
        plan_issue_lock(&c.repo(0, &h, &dir), "1", true, &json!({ "lock_reason": "x" })).unwrap_err().status,
        422
    );
    assert_eq!(plan_issue_lock(&c.repo(0, &h, &dir), "99", false, &Value::Null).unwrap_err().status, 404);
    // A refused lock is the issue routes' 403 and 422, never a release's `tag_name`.
    let e = render_err(&render(What::IssueLocked), &IssueErr::Forbidden).reply();
    assert_eq!(
        (e.status, e.value()["documentation_url"].as_str().map(|d| d.contains("lock-an-issue"))),
        (403, Some(true))
    );
    let e = render_err(&render(What::IssueLocked), &IssueErr::Invalid("x")).reply();
    assert_eq!((e.status, e.value().get("errors")), (422, None));

    // Bob's "me too" on issue 1: `PATCH` answers 200 with the edited comment, `DELETE` 204, then both are 404.
    let list = list_issue_comments(&c.repo(0, &h, &dir), "1", "").value().clone();
    let cid = list[0]["id"].as_i64().unwrap().to_string();
    let e = plan_edit_issue_comment(&c.repo(0, &h, &dir), &cid, &json!({})).unwrap_err();
    assert_eq!((e.status, e.value()["errors"][0]["code"].clone()), (422, json!("missing_field")));
    let op = plan_edit_issue_comment(&c.repo(0, &h, &dir), &cid, &json!({ "body": "me too, edited" })).unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let id = cid.parse().unwrap();
    let reply = render_ok(&render(What::IssueCommentUpdated { id }), &ack(out), &m.core, &m.meta).reply();
    assert_eq!(
        (reply.status, reply.value()["body"].clone(), reply.value()["id"].clone()),
        (200, json!("me too, edited"), json!(id))
    );
    keep_rest_as("issue-comment-updated", "PATCH", "/repos/{owner}/{repo}/issues/comments/{comment_id}", &reply);
    let op = plan_delete_issue_comment(&c.repo(0, &h, &dir), &cid).unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    assert_eq!(render_ok(&render(What::Deleted), &ack(out), &m.core, &m.meta).reply().status, 204);
    assert_eq!(plan_delete_issue_comment(&c.repo(0, &h, &dir), &cid).unwrap_err().status, 404);
    assert_eq!(plan_edit_issue_comment(&c.repo(0, &h, &dir), &cid, &json!({ "body": "b" })).unwrap_err().status, 404);
    assert_eq!(list_issue_comments(&c.repo(0, &h, &dir), "1", "").value(), &json!([]));

    // A write-or-more account can be assigned; a reader, a login no account claims, or a missing issue is 404.
    let r = c.repo(0, &h, &dir);
    for (n, perm, want) in [
        ("1", Some(RepoPermission::Write), 204),
        ("1", Some(RepoPermission::Admin), 204),
        ("1", Some(RepoPermission::Read), 404),
        ("1", None, 404),
        ("99", Some(RepoPermission::Write), 404),
    ] {
        assert_eq!(check_assignee(&r, n, perm).status, want, "{n} {perm:?}");
    }
}

/// F137's label routes: `GET labels/{name}` finds the label in any case and percent-encoded, `PATCH` renames,
/// recolors and clears in one `DefineLabel` of its id and answers 200 with the label after the entry, a taken
/// `new_name` is gh's `already_exists`, `DELETE` answers 204 and the name is then 404, and `GET assignees/{login}` is
/// 204 only for a write-or-more account. A refused delete names its own route's documentation, never a release's.
#[test]
fn rest_label_routes_and_route_docs_render_as_ghes_does() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::{
        ISSUE_COMMENT_DELETE_DOC, LABEL_DELETE_DOC, check_repo_assignee, get_label, plan_delete_label,
        plan_update_label,
    };
    use graftyard_identity::RepoPermission;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let hosted = HostedDir { home: Some(dir.home()), ..Default::default() };
    let render = |what: What, doc: Option<&str>| Render {
        host: h.name().to_owned(),
        isolation: false,
        dir: hosted.clone(),
        what,
        doc: doc.map(Into::into),
    };
    c.commit(
        WRITER,
        IssueOp::DefineLabel {
            id: None,
            name: LabelName("good first issue".into()),
            color: [0, 0x80, 0],
            description: Some("start here".into()),
        },
    )
    .unwrap();
    let got = get_label(&c.repo(0, &h, &dir), "Good%20First%20Issue");
    assert_eq!((got.status, got.value()["name"].clone()), (200, json!("good first issue")));
    keep_rest("label-get", "/repos/{owner}/{repo}/labels/{name}", &got);
    assert_eq!(get_label(&c.repo(0, &h, &dir), "nope").status, 404);

    // A partial body keeps what it leaves out; an empty description clears it.
    let op = plan_update_label(&c.repo(0, &h, &dir), "good%20first%20issue", &json!({ "color": "ff0000" })).unwrap();
    let IssueOp::DefineLabel { id: Some(_), name, color, description } = &op else { panic!("{op:?}") };
    assert_eq!((&*name.0, *color, description.as_deref()), ("good first issue", [0xff, 0, 0], Some("start here")));
    let bug = plan_delete_label(&c.repo(0, &h, &dir), "bug").map(|op| match op {
        IssueOp::DeleteLabel { id } => id,
        o => panic!("{o:?}"),
    });
    let bug = bug.unwrap();
    let op = plan_update_label(
        &c.repo(0, &h, &dir),
        "good%20first%20issue",
        &json!({ "new_name": "starter", "description": "" }),
    )
    .unwrap();
    let IssueOp::DefineLabel { id: Some(starter), name, color, description } = op.clone() else { panic!() };
    assert_eq!((&*name.0, color, description), ("starter", [0, 0x80, 0], None));
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let reply = render_ok(&render(What::LabelUpdated { id: starter.0.0 }, None), &ack(out), &m.core, &m.meta).reply();
    assert_eq!(reply.status, 200);
    assert_eq!((reply.value()["name"].clone(), reply.value()["description"].clone()), (json!("starter"), json!(null)));
    keep_rest_as("label-updated", "PATCH", "/repos/{owner}/{repo}/labels/{name}", &reply);
    assert_eq!(get_label(&c.repo(0, &h, &dir), "good%20first%20issue").status, 404, "renamed away");
    for bad in [json!({ "color": "red" }), json!({ "new_name": "" }), json!({ "description": 7 })] {
        assert_eq!(plan_update_label(&c.repo(0, &h, &dir), "bug", &bad).unwrap_err().status, 422, "{bad}");
    }
    assert_eq!(plan_update_label(&c.repo(0, &h, &dir), "nope", &json!({})).unwrap_err().status, 404);
    // Renaming `bug` to `STARTER` is taken: gh's `already_exists`, with the update's documentation.
    let op = plan_update_label(&c.repo(0, &h, &dir), "bug", &json!({ "new_name": "STARTER" })).unwrap();
    let e = c.commit(WRITER, op).unwrap_err();
    let taken = render_err(&render(What::LabelUpdated { id: bug.0.0 }, None), &e).reply();
    assert_eq!((taken.status, taken.value()["errors"][0]["code"].clone()), (422, json!("already_exists")));
    assert!(taken.value()["documentation_url"].as_str().unwrap().ends_with("#update-a-label"));

    // `DELETE`: 204, then 404.
    let op = plan_delete_label(&c.repo(0, &h, &dir), "STARTER").unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    assert_eq!(
        render_ok(&render(What::Deleted, Some(LABEL_DELETE_DOC)), &ack(out), &m.core, &m.meta).reply().status,
        204
    );
    assert_eq!(plan_delete_label(&c.repo(0, &h, &dir), "starter").unwrap_err().status, 404);

    // A refused delete keeps its status and message and names its route's page; without a doc, the releases page as
    // before. 401, 404 and 503 keep the API root's.
    let docs = "https://docs.github.com/enterprise-server@3.22";
    for (doc, want) in [
        (Some(LABEL_DELETE_DOC), format!("{docs}/rest/issues/labels#delete-a-label")),
        (Some(ISSUE_COMMENT_DELETE_DOC), format!("{docs}/rest/issues/comments#delete-an-issue-comment")),
        (None, format!("{docs}/rest/releases/releases")),
    ] {
        let e = render_err(&render(What::Deleted, doc), &IssueErr::Forbidden).reply();
        let before = render_err(&render(What::Deleted, None), &IssueErr::Forbidden).reply();
        assert_eq!((e.status, &e.value()["message"]), (before.status, &before.value()["message"]), "{doc:?}");
        assert_eq!(e.value()["documentation_url"], json!(want), "{doc:?}");
        for root in [IssueErr::NotFound, IssueErr::Unavailable] {
            let e = render_err(&render(What::Deleted, doc), &root).reply();
            assert_eq!(
                e.value()["documentation_url"],
                render_err(&render(What::Deleted, None), &root).reply().value()["documentation_url"]
            );
        }
    }

    // An edge older than the field sent no `doc`; a member reads it as `None`.
    let old: Render = serde_json::from_value(
        json!({ "host": "h", "isolation": false, "dir": HostedDir::default(), "what": "Deleted" }),
    )
    .unwrap();
    assert_eq!(old.doc, None);
    assert!(serde_json::to_value(render(What::Deleted, None)).unwrap().get("doc").is_none(), "no doc, the same bytes");

    for (perm, want) in [
        (Some(RepoPermission::Admin), 204),
        (Some(RepoPermission::Write), 204),
        (Some(RepoPermission::Triage), 404),
        (Some(RepoPermission::Read), 404),
        (None, 404),
    ] {
        assert_eq!(check_repo_assignee(perm).status, want, "{perm:?}");
    }
}

/// Milestones (format 32.37): a create is 201 with `Location` and the pinned `milestone`; a partial `PATCH` keeps what
/// it leaves out, and closing stamps `closed_at`; an issue `PATCH` that names `milestone` plans one 32.37 command with
/// the rest of the body, and `issue_json` then renders the milestone with its counts, which move when the issue
/// closes; the list filters and sorts; a taken title is `already_exists`; a delete is 204 and clears the issue's
/// `milestone`, and a refused one names its route's page. An issue with no milestone renders `null` as before.
#[test]
fn rest_milestones_render_as_ghes_does() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::{
        MILESTONE_DELETE_DOC, get_issue, get_milestone, list_milestones, milestone_labels, plan_create_issue,
        plan_create_milestone, plan_delete_milestone, plan_issue_update, plan_update_milestone, split_milestone,
        with_milestone,
    };
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let logins: std::collections::BTreeMap<i64, String> =
        [(OWNER, "o".to_owned()), (WRITER, "alice".to_owned()), (READER, "bob".to_owned())].into();
    let hosted = HostedDir { home: Some(dir.home()), logins, ..Default::default() };
    let render = |what: What, doc: Option<&str>| Render {
        host: h.name().to_owned(),
        isolation: false,
        dir: hosted.clone(),
        what,
        doc: doc.map(Into::into),
    };
    let before = get_issue(&c.repo(0, &h, &dir), "1");
    assert_eq!(before.value()["milestone"], json!(null), "no milestone, no row");

    for bad in [
        json!({}),
        json!({ "title": " " }),
        json!({ "title": "x", "state": "done" }),
        json!({ "title": "x", "due_on": "tomorrow" }),
    ] {
        assert_eq!(plan_create_milestone(&bad).unwrap_err().status, 422, "{bad}");
    }
    let op = plan_create_milestone(&json!({ "title": "v1.0", "description": "first",
        "due_on": "2026-12-01T00:00:00Z" }))
    .unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let created = render_ok(&render(What::MilestoneSaved { created: true }, None), &ack(out), &m.core, &m.meta).reply();
    assert_eq!(created.status, 201);
    let v = created.value();
    assert_eq!((v["number"].clone(), v["state"].clone(), v["title"].clone()), (json!(1), json!("open"), json!("v1.0")));
    assert_eq!((v["due_on"].clone(), v["creator"]["login"].clone()), (json!("2026-12-01T00:00:00Z"), json!("alice")));
    assert_eq!(created.header("location"), Some("https://ghes.example.com/api/v3/repos/o/r/milestones/1"));
    assert!(v["node_id"].as_str().unwrap().starts_with("MI_"), "{v}");
    keep_rest_as("milestone-created", "POST", "/repos/{owner}/{repo}/milestones", &created);
    // The owner's milestone: no other row names the owner, so the directory reads its login from this row.
    c.commit(OWNER, plan_create_milestone(&json!({ "title": "v2.0" })).unwrap()).unwrap();
    let named = graftyard_api::hosted::accounts(&c.members[0].core, &c.members[0].meta);
    assert!(named.contains(&AccountId(DbId(OWNER))), "a milestone's creator is named: {named:?}");
    // A taken title, in any case: `already_exists`.
    let e = c.commit(WRITER, plan_create_milestone(&json!({ "title": "V1.0" })).unwrap()).unwrap_err();
    let taken = render_err(&render(What::MilestoneSaved { created: true }, None), &e).reply();
    assert_eq!((taken.status, taken.value()["errors"][0]["code"].clone()), (422, json!("already_exists")));
    let e = c.commit(READER, plan_create_milestone(&json!({ "title": "v3" })).unwrap()).unwrap_err();
    assert_eq!(render_err(&render(What::MilestoneSaved { created: true }, None), &e).reply().status, 403);

    // An issue `PATCH` with `milestone` and a title: one command with the rest of the body; `milestone` alone is a
    // `SetMilestone`; a number no milestone has is 422.
    let plan = |c: &Chain, n: &str, body: Value| {
        let (rest, m) = split_milestone(&c.repo(0, &h, &dir), &body)?;
        plan_issue_update(&c.repo(0, &h, &dir), n, &rest).map(|op| with_milestone(op, m.expect("a milestone")))
    };
    assert_eq!(split_milestone(&c.repo(0, &h, &dir), &json!({ "milestone": 9 })).unwrap_err().status, 422);
    assert_eq!(split_milestone(&c.repo(0, &h, &dir), &json!({ "title": "t" })).unwrap().1, None);
    let op = plan(&c, "1", json!({ "milestone": "1" })).unwrap();
    assert_eq!(op, IssueOp::SetMilestone { n: IssueNumber(1), milestone: Some(1) });
    let op = plan(&c, "1", json!({ "title": "renamed", "milestone": 1 })).unwrap();
    assert!(matches!(&op, IssueOp::EditWithMilestone { milestone: Some(1), changes, .. } if changes.len() == 1));
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let reply = render_ok(&render(What::IssueUpdated { n: 1 }, None), &ack(out), &m.core, &m.meta).reply();
    let v = reply.value();
    assert_eq!((v["title"].clone(), v["milestone"]["number"].clone()), (json!("renamed"), json!(1)));
    assert_eq!((v["milestone"]["open_issues"].clone(), v["milestone"]["closed_issues"].clone()), (json!(1), json!(0)));
    keep_rest_as("issue-with-milestone", "PATCH", "/repos/{owner}/{repo}/issues/{issue_number}", &reply);
    // A create with a milestone, and the closed issue 3 joining it: the counts follow each issue's state.
    let (rest, m) = split_milestone(&c.repo(0, &h, &dir), &json!({ "title": "new", "milestone": 1 })).unwrap();
    let op = with_milestone(plan_create_issue(&c.repo(0, &h, &dir), &rest).unwrap(), m.unwrap());
    assert!(matches!(op, IssueOp::OpenIssueWithMilestone { milestone: 1, .. }), "{op:?}");
    c.commit(WRITER, op).unwrap();
    c.commit(WRITER, plan(&c, "3", json!({ "milestone": 1 })).unwrap()).unwrap();
    let got = get_milestone(&c.repo(0, &h, &dir), "1");
    assert_eq!((got.value()["open_issues"].clone(), got.value()["closed_issues"].clone()), (json!(2), json!(1)));
    keep_rest("milestone-get", "/repos/{owner}/{repo}/milestones/{milestone_number}", &got);
    c.commit(WRITER, IssueOp::Close { n: IssueNumber(1) }).unwrap();
    let got = get_milestone(&c.repo(0, &h, &dir), "1");
    assert_eq!((got.value()["open_issues"].clone(), got.value()["closed_issues"].clone()), (json!(1), json!(2)));
    // The labels of its issues: issue 1's `bug`, once.
    let labels = milestone_labels(&c.repo(0, &h, &dir), "1", "");
    let names: Vec<Value> = labels.value().as_array().unwrap().iter().map(|l| l["name"].clone()).collect();
    assert_eq!(names, vec![json!("bug")]);
    keep_rest("milestone-labels", "/repos/{owner}/{repo}/milestones/{milestone_number}/labels", &labels);
    assert_eq!(milestone_labels(&c.repo(0, &h, &dir), "9", "").status, 404);

    // A partial `PATCH` keeps the description and due date; closing stamps `closed_at`.
    let op = plan_update_milestone(&c.repo(0, &h, &dir), "1", &json!({ "state": "closed" })).unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    let saved = render_ok(&render(What::MilestoneSaved { created: false }, None), &ack(out), &m.core, &m.meta).reply();
    let v = saved.value();
    assert_eq!(saved.status, 200);
    assert_eq!((v["state"].clone(), v["description"].clone()), (json!("closed"), json!("first")));
    assert_eq!(v["due_on"], json!("2026-12-01T00:00:00Z"));
    assert!(v["closed_at"].is_string(), "{v}");
    keep_rest_as("milestone-updated", "PATCH", "/repos/{owner}/{repo}/milestones/{milestone_number}", &saved);
    assert_eq!(plan_update_milestone(&c.repo(0, &h, &dir), "9", &json!({})).unwrap_err().status, 404);

    // The list: open by default, `all` sorted by due date with none last, `desc` reversed.
    let numbers = |q: &str| -> Vec<Value> {
        let l = list_milestones(&c.repo(0, &h, &dir), q);
        l.value().as_array().unwrap().iter().map(|m| m["number"].clone()).collect()
    };
    assert_eq!(numbers(""), vec![json!(2)]);
    assert_eq!(numbers("state=closed"), vec![json!(1)]);
    assert_eq!(numbers("state=all"), vec![json!(1), json!(2)]);
    assert_eq!(numbers("state=all&direction=desc"), vec![json!(2), json!(1)]);
    keep_rest(
        "milestones-list",
        "/repos/{owner}/{repo}/milestones",
        &list_milestones(&c.repo(0, &h, &dir), "state=all"),
    );

    // A delete: 204, and the issue's `milestone` is `null` again; a refused one names its route's page.
    let e = render_err(&render(What::Deleted, Some(MILESTONE_DELETE_DOC)), &IssueErr::Forbidden).reply();
    assert!(e.value()["documentation_url"].as_str().unwrap().ends_with("/rest/issues/milestones#delete-a-milestone"));
    let op = plan_delete_milestone(&c.repo(0, &h, &dir), "1").unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let m = &c.members[0];
    assert_eq!(
        render_ok(&render(What::Deleted, Some(MILESTONE_DELETE_DOC)), &ack(out), &m.core, &m.meta).reply().status,
        204
    );
    assert_eq!(get_milestone(&c.repo(0, &h, &dir), "1").status, 404);
    assert_eq!(get_issue(&c.repo(0, &h, &dir), "1").value()["milestone"], json!(null));
    assert_eq!(plan_delete_milestone(&c.repo(0, &h, &dir), "1").unwrap_err().status, 404);
}

/// Milestones head 2 (32.37): gh's own milestone documents (`gh/RepositoryMilestoneList-1.json`,
/// `RepositoryMilestoneByNumber-1.json`, `IssueByNumber-5.json`, `PullRequestByNumber-5.json`) read the rows REST
/// writes; `Repository.milestones` and `milestone` are `undefinedField` until 32.37 is enabled; and an App with only
/// `pull_requests: write` creates and deletes a milestone, as GHES 3.22's App permissions page lists those routes
/// under "Pull requests" as well as "Issues".
#[test]
fn graphql_milestones_read_what_rest_wrote_and_a_pull_requests_app_writes_them() {
    use graftyard_api::hosted::HostedDir;
    use graftyard_api::rest::{plan_create_milestone, plan_delete_milestone};
    use graftyard_identity::Access::{Read, Write};
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    for t in ["v1.0", "v2.0", "v3.0"] {
        c.commit(WRITER, plan_create_milestone(&json!({ "title": t, "due_on": "2026-12-01T00:00:00Z" })).unwrap())
            .unwrap();
    }
    c.commit(WRITER, plan_create_milestone(&json!({ "title": "old", "state": "closed" })).unwrap()).unwrap();
    // Issue 1 in milestone 2 and the pull request in milestone 3, so a reply that reads another row differs.
    c.commit(WRITER, IssueOp::SetMilestone { n: IssueNumber(1), milestone: Some(2) }).unwrap();
    c.commit(WRITER, IssueOp::SetMilestone { n: IssueNumber(2), milestone: Some(3) }).unwrap();
    let r = c.repo(0, &h, &dir);

    let d = doc("RepositoryMilestoneList-1");
    let v = ask(&r, &d, d.variables.clone());
    assert!(v.get("errors").is_none(), "{v}");
    let open = &v["data"]["repository"]["milestones"];
    let titles: Vec<&Value> = open["nodes"].as_array().unwrap().iter().map(|m| &m["title"]).collect();
    assert_eq!(titles, vec!["v1.0", "v2.0", "v3.0"], "OPEN only, by number");
    assert_eq!(open["pageInfo"]["hasNextPage"], json!(false));
    keep("milestones-open", &d, &d.variables, &v);
    let id = open["nodes"][1]["id"].as_str().unwrap();
    assert!(id.starts_with("MI_"), "{id}");
    // `states` both ways, a page of one, and the page after it.
    let list = |args: &str| {
        let q = format!(
            "{{ repository(owner: \"o\", name: \"r\") {{ milestones({args}) {{ totalCount nodes {{ number state closed }} pageInfo {{ hasNextPage endCursor }} }} }} }}"
        );
        query(&Request::parse(&q, None, None).unwrap(), Some(&r))["data"]["repository"]["milestones"].clone()
    };
    let numbers = |m: &Value| -> Vec<u64> {
        m["nodes"].as_array().unwrap().iter().map(|n| n["number"].as_u64().unwrap()).collect()
    };
    assert_eq!(numbers(&list("states: [CLOSED]")), vec![4]);
    assert_eq!(list("states: [CLOSED]")["nodes"][0]["state"], json!("CLOSED"));
    assert_eq!(numbers(&list("first: 10")), vec![1, 2, 3, 4], "no states: every state");
    let page = list("states: [OPEN], first: 2");
    assert_eq!(
        (numbers(&page), page["totalCount"].clone(), page["pageInfo"]["hasNextPage"].clone()),
        (vec![1, 2], json!(3), json!(true))
    );
    let after = page["pageInfo"]["endCursor"].as_str().unwrap();
    assert_eq!(numbers(&list(&format!("states: [OPEN], first: 2, after: \"{after}\""))), vec![3]);
    // An order or a title query gh does not send is refused, never answered in another order.
    let refused = query(
        &Request::parse("{ repository(owner: \"o\", name: \"r\") { milestones(orderBy: {field: DUE_DATE, direction: ASC}) { totalCount } } }", None, None)
            .unwrap(),
        Some(&r),
    );
    assert!(refused["errors"][0]["message"].as_str().unwrap().contains("orderBy"), "{refused}");

    // `milestone(number:)`: gh's `issue list -m 1` resolves the number to a title; an unknown number is `null`.
    let d = doc("RepositoryMilestoneByNumber-1");
    let mut vars = d.variables.clone().unwrap();
    vars.insert("number".into(), json!(3));
    let v = ask(&r, &d, Some(vars.clone()));
    assert_eq!(v["data"]["repository"]["milestone"]["title"], json!("v3.0"), "{v}");
    keep("milestone-by-number", &d, &Some(vars.clone()), &v);
    vars.insert("number".into(), json!(9));
    let v = ask(&r, &d, Some(vars));
    assert!(v.get("errors").is_none() && v["data"]["repository"]["milestone"].is_null(), "{v}");

    // An issue's and a pull request's milestone, as `gh issue edit` and `gh pr edit` read it; issue 3 has none.
    let d = doc("IssueByNumber-5");
    let v = ask(&r, &d, d.variables.clone());
    let m = &v["data"]["repository"]["issue"]["milestone"];
    assert_eq!(
        (m["number"].clone(), m["title"].clone(), m["dueOn"].clone()),
        (json!(2), json!("v2.0"), json!("2026-12-01T00:00:00Z"))
    );
    assert_eq!(m["description"], json!(null));
    keep("issue-milestone", &d, &d.variables, &v);
    let d = doc("PullRequestByNumber-5");
    let vars = with_ids(&d, &r);
    let v = ask(&r, &d, vars.clone());
    assert_eq!(v["data"]["repository"]["pullRequest"]["milestone"]["title"], json!("v3.0"), "{v}");
    keep("pull-milestone", &d, &vars, &v);
    let none = query(
        &Request::parse(
            "{ repository(owner: \"o\", name: \"r\") { issue(number: 3) { milestone { title } } } }",
            None,
            None,
        )
        .unwrap(),
        Some(&r),
    );
    assert_eq!(none["data"]["repository"]["issue"]["milestone"], json!(null));

    // Before 32.37 the edge's directory says so: the repository's milestone fields are not served at all.
    let off = HostedDir { home: Some(dir.home()), ..Default::default() };
    let r_off = graftyard_api::view::Repo { dir: &off, ..c.repo(0, &h, &dir) };
    let d = doc("RepositoryMilestoneList-1");
    let v = ask(&r_off, &d, d.variables.clone());
    assert_eq!(v["errors"][0]["type"], json!("undefinedField"), "{v}");
    let on = HostedDir { milestones: true, ..off.clone() };
    let v = ask(&graftyard_api::view::Repo { dir: &on, ..c.repo(0, &h, &dir) }, &d, d.variables.clone());
    assert!(v.get("errors").is_none(), "{v}");
    drop(r);

    // An App with only `pull_requests: write` creates and deletes a milestone, created by its bot; one with only
    // `contents: write` is refused 403, and one with `issues: read` too.
    let prs = c.install_app(500, &[("pull_requests", Write), ("metadata", Read)]);
    let Ok(IssueOut::Id(_)) = c.commit_as(&prs, plan_create_milestone(&json!({ "title": "app" })).unwrap()) else {
        panic!("a pull_requests App creates a milestone")
    };
    let made = graftyard_git::tiers::milestone(&c.members[0].meta, 5).unwrap();
    assert_eq!(made.creator, Some(graftyard_identity::AppId(DbId(500)).bot()), "the App's bot created it");
    let op = plan_delete_milestone(&c.repo(0, &h, &dir), "5").unwrap();
    assert_eq!(c.commit_as(&prs, op), Ok(IssueOut::Done));
    for (app, perms) in
        [(600, [("contents", Write), ("metadata", Read)]), (700, [("issues", Read), ("pull_requests", Read)])]
    {
        let p = c.install_app(app, &perms);
        assert_eq!(
            c.commit_as(&p, plan_create_milestone(&json!({ "title": "no" })).unwrap()),
            Err(IssueErr::Forbidden),
            "{perms:?}"
        );
    }
}

/// F149 (32.37): gh's milestone writes, its own documents as fixtures. `gh issue edit -m` (`IssueUpdate-1`, with
/// `--remove-milestone` and `-t -b -m`), `gh pr edit -m` (`PullRequestUpdate-1`), `gh pr create -m`'s second
/// mutation (`PullRequestCreateMetadata-1`) and `gh issue create -m` (`IssueCreate-1`) plan `SetMilestone`,
/// `EditWithMilestone` and `OpenIssueWithMilestone`, commit, and render from `&Acked`. Before 32.37, `milestoneId` is
/// refused as not served and `updateIssue` is `undefinedField`, as on main.
#[test]
fn gh_milestone_writes_commit_the_32_37_commands() {
    use graftyard_api::hosted::HostedDir;
    use graftyard_api::rest::plan_create_milestone;
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    for t in ["v1.0", "v2.0"] {
        c.commit(WRITER, plan_create_milestone(&json!({ "title": t })).unwrap()).unwrap();
    }
    let mi = |c: &Chain, n: u32| {
        let id = graftyard_git::tiers::milestone(&c.members[0].meta, n).unwrap().id;
        NodeId::scoped(NodeType::Milestone, REPO, id.0).encode()
    };
    let (m1, m2) = (mi(&c, 1), mi(&c, 2));
    let at = |c: &Chain, n: u32| graftyard_git::tiers::issue_milestone(&c.members[0].meta, IssueNumber(n));
    // Plans gh's document with its variables' ids replaced, commits it as the writer, and returns the planned op and
    // the rendered reply.
    let run = |c: &mut Chain, f: &str, input: Value| -> (IssueOp, Value) {
        let d = doc(f);
        let vars = json!({ "input": input }).as_object().cloned();
        let (planned, op) = {
            let r = c.repo(0, &h, &dir);
            let req = Request::parse(&d.query, vars.clone(), None).unwrap();
            assert_eq!(route(&req).unwrap(), Some(Target::Id(REPO.0.0)), "{f}");
            let p = plan(&req, &r).unwrap();
            let Plan::Issue(op) = p.plan.clone() else { panic!() };
            (p, *op)
        };
        let out = c.commit(WRITER, op.clone()).unwrap();
        let r = c.repo(0, &h, &dir);
        let reply = render(&Request::parse(&d.query, vars.clone(), None).unwrap(), &planned, &ack(out), &r);
        assert!(reply.get("errors").is_none(), "{f}: {reply}");
        keep(&format!("{f}-milestone"), &d, &vars, &reply);
        (op, reply)
    };
    let issue =
        NodeId::scoped(NodeType::Issue, REPO, c.repo(0, &h, &dir).item(IssueNumber(1)).unwrap().row.id.0).encode();
    let pull = NodeId::scoped(NodeType::PullRequest, REPO, c.repo(0, &h, &dir).item(IssueNumber(2)).unwrap().row.id.0)
        .encode();

    // `gh issue edit 1 -m v2.0`: milestone 2 by its node id, which holds its id, not its number.
    let (op, reply) = run(&mut c, "IssueUpdate-1", json!({ "id": issue, "milestoneId": m2 }));
    assert_eq!(op, IssueOp::SetMilestone { n: IssueNumber(1), milestone: Some(2) });
    assert_eq!((at(&c, 1), reply["data"]["updateIssue"]["__typename"].clone()), (Some(2), json!("UpdateIssuePayload")));
    // `gh issue edit 1 -t X -b Y -m v1.0`: one command, title, body and milestone together.
    let (op, _) = run(&mut c, "IssueUpdate-1", json!({ "id": issue, "title": "X", "body": "Y", "milestoneId": m1 }));
    assert!(
        matches!(&op, IssueOp::EditWithMilestone { milestone: Some(1), changes, .. } if changes.len() == 2),
        "{op:?}"
    );
    let it = c.repo(0, &h, &dir).item(IssueNumber(1)).unwrap();
    assert_eq!((&*it.row.title, &*it.row.body, at(&c, 1)), ("X", "Y", Some(1)));
    // `gh issue edit 1 --remove-milestone`.
    let (op, _) = run(&mut c, "IssueUpdate-1", json!({ "id": issue, "milestoneId": null }));
    assert_eq!((op, at(&c, 1)), (IssueOp::SetMilestone { n: IssueNumber(1), milestone: None }, None));
    // `gh issue edit 1 -t W -b V` without a milestone is one `Edit`; `-t Z` alone the title change gh sends without
    // a milestone, and `UpdateIssuePayload.issue` is the issue after it.
    let (op, _) = run(&mut c, "IssueUpdate-1", json!({ "id": issue, "title": "W", "body": "V" }));
    assert!(matches!(&op, IssueOp::Edit { changes, .. } if changes.len() == 2), "{op:?}");
    let it = c.repo(0, &h, &dir).item(IssueNumber(1)).unwrap();
    assert_eq!((&*it.row.title, &*it.row.body), ("W", "V"));
    let (op, _) = run(&mut c, "IssueUpdate-1", json!({ "id": issue, "title": "Z" }));
    assert!(matches!(op, IssueOp::Change { .. }), "{op:?}");
    let q = "mutation($input: UpdateIssueInput!) { updateIssue(input: $input) { issue { number title milestone { title } } } }";
    let vars = json!({ "input": { "id": issue, "milestoneId": m2 } }).as_object().cloned();
    let planned = plan(&Request::parse(q, vars.clone(), None).unwrap(), &c.repo(0, &h, &dir)).unwrap();
    let Plan::Issue(op) = planned.plan.clone() else { panic!() };
    let out = c.commit(WRITER, *op).unwrap();
    let reply = render(&Request::parse(q, vars, None).unwrap(), &planned, &ack(out), &c.repo(0, &h, &dir));
    let i = &reply["data"]["updateIssue"]["issue"];
    assert_eq!(
        (i["number"].clone(), i["title"].clone(), i["milestone"]["title"].clone()),
        (json!(1), json!("Z"), json!("v2.0"))
    );

    // `gh pr edit 2 -m v1.0`, `-t X -m v2.0`, and `gh pr create -m`'s `PullRequestCreateMetadata`.
    let (op, reply) = run(&mut c, "PullRequestUpdate-1", json!({ "pullRequestId": pull, "milestoneId": m1 }));
    assert_eq!((op, at(&c, 2)), (IssueOp::SetMilestone { n: IssueNumber(2), milestone: Some(1) }, Some(1)));
    assert_eq!(reply["data"]["updatePullRequest"]["__typename"], json!("UpdatePullRequestPayload"));
    let (op, _) = run(&mut c, "PullRequestUpdate-1", json!({ "pullRequestId": pull, "title": "X", "milestoneId": m2 }));
    assert!(
        matches!(&op, IssueOp::EditWithMilestone { milestone: Some(2), changes, .. } if changes.len() == 1),
        "{op:?}"
    );
    assert_eq!((&*c.repo(0, &h, &dir).item(IssueNumber(2)).unwrap().row.title, at(&c, 2)), ("X", Some(2)));
    let (_, reply) = run(&mut c, "PullRequestCreateMetadata-1", json!({ "pullRequestId": pull, "milestoneId": null }));
    assert_eq!((at(&c, 2), reply["data"]["updatePullRequest"]["clientMutationId"].clone()), (None, json!(null)));

    // `gh issue create -t T -b B -m v2.0`: the issue and its milestone in one command.
    let repo = NodeId::top(NodeType::Repository, REPO.0.0).encode();
    let (op, reply) =
        run(&mut c, "IssueCreate-1", json!({ "repositoryId": repo, "title": "T", "body": "B", "milestoneId": m2 }));
    assert!(matches!(op, IssueOp::OpenIssueWithMilestone { milestone: 2, .. }), "{op:?}");
    let url = reply["data"]["createIssue"]["issue"]["url"].as_str().unwrap();
    let n: u32 = url.rsplit('/').next().unwrap().parse().unwrap();
    assert_eq!(at(&c, n), Some(2));

    // A milestone id of another repository, an issue id in `milestoneId`, or a deleted milestone: NOT_FOUND, nothing
    // planned. An issue's id in `updatePullRequest` and a pull request's in `updateIssue` are NOT_FOUND too.
    let r = c.repo(0, &h, &dir);
    let ask_plan = |f: &str, input: Value| {
        let d = doc(f);
        plan(&Request::parse(&d.query, json!({ "input": input }).as_object().cloned(), None).unwrap(), &r)
    };
    // Milestone 1's own id under another repository: it names no milestone here.
    let m1_id = graftyard_git::tiers::milestone(&c.members[0].meta, 1).unwrap().id.0;
    let elsewhere = NodeId::scoped(NodeType::Milestone, graftyard_types::RepoId(DbId(8)), m1_id).encode();
    for bad in [elsewhere, issue.clone(), NodeId::scoped(NodeType::Milestone, REPO, 999_999).encode()] {
        let e = ask_plan("IssueUpdate-1", json!({ "id": issue, "milestoneId": bad })).unwrap_err();
        assert_eq!(e["errors"][0]["type"], json!("NOT_FOUND"), "{e}");
    }
    assert_eq!(
        ask_plan("IssueUpdate-1", json!({ "id": pull, "milestoneId": null })).unwrap_err()["errors"][0]["type"],
        json!("NOT_FOUND")
    );
    assert_eq!(
        ask_plan("PullRequestUpdate-1", json!({ "pullRequestId": issue, "milestoneId": null })).unwrap_err()["errors"]
            [0]["type"],
        json!("NOT_FOUND")
    );
    // Labels on `updateIssue` stay refused, so nothing is half applied.
    let e = ask_plan("IssueUpdate-1", json!({ "id": issue, "labelIds": ["x"], "milestoneId": null })).unwrap_err();
    assert_eq!(e["errors"][0]["type"], json!("UNPROCESSABLE"), "{e}");
    drop(r);

    // Before 32.37: `milestoneId` is refused as not served, and `updateIssue` is no mutation the planner knows.
    let off = HostedDir { home: Some(dir.home()), ..Default::default() };
    let r = graftyard_api::view::Repo { dir: &off, ..c.repo(0, &h, &dir) };
    let ask_off = |f: &str, input: Value| {
        let d = doc(f);
        plan(&Request::parse(&d.query, json!({ "input": input }).as_object().cloned(), None).unwrap(), &r)
    };
    let e = ask_off("PullRequestUpdate-1", json!({ "pullRequestId": pull, "milestoneId": m1 })).unwrap_err();
    assert_eq!(e["errors"][0]["message"], json!("milestoneId is not served"), "{e}");
    let e = ask_off("IssueCreate-1", json!({ "repositoryId": repo, "title": "T", "milestoneId": m1 })).unwrap_err();
    assert_eq!(e["errors"][0]["message"], json!("milestoneId is not served"), "{e}");
    let e = ask_off("IssueUpdate-1", json!({ "id": issue, "title": "Q" })).unwrap_err();
    assert_eq!(e["errors"][0]["type"], json!("undefinedField"), "{e}");
}

/// Journey 3 (`design/DESIGN.md`, "Commit and read paths"): `gh label create bug` is a `DefineLabel` whose 201 is the
/// label the leader holds after the entry, a taken name answers gh's `already_exists`, and an issue opened with the
/// label is in `GET /repos/o/r/issues?labels=bug&sort=updated` from the next read, newest update first.
#[test]
fn journey_3_label_then_issue_then_both_lists() {
    use graftyard_api::rest::{label_created, label_refused, list_issues, plan_create_label};
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let op = plan_create_label(&json!({ "name": "triage", "color": "c2e0c6", "description": "" })).unwrap();
    let out = c.commit(WRITER, op).unwrap();
    let r = c.repo(0, &h, &dir);
    let created = label_created(&ack(out), &r);
    assert_eq!(created.status, 201);
    assert_eq!(created.value()["name"], "triage");
    assert_eq!(created.value()["color"], "c2e0c6");
    keep_rest_as("label-created", "POST", "/repos/{owner}/{repo}/labels", &created);
    drop(r);
    let again = c.commit(WRITER, plan_create_label(&json!({ "name": "Triage", "color": "000000" })).unwrap());
    let refused = label_refused(&again.unwrap_err());
    assert_eq!((refused.status, &refused.value()["errors"][0]["code"]), (422, &json!("already_exists")));
    assert_eq!(plan_create_label(&json!({ "name": "x", "color": "zz" })).unwrap_err().status, 422);

    // The `bug` label from `seeded` on a new issue, committed after #1 (labelled `bug` too).
    let bug = {
        let r = c.repo(0, &h, &dir);
        r.labels().into_iter().find(|(_, l)| &*l.name.0 == "bug").unwrap().0
    };
    let n = match c
        .commit(
            READER,
            IssueOp::OpenIssue {
                title: "labelled".into(),
                body: "".into(),
                labels: smallvec![graftyard_git::issues::LabelId(bug)],
                assignees: smallvec![],
            },
        )
        .unwrap()
    {
        IssueOut::Number(n) => n,
        o => panic!("{o:?}"),
    };
    let r = c.repo(0, &h, &dir);
    let page = list_issues(&r, "sort=updated&labels=bug");
    assert_eq!(page.status, 200);
    let nums: Vec<i64> = page.value().as_array().unwrap().iter().map(|i| i["number"].as_i64().unwrap()).collect();
    assert_eq!(nums, [n.0 as i64, 1], "both `bug` issues, newest update first; no unlabelled or closed ones");
    assert_eq!(page.value()[0]["labels"][0]["name"], "bug");
    keep_rest("issues-bug-updated", "/repos/{owner}/{repo}/issues", &page);
    // Every open issue and pull request without the filter; a closed one only with `state=closed`.
    let all = list_issues(&r, "");
    let nums: Vec<i64> = all.value().as_array().unwrap().iter().map(|i| i["number"].as_i64().unwrap()).collect();
    assert_eq!(nums, [n.0 as i64, 2, 1]);
    assert!(all.value()[1].get("pull_request").is_some(), "a pull request carries `pull_request`");
    keep_rest("issues-all", "/repos/{owner}/{repo}/issues", &all);
    let closed = list_issues(&r, "state=closed");
    assert_eq!(closed.value().as_array().unwrap().len(), 1);
    assert_eq!(list_issues(&r, "sort=nope").status, 422);
    let paged = list_issues(&r, "per_page=2");
    assert_eq!(paged.value().as_array().unwrap().len(), 2);
    assert!(next(&paged).unwrap().contains("page=2"));
}

/// Journey 2's review: `gh pr review --approve` sends `addPullRequestReview` with `event: APPROVE`, a `Review` at the
/// pull request's head whose payload names the review the leader holds after the entry. The author's own approval
/// is refused, and a review with no event (a pending one) is not planned.
#[test]
fn add_pull_request_review_commits_a_review_at_the_head() {
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(OWNER));
    let q = "mutation PullRequestReviewAdd($input:AddPullRequestReviewInput!){addPullRequestReview(input: $input){clientMutationId pullRequestReview{state body author{login}}}}";
    let vars = |event: Option<&str>, r: &Repo<'_>| {
        let pr = r.item(IssueNumber(2)).unwrap().row.id.0;
        let mut input =
            json!({ "pullRequestId": NodeId::scoped(NodeType::PullRequest, REPO, pr).encode(), "body": "lgtm" });
        if let Some(e) = event {
            input["event"] = json!(e);
        }
        json!({ "input": input }).as_object().cloned()
    };
    let (planned, v) = {
        let r = c.repo(0, &h, &dir);
        let v = vars(Some("APPROVE"), &r);
        let req = Request::parse(q, v.clone(), None).unwrap();
        (plan(&req, &r).unwrap(), v)
    };
    let Plan::Issue(op) = planned.plan.clone() else { panic!() };
    assert!(matches!(&*op, IssueOp::Review { n, commit, .. } if *n == IssueNumber(2) && *commit == oid(2)), "{op:?}");
    let out = c.commit(OWNER, *op.clone()).unwrap();
    let r = c.repo(0, &h, &dir);
    let req = Request::parse(q, v.clone(), None).unwrap();
    let reply = render(&req, &planned, &ack(out), &r);
    assert!(reply.get("errors").is_none(), "{reply}");
    assert_eq!(reply["data"]["addPullRequestReview"]["pullRequestReview"]["state"], "APPROVED");
    assert_eq!(reply["data"]["addPullRequestReview"]["pullRequestReview"]["body"], "lgtm");
    let d = Doc { name: "PullRequestReviewAdd-1".into(), query: q.into(), variables: v };
    keep("PullRequestReviewAdd-1", &d, &d.variables, &reply);
    drop(r);
    assert_eq!(c.commit(WRITER, *op).unwrap_err(), IssueErr::OwnApproval, "#2's author cannot approve it");
    let r = c.repo(0, &h, &dir);
    let req = Request::parse(q, vars(None, &r), None).unwrap();
    assert_eq!(plan(&req, &r).unwrap_err()["errors"][0]["type"], "UNPROCESSABLE");
}

/// F50: the edge reads the logins of exactly the accounts a repository's tiers name, from their `AccountLogin` rows,
/// and every reply that names one renders its login, not `ghost`.
#[test]
fn hosted_dir_names_every_account_the_tiers_name() {
    use graftyard_api::hosted::{HostedDir, accounts};
    let c = seeded();
    let m = &c.members[0];
    let named = accounts(&m.core, &m.meta);
    // The owner only changed settings and closed an issue, which no row names; its login comes from the path.
    let want: std::collections::BTreeSet<AccountId> =
        [WRITER, READER].into_iter().map(|a| AccountId(DbId(a))).collect();
    assert_eq!(named, want, "authors, assignees, commenters, and status creators");
    let h = host();
    let dir = Dir::new(WRITER);
    // With logins only for the owner, as the edge had before F50, the other accounts render as `ghost`.
    let only_owner =
        HostedDir { home: Some(dir.home()), logins: [(OWNER, "o".to_owned())].into(), ..Default::default() };
    let d = doc("IssueByNumber-2");
    let render = |hd: &HostedDir| {
        let r = Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: hd };
        ask(&r, &d, d.variables.clone())["data"]["repository"]["issue"].clone()
    };
    let i = render(&only_owner);
    assert_eq!(i["comments"]["nodes"][0]["author"]["login"], "ghost");
    // With each named account's login, as `account_logins` reads them, none does, and the reply is the in-process one.
    let logins =
        [(OWNER, "o"), (WRITER, "alice"), (READER, "bob")].into_iter().map(|(a, l)| (a, l.to_owned())).collect();
    let full = HostedDir { home: Some(dir.home()), logins, ..Default::default() };
    let i = render(&full);
    assert_eq!(i["comments"]["nodes"][0]["author"]["login"], "bob");
    assert_eq!(i["assignees"]["nodes"][0]["login"], "alice");
    assert!(!i.to_string().contains("\"ghost\""), "{i}");
}

/// `gh pr edit --body` (AM1's plan blocks): `updatePullRequest` with `body` commits `IssueChange::Body` and renders
/// `UpdatePullRequestPayload.pullRequest` with the new body; a field that is not served, or body and title together,
/// is refused before anything commits.
#[test]
fn update_pull_request_edits_the_body_and_refuses_what_it_does_not_serve() {
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let q = "mutation($input: UpdatePullRequestInput!) { updatePullRequest(input: $input) { pullRequest { number body } } }";
    let (planned, vars) = {
        let r = c.repo(0, &h, &dir);
        let id = NodeId::scoped(NodeType::PullRequest, REPO, r.item(IssueNumber(2)).unwrap().row.id.0).encode();
        let vars = json!({ "input": { "pullRequestId": id, "body": "edited" } }).as_object().cloned();
        let req = Request::parse(q, vars.clone(), None).unwrap();
        assert_eq!(route(&req).unwrap(), Some(Target::Id(REPO.0.0)));
        let p = plan(&req, &r).unwrap();
        let mut both = vars.clone().unwrap();
        both["input"]["title"] = json!("t");
        let req2 = Request::parse(q, Some(both.clone()), None).unwrap();
        assert_eq!(plan(&req2, &r).unwrap_err()["errors"][0]["type"], "UNPROCESSABLE");
        both["input"].as_object_mut().unwrap().remove("title");
        both["input"]["state"] = json!("CLOSED");
        let req3 = Request::parse(q, Some(both), None).unwrap();
        assert_eq!(plan(&req3, &r).unwrap_err()["errors"][0]["type"], "UNPROCESSABLE");
        (p, vars)
    };
    let Plan::Issue(op) = planned.plan.clone() else { panic!() };
    let out = c.commit(WRITER, *op).unwrap();
    let r = c.repo(0, &h, &dir);
    let req = Request::parse(q, vars, None).unwrap();
    let reply = render(&req, &planned, &ack(out), &r);
    assert_eq!(reply["data"]["updatePullRequest"]["pullRequest"]["body"], "edited", "{reply}");
}

/// B0-36's two missing write surfaces, on the seeded chain: `markPullRequestReadyForReview` and
/// `convertPullRequestToDraft` (gh's `pr ready` and `pr ready --undo`), `addLabelsToLabelable` and
/// `removeLabelsFromLabelable` (gh's `issue edit --add-label` / `--remove-label`), and REST
/// `POST`/`PUT`/`DELETE /repos/{o}/{r}/issues/{n}/labels[/{name}]`. Each commits its existing `IssueOp` and renders
/// from `&Acked`; the replies go to `validate.py`.
#[test]
fn ready_for_review_and_issue_labels_commit_and_render_as_ghes_does() {
    use graftyard_api::rest::{issue_labels_ok, plan_issue_labels};
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(WRITER));
    let wip = match c
        .commit(
            WRITER,
            IssueOp::DefineLabel { id: None, name: LabelName("wip".into()), color: [1, 2, 3], description: None },
        )
        .unwrap()
    {
        IssueOut::Id(id) => id,
        o => panic!("{o:?}"),
    };
    c.push("refs/heads/d", oid(5));
    let draft = IssueOp::OpenPr {
        head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name("refs/heads/d") },
        base: name("refs/heads/main"),
        title: "draft".into(),
        body: "".into(),
        draft: true,
        head_sha: oid(5),
        base_sha: oid(1),
    };
    let IssueOut::Number(pr) = c.commit(WRITER, draft).unwrap() else { panic!() };
    let gql = |c: &mut Chain, field: &str, input: Value, select: &str| -> Value {
        let q = format!("mutation($input: {}Input!) {{ {field}(input: $input) {{ clientMutationId {select} }} }}", {
            let mut s = field.to_owned();
            s[..1].make_ascii_uppercase();
            s
        });
        let vars = json!({ "input": input }).as_object().cloned();
        let p = {
            let r = c.repo(0, &h, &dir);
            plan(&Request::parse(&q, vars.clone(), None).unwrap(), &r).unwrap()
        };
        let Plan::Issue(op) = p.plan.clone() else { panic!("{field}") };
        let acked = ack(c.commit(WRITER, *op).unwrap());
        let r = c.repo(0, &h, &dir);
        let reply = render(&Request::parse(&q, vars.clone(), None).unwrap(), &p, &acked, &r);
        assert!(reply.get("errors").is_none(), "{field}: {reply}");
        let d = Doc { name: field.into(), query: q, variables: vars.clone() };
        keep(&format!("b036-{field}"), &d, &vars, &reply);
        reply
    };
    let pr_id = {
        let r = c.repo(0, &h, &dir);
        NodeId::scoped(NodeType::PullRequest, REPO, r.item(pr).unwrap().row.id.0).encode()
    };
    let ready = gql(
        &mut c,
        "markPullRequestReadyForReview",
        json!({ "pullRequestId": pr_id }),
        "pullRequest { isDraft number }",
    );
    assert_eq!(ready["data"]["markPullRequestReadyForReview"]["pullRequest"]["isDraft"], json!(false));
    let back = gql(&mut c, "convertPullRequestToDraft", json!({ "pullRequestId": pr_id }), "pullRequest { isDraft }");
    assert_eq!(back["data"]["convertPullRequestToDraft"]["pullRequest"]["isDraft"], json!(true));
    let issue_id = {
        let r = c.repo(0, &h, &dir);
        NodeId::scoped(NodeType::Issue, REPO, r.item(IssueNumber(1)).unwrap().row.id.0).encode()
    };
    let label_id = NodeId::scoped(NodeType::Label, REPO, wip.0).encode();
    let sel = "labelable { ... on Issue { labels(first: 10) { nodes { name } } } }";
    let added = gql(&mut c, "addLabelsToLabelable", json!({ "labelableId": issue_id, "labelIds": [label_id] }), sel);
    let names = |v: &Value, f: &str| -> Vec<String> {
        v["data"][f]["labelable"]["labels"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names(&added, "addLabelsToLabelable"), ["bug", "wip"]);
    let removed =
        gql(&mut c, "removeLabelsFromLabelable", json!({ "labelableId": issue_id, "labelIds": [label_id] }), sel);
    assert_eq!(names(&removed, "removeLabelsFromLabelable"), ["bug"]);
    // The edge finds the repository from the request alone (`route`), from the `labelableId` as from a
    // `pullRequestId`; the hosted B0-36 run got "a mutation runs through plan" before this.
    for field in ["addLabelsToLabelable", "removeLabelsFromLabelable"] {
        let q = format!("mutation($i: {}Input!) {{ {field}(input: $i) {{ clientMutationId }} }}", {
            let mut s = field.to_owned();
            s[..1].make_ascii_uppercase();
            s
        });
        let vars = json!({ "i": { "labelableId": issue_id, "labelIds": [label_id] } }).as_object().cloned();
        let req = Request::parse(&q, vars, None).unwrap();
        assert_eq!(route(&req).unwrap(), Some(graftyard_api::graphql::Target::Id(REPO.0.0)), "{field}");
    }

    // REST: add, replace, remove one, remove all.
    let path = "/repos/{owner}/{repo}/issues/{issue_number}/labels";
    let rest = |c: &mut Chain, m: &str, name: Option<&str>, body: Value| -> graftyard_api::wire::Reply {
        let op = {
            let r = c.repo(0, &h, &dir);
            plan_issue_labels(&r, m, "1", name, &body)
        };
        let op = match op {
            Ok(op) => op,
            Err(x) => return x,
        };
        c.commit(WRITER, op).unwrap();
        let r = c.repo(0, &h, &dir);
        issue_labels_ok(&r, 1, m == "DELETE" && name.is_none())
    };
    let label_names = |x: &graftyard_api::wire::Reply| -> Vec<String> {
        x.value().as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_owned()).collect()
    };
    let a = rest(&mut c, "POST", None, json!({ "labels": ["wip"] }));
    assert_eq!((a.status, label_names(&a)), (200, vec!["bug".to_owned(), "wip".to_owned()]));
    keep_rest_as("b036-issue-labels-post", "POST", path, &a);
    let p = rest(&mut c, "PUT", None, json!(["wip"]));
    assert_eq!((p.status, label_names(&p)), (200, vec!["wip".to_owned()]));
    keep_rest_as("b036-issue-labels-put", "PUT", path, &p);
    let one = rest(&mut c, "DELETE", Some("wip"), Value::Null);
    assert_eq!((one.status, label_names(&one)), (200, Vec::<String>::new()));
    keep_rest_as("b036-issue-labels-delete-one", "DELETE", &format!("{path}/{{name}}"), &one);
    rest(&mut c, "POST", None, json!(["bug", { "name": "wip" }]));
    let all = rest(&mut c, "DELETE", None, Value::Null);
    assert_eq!(all.status, 204);
    keep_rest_as("b036-issue-labels-delete-all", "DELETE", path, &all);
    // An unknown name is 422 for POST, and 404 for removing a label the issue does not have.
    assert_eq!(rest(&mut c, "POST", None, json!(["nope"])).status, 422);
    // One unknown name refuses the whole request, beside a known one.
    assert_eq!(rest(&mut c, "POST", None, json!(["bug", "nope"])).status, 422);
    assert_eq!(rest(&mut c, "DELETE", Some("bug"), Value::Null).status, 404);
    assert_eq!(rest(&mut c, "POST", None, json!({ "labels": [] })).status, 422);
    let r = c.repo(0, &h, &dir);
    assert!(plan_issue_labels(&r, "POST", "99", None, &json!(["bug"])).is_err_and(|x| x.status == 404));
}

/// A tier too large to serve is refused after one byte budget's work, not after `ROWS_MAX` rows: B0-30's 4 GB
/// metadata tier was scanned to 50,000 rows a read only to answer `complete: false`.
#[test]
fn an_oversized_tier_read_stops_at_its_byte_budget() {
    use graftyard_api::hosted::{Budget, TierRows};
    use graftyard_fold::store::{Key, Read};
    use graftyard_fold::{Store, Stored, Val};
    use graftyard_git::tiers::METADATA;
    use std::cell::Cell;
    struct Counted<'a>(&'a MemStore, Cell<usize>);
    impl Read for Counted<'_> {
        fn get(&self, table: &str, key: &[Val]) -> Option<Vec<Val>> {
            Read::get(self.0, table, key)
        }
        fn scan(&self, table: &str, from: &[Val], limit: usize) -> Vec<(Key, Vec<Val>)> {
            let rows = Read::scan(self.0, table, from, limit);
            self.1.set(self.1.get() + rows.len());
            rows
        }
    }
    let mut c = seeded();
    let m = &mut c.members[0];
    for i in 0..3_000u32 {
        let row = Stored { written: graftyard_types::Index(1), cols: vec![Val::Blob(vec![9; 64 << 10].into())] };
        m.meta.put("path_set", vec![Val::Int(i64::from(i))], row.clone());
        m.meta.put("comment", vec![Val::Int((1 << 40) + i64::from(i))], row);
    }
    let counted = Counted(&c.members[0].meta, Cell::new(0));
    let mut budget = Budget::READ;
    let (rows, complete) = TierRows::dump(&counted, &METADATA, &mut budget);
    assert!(!complete);
    // F310: the budget bounds the answer as it goes on the wire (`family::dump_bytes`), not the rows' own bytes. 64 KiB blobs pack to
    // about 3.6 characters a byte, so counting raw bytes sent a 32 MB answer for an 8 MiB budget.
    let rows = TierRows { index: 1, core: Vec::new(), meta: Some(rows), complete, picks: None };
    let packed = serde_json::to_vec(&rows.packed()).unwrap().len();
    assert!(packed <= Budget::READ.bytes && packed > Budget::READ.bytes / 2, "{packed}");
    // The scan stopped within one batch of the budget, far short of the 3,000 large comments it holds.
    assert!(counted.1.get() < 1_200, "{} rows scanned", counted.1.get());
    // A text row of quotes packs each `"` as `\"` in the JSON row and again in the packed string, four bytes for one:
    // the count takes the escapes too, so the answer stays within the budget.
    let mut q = seeded();
    for i in 0..1_000u32 {
        let row = Stored { written: graftyard_types::Index(1), cols: vec![Val::Text("\"".repeat(16 << 10).into())] };
        q.members[0].meta.put("comment", vec![Val::Int((1 << 40) + i64::from(i))], row);
    }
    let (rows, complete) = TierRows::dump(&q.members[0].meta, &METADATA, &mut Budget::READ.clone());
    assert!(!complete);
    let rows = TierRows { index: 1, core: Vec::new(), meta: Some(rows), complete, picks: None };
    let packed = serde_json::to_vec(&rows.packed()).unwrap().len();
    assert!(packed <= Budget::READ.bytes && packed > Budget::READ.bytes / 2, "{packed}");
    // A small tier still reads whole under the same budget.
    let (_, small) = TierRows::dump(&seeded().members[0].meta, &METADATA, &mut Budget::READ.clone());
    assert!(small);
}

#[test]
fn rest_reads_of_the_trust_resources_render_ghes_shapes() {
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/f", oid(20));
    c.push("refs/heads/other", oid(3));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    c.commit(
        READER,
        IssueOp::OpenIssue {
            title: "an issue".into(),
            body: "issue body".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    )
    .unwrap();
    let open_pr = |branch: &str, title: &str, head_sha| IssueOp::OpenPr {
        head: graftyard_git::issues::HeadSpec { repo: REPO, branch: name(branch) },
        base: name("refs/heads/main"),
        title: title.into(),
        body: "pull body".into(),
        draft: false,
        head_sha,
        base_sha: oid(1),
    };
    // The head carries runs 40 and 41 below, so the GraphQL rollup can render their annotations too.
    c.commit(WRITER, open_pr("refs/heads/f", "a pull request", oid(20))).unwrap();
    let id = |out: IssueOut| match out {
        IssueOut::Id(id) => id.0,
        other => panic!("{other:?}"),
    };
    let first = id(c
        .commit(
            READER,
            IssueOp::Comment {
                on: CommentTarget::Issue(IssueNumber(1)),
                body: "first issue comment".into(),
                reply_to: None,
            },
        )
        .unwrap());
    let second = id(c
        .commit(
            OWNER,
            IssueOp::Comment {
                on: CommentTarget::Issue(IssueNumber(1)),
                body: "second issue comment".into(),
                reply_to: None,
            },
        )
        .unwrap());
    let review = id(c
        .commit(
            OWNER,
            IssueOp::Review {
                n: IssueNumber(2),
                state: ReviewState::Commented,
                commit: oid(2),
                body: "review body".into(),
            },
        )
        .unwrap());
    let review_op = |state, body: &str| IssueOp::Review { n: IssueNumber(2), state, commit: oid(2), body: body.into() };
    c.commit(READER, review_op(ReviewState::Pending, "pending draft")).unwrap();
    let approval = id(c.commit(OWNER, review_op(ReviewState::Approved, "approved then dismissed")).unwrap());
    c.commit(
        OWNER,
        IssueOp::Dismiss { review: graftyard_git::issues::ReviewId(DbId(approval)), message: "stale".into() },
    )
    .unwrap();
    let at = |line| LineAnchor {
        commit: oid(2),
        path: "src/lib.rs".into(),
        line,
        start_line: (line == 8).then_some(7),
        side: if line == 8 { DiffSide::Right } else { DiffSide::Left },
    };
    let comment = id(c
        .commit(
            READER,
            IssueOp::Comment {
                on: CommentTarget::Review { n: IssueNumber(2), review: None, at: at(8) },
                body: "first review comment".into(),
                reply_to: None,
            },
        )
        .unwrap());
    c.now = Timestamp(c.now.0 + 1_000);
    let reply = id(c
        .commit(
            OWNER,
            IssueOp::Comment {
                on: CommentTarget::Review { n: IssueNumber(2), review: None, at: at(12) },
                body: "reply review comment".into(),
                reply_to: Some(graftyard_git::issues::CommentId(DbId(comment))),
            },
        )
        .unwrap());
    c.commit(WRITER, open_pr("refs/heads/other", "another pull request", oid(3))).unwrap();
    let elsewhere = id(c
        .commit(
            READER,
            IssueOp::Comment {
                on: CommentTarget::Review {
                    n: IssueNumber(3),
                    review: None,
                    at: LineAnchor {
                        commit: oid(3),
                        path: "elsewhere.rs".into(),
                        line: 1,
                        start_line: None,
                        side: DiffSide::Right,
                    },
                },
                body: "other pull request comment".into(),
                reply_to: None,
            },
        )
        .unwrap());
    c.commit(WRITER, run(40, 20, "build", Some(CheckConclusion::Success))).unwrap();
    let mut detailed = run(41, 20, "test", Some(CheckConclusion::Failure));
    let IssueOp::RecordCheck(update) = &mut detailed else { unreachable!() };
    update.output = Some(CheckOutput {
        title: "test output".into(),
        summary: "one failure".into(),
        text: Some("details".into()),
        annotations: vec![
            CheckAnnotation {
                path: ".github".into(),
                start_line: 9,
                end_line: 9,
                level: AnnotationLevel::Failure,
                message: "boom".into(),
                title: Some("t1".into()),
            },
            CheckAnnotation {
                path: "src/a.rs".into(),
                start_line: 3,
                end_line: 5,
                level: AnnotationLevel::Warning,
                message: "warn".into(),
                title: None,
            },
        ],
    });
    c.commit(WRITER, detailed).unwrap();
    c.commit(WRITER, run(42, 21, "other", Some(CheckConclusion::Success))).unwrap();

    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let pull = get_pull(&r, "2");
    assert_eq!((pull.status, &pull.value()["number"]), (200, &json!(2)));
    keep_rest("trust-pull", "/repos/{owner}/{repo}/pulls/{pull_number}", &pull);
    assert_eq!(get_pull(&r, "99").status, 404);
    assert_eq!(get_pull(&r, "not-a-number").status, 404);
    assert_eq!(get_pull(&r, "1").status, 404, "an issue is not a pull request");
    assert_eq!(list_reviews(&r, "1", "").status, 404);
    assert_eq!(list_review_comments(&r, "1", "").status, 404);

    let comments = list_issue_comments(&r, "1", "");
    let got: Vec<(i64, &str)> = comments
        .value()
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_i64().unwrap(), c["body"].as_str().unwrap()))
        .collect();
    assert_eq!(got, [(first, "first issue comment"), (second, "second issue comment")]);
    keep_rest("trust-issue-comments", "/repos/{owner}/{repo}/issues/{issue_number}/comments", &comments);
    assert_eq!(list_issue_comments(&r, "99", "").status, 404);

    // A pending review is the reviewer's own draft and not listed; a dismissed approval reads DISMISSED. Each review
    // comment made outside a review, a reply too, is its own single-comment review, COMMENTED with no body, as GHES
    // makes one; its id is the comment's `pull_request_review_id`.
    let review_comments = list_review_comments(&r, "2", "");
    let review_of = |id: i64| {
        let objects = review_comments.value().as_array().unwrap();
        objects.iter().find(|c| c["id"] == id).unwrap()["pull_request_review_id"].as_i64()
    };
    let (single, single_reply) = (review_of(comment).expect("a review"), review_of(reply).expect("a review"));
    let reviews = list_reviews(&r, "2", "");
    let got: Vec<(i64, &str, &str)> = reviews
        .value()
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (v["id"].as_i64().unwrap(), v["body"].as_str().unwrap(), v["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            (review, "review body", "COMMENTED"),
            (approval, "approved then dismissed", "DISMISSED"),
            (single, "", "COMMENTED"),
            (single_reply, "", "COMMENTED")
        ]
    );
    keep_rest("trust-reviews", "/repos/{owner}/{repo}/pulls/{pull_number}/reviews", &reviews);

    let objects = review_comments.value().as_array().unwrap();
    let got: Vec<(i64, &str)> =
        objects.iter().map(|c| (c["id"].as_i64().unwrap(), c["body"].as_str().unwrap())).collect();
    // Oldest first, though the reply's Metadata id is lower than its thread's Core id.
    assert!(reply < comment, "the ids no longer test the order");
    assert_eq!(got, [(comment, "first review comment"), (reply, "reply review comment")]);
    let first_object = objects.iter().find(|c| c["id"] == comment).unwrap();
    let reply_object = objects.iter().find(|c| c["id"] == reply).unwrap();
    assert_eq!(reply_object["in_reply_to_id"], comment);
    assert!(first_object.get("in_reply_to_id").is_none());
    assert!(!objects.iter().any(|c| c["id"] == elsewhere), "another pull request's comment leaked in");
    assert_eq!(first_object["start_line"], 7);
    assert_eq!(first_object["start_side"], "RIGHT");
    assert!(reply_object["start_line"].is_null() && reply_object["start_side"].is_null());
    keep_rest("trust-review-comments", "/repos/{owner}/{repo}/pulls/{pull_number}/comments", &review_comments);

    let checks = list_check_runs_for_ref(&r, &oid(20).hex(), "");
    assert_eq!(checks.value()["total_count"], 2);
    let runs = checks.value()["check_runs"].as_array().unwrap();
    let ids: Vec<i64> = runs.iter().map(|run| run["id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [41, 40], "runs are newest id first and the other sha's run is absent");
    assert_eq!(runs[0]["output"]["title"], "test output");
    keep_rest("trust-check-runs", "/repos/{owner}/{repo}/commits/{ref}/check-runs", &checks);
    let one = get_check_run(&r, "41");
    assert_eq!(
        (one.status, &one.value()["id"], &one.value()["output"]["summary"]),
        (200, &json!(41), &json!("one failure"))
    );
    keep_rest("trust-check-run", "/repos/{owner}/{repo}/check-runs/{check_run_id}", &one);
    assert_eq!(one.value()["output"]["annotations_count"], 2);
    assert_eq!(get_check_run(&r, "999999").status, 404);
    let missing = list_check_runs_for_ref(&r, "does-not-exist", "");
    assert_eq!(missing.status, 422);
    assert_eq!(missing.value()["message"], "No commit found for SHA: does-not-exist");
    assert_eq!(commit_not_found("does-not-exist").value()["message"], "No commit found for SHA: does-not-exist");

    let sha = oid(20).hex();
    let expected = json!([
        {
            "path": ".github",
            "blob_href": format!("{}/o/r/blob/{sha}/.github", r.host.web()),
            "start_line": 9,
            "end_line": 9,
            "start_column": null,
            "end_column": null,
            "annotation_level": "failure",
            "title": "t1",
            "message": "boom",
            "raw_details": null,
        },
        {
            "path": "src/a.rs",
            "blob_href": format!("{}/o/r/blob/{sha}/src/a.rs", r.host.web()),
            "start_line": 3,
            "end_line": 5,
            "start_column": null,
            "end_column": null,
            "annotation_level": "warning",
            "title": null,
            "message": "warn",
            "raw_details": null,
        },
    ]);
    let annotations = list_check_run_annotations(&r, "41", "");
    assert_eq!(annotations.status, 200);
    assert_eq!(annotations.value(), &expected);
    assert_eq!(list_check_run_annotations(&r, "40", "").value(), &json!([]), "no output means no annotations");
    let page = list_check_run_annotations(&r, "41", "per_page=1&page=2");
    assert_eq!(page.status, 200);
    assert_eq!(page.value(), &json!([expected[1].clone()]));
    let url =
        |page| format!("{}/repositories/{}/check-runs/41/annotations?per_page=1&page={page}", r.host.api(), REPO.0.0);
    assert_eq!(page.header("link"), Some(format!("<{}>; rel=\"prev\", <{}>; rel=\"first\"", url(1), url(1)).as_str()));
    assert_eq!(list_check_run_annotations(&r, "999999", "").status, 404);
    assert_eq!(list_check_run_annotations(&r, "not-a-number", "").status, 404);

    let d = Doc {
        name: "CheckRunAnnotations".into(),
        query: r#"query($id: ID!) {
            node(id: $id) {
                ... on PullRequest {
                    commits(last: 1) {
                        nodes {
                            commit {
                                statusCheckRollup {
                                    contexts(first: 10) {
                                        nodes {
                                            ... on CheckRun {
                                                name
                                                annotations(first: 10) {
                                                    totalCount
                                                    nodes {
                                                        annotationLevel path title message
                                                        location { start { line column } end { line } }
                                                        blobUrl
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }"#
        .into(),
        variables: json!({ "id": "PR_1" }).as_object().cloned(),
    };
    let v = ask(&r, &d, with_ids(&d, &r));
    assert!(v.get("errors").is_none(), "{v}");
    let contexts = v["data"]["node"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"]
        .as_array()
        .unwrap();
    let test = contexts.iter().find(|n| n["name"] == "test").unwrap();
    assert_eq!(test["annotations"]["totalCount"], 2);
    assert_eq!(
        test["annotations"]["nodes"],
        json!([
            {
                "annotationLevel": "FAILURE",
                "path": ".github",
                "title": "t1",
                "message": "boom",
                "location": { "start": { "line": 9, "column": null }, "end": { "line": 9 } },
                "blobUrl": format!("{}/o/r/blob/{sha}/.github", r.host.web()),
            },
            {
                "annotationLevel": "WARNING",
                "path": "src/a.rs",
                "title": null,
                "message": "warn",
                "location": { "start": { "line": 3, "column": null }, "end": { "line": 5 } },
                "blobUrl": format!("{}/o/r/blob/{sha}/src/a.rs", r.host.web()),
            },
        ])
    );

    let tree = oid(30);
    let parents = [oid(31), oid(32)];
    let raw = format!(
        "tree {}\nparent {}\nparent {}\nauthor A. U. Thor <author@example.com> 1700000000 +0530\ncommitter Committer <committer@example.com> 1700000060 -0700\ngpgsig -----BEGIN SIGNATURE-----\n signature continuation\n -----END SIGNATURE-----\n\ncommit subject\n\ncommit body\n",
        tree.hex(),
        parents[0].hex(),
        parents[1].hex(),
    );
    let commit = get_commit(&r, oid(29), raw.as_bytes());
    assert_eq!(commit.status, 200);
    assert_eq!(commit.value()["commit"]["message"], "commit subject\n\ncommit body");
    assert_eq!(commit.value()["commit"]["author"]["name"], "A. U. Thor");
    assert_eq!(commit.value()["commit"]["author"]["email"], "author@example.com");
    assert_eq!(commit.value()["commit"]["author"]["date"], "2023-11-14T22:13:20Z");
    assert_eq!(commit.value()["commit"]["tree"]["sha"], tree.hex());
    let got: Vec<&str> =
        commit.value()["parents"].as_array().unwrap().iter().map(|p| p["sha"].as_str().unwrap()).collect();
    assert_eq!(got, [parents[0].hex(), parents[1].hex()]);
    keep_rest("trust-commit", "/repos/{owner}/{repo}/commits/{ref}", &commit);

    // Under the agent media type each route's objects get the view of the text and the author it renders: a
    // reader's comment is untrusted and the owner's trusted, so a renderer that dropped `user` would show.
    let agent = Some(graftyard_api::trust::AGENT_MEDIA_TYPE);
    let views = |path: &str, reply: &graftyard_api::wire::Reply| -> Vec<(Value, Value)> {
        let on = graftyard_api::trust::layer(agent, path, &r, reply.clone());
        let v = on.value().clone();
        let objs = match &v {
            Value::Array(xs) => xs.clone(),
            Value::Object(m) if m.contains_key("check_runs") => m["check_runs"].as_array().unwrap().clone(),
            o => vec![o.clone()],
        };
        objs.iter()
            .map(|o| (o["graftyard_trust"]["visible"].clone(), o["graftyard_trust"]["author"]["trusted"].clone()))
            .collect()
    };
    let t = |s: &str, trusted: bool| (json!(s), json!(trusted));
    assert_eq!(views("/repos/o/r/pulls/2", &pull), [t("pull body", true)]);
    assert_eq!(
        views("/repos/o/r/issues/1/comments", &comments),
        [t("first issue comment", false), t("second issue comment", true)]
    );
    assert_eq!(
        views("/repos/o/r/pulls/2/reviews", &reviews),
        [t("review body", true), t("approved then dismissed", true), t("", false), t("", true)]
    );
    assert_eq!(
        views("/repos/o/r/pulls/2/comments", &review_comments),
        [t("first review comment", false), t("reply review comment", true)]
    );
    assert_eq!(
        views(&format!("/repos/o/r/commits/{}/check-runs", oid(20).hex()), &checks)[0],
        t("test output\n\none failure\n\ndetails", false)
    );
    assert_eq!(views("/repos/o/r/check-runs/41", &one), [t("test output\n\none failure\n\ndetails", false)]);
    assert_eq!(views("/repos/o/r/commits/x", &commit), [t("commit subject\n\ncommit body", false)]);
}

#[test]
fn actions_empty_check_run_output_title_and_summary_are_null() {
    let mut c = seeded();
    let empty = |id, app| {
        let mut op = run(id, 2, "job", Some(CheckConclusion::Success));
        let IssueOp::RecordCheck(update) = &mut op else { unreachable!() };
        update.app = app;
        update.output = Some(CheckOutput { title: "".into(), summary: "".into(), text: None, annotations: vec![] });
        op
    };
    c.commit(WRITER, empty(43, graftyard_git::run_checks::ACTIONS_APP)).unwrap();
    c.commit(WRITER, empty(44, AppId(DbId(5)))).unwrap();
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let actions = get_check_run(&r, "43");
    assert!(actions.value()["output"]["title"].is_null());
    assert!(actions.value()["output"]["summary"].is_null());
    let other = get_check_run(&r, "44");
    assert_eq!(other.value()["output"]["title"], "");
    assert_eq!(other.value()["output"]["summary"], "");
}

/// lf4-rest-2: `POST pulls/{n}/comments` and `POST check-runs` plan a command from GHES 3.22's body, commit it, and
/// render the pinned 201 from the tiers after the entry applied, the way the member does (`hosted::render_ok`).
#[test]
fn rest_writes_of_review_comments_and_check_runs_render_ghes_shapes() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_ok};
    use graftyard_api::rest::{
        check_run_created, plan_create_check_run, plan_create_review_comment, review_comment_created, write_refused,
    };
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(READER));
    let sha = oid(2).hex();
    let plan_rc = |c: &Chain, n: &str, body: Value| {
        let r = c.repo(0, &h, &dir);
        plan_create_review_comment(&r, n, &body)
    };

    // A new thread on pull #2 by a reader, over lines 5 to 7 on the right.
    let body = json!({ "body": "rename this", "commit_id": sha, "path": "src/a.rs", "line": 7, "start_line": 5,
        "side": "RIGHT", "start_side": "RIGHT" });
    let op = plan_rc(&c, "2", body).unwrap();
    let first = c.commit(READER, op).unwrap();
    let r = c.repo(0, &h, &dir);
    let created = review_comment_created(&ack(first.clone()), &r, 2);
    let v = created.value();
    assert_eq!(created.status, 201);
    assert_eq!(
        (&v["body"], &v["path"], &v["line"], &v["start_line"], &v["side"], &v["start_side"], &v["commit_id"]),
        (
            &json!("rename this"),
            &json!("src/a.rs"),
            &json!(7),
            &json!(5),
            &json!("RIGHT"),
            &json!("RIGHT"),
            &json!(sha)
        )
    );
    assert_eq!((&v["user"]["login"], v.get("in_reply_to_id")), (&json!("bob"), None));
    let parent = v["id"].as_i64().unwrap();
    keep_rest_as("review-comment-created", "POST", "/repos/{owner}/{repo}/pulls/{pull_number}/comments", &created);
    let listed = list_review_comments(&r, "2", "");
    assert!(listed.value().as_array().unwrap().iter().any(|x| x["id"] == json!(parent)));
    drop(r);

    // A reply takes its parent's anchor, whatever line, path, or side the body names.
    let body = json!({ "body": "done", "in_reply_to": parent, "path": "other.rs", "line": 99, "side": "LEFT" });
    let out = c.commit(WRITER, plan_rc(&c, "2", body).unwrap()).unwrap();
    let r = c.repo(0, &h, &dir);
    let reply = review_comment_created(&ack(out), &r, 2);
    let v = reply.value();
    assert_eq!(reply.status, 201);
    assert_eq!(
        (&v["in_reply_to_id"], &v["path"], &v["line"], &v["start_line"], &v["side"]),
        (&json!(parent), &json!("src/a.rs"), &json!(7), &json!(5), &json!("RIGHT"))
    );
    keep_rest_as("review-comment-reply", "POST", "/repos/{owner}/{repo}/pulls/{pull_number}/comments", &reply);
    let issue_comment = r.comments_of(IssueNumber(1)).first().map(|(id, _)| id.0.0).unwrap();
    drop(r);

    // Refusals before any command.
    let ok = || json!({ "body": "x", "commit_id": sha, "path": "a", "line": 3 });
    let with = |k: &str, v: Value| {
        let mut b = ok();
        if v.is_null() {
            b.as_object_mut().unwrap().remove(k);
        } else {
            b[k] = v;
        }
        b
    };
    let status = |n: &str, b: Value| plan_rc(&c, n, b).err().map(|r| r.status);
    assert_eq!(status("2", ok()), None);
    assert_eq!(status("1", ok()), Some(404), "issue #1 is not a pull request");
    assert_eq!(status("99", ok()), Some(404));
    assert_eq!(status("2", with("commit_id", Value::Null)), Some(422));
    assert_eq!(status("2", with("commit_id", json!("abc"))), Some(422));
    assert_eq!(status("2", with("path", Value::Null)), Some(422));
    assert_eq!(status("2", with("body", json!(""))), Some(422));
    assert_eq!(
        status("2", json!({ "body": "x", "commit_id": sha, "path": "a", "position": 3 })),
        Some(422),
        "position only"
    );
    assert_eq!(status("2", with("side", json!("MIDDLE"))), Some(422));
    assert_eq!(status("2", with("start_line", json!(3))), Some(422), "start_line must be below line");
    assert_eq!(status("2", with("start_line", json!(2))), None);
    assert_eq!(status("2", with("start_side", json!("LEFT"))), Some(422), "start_side on another side");
    assert_eq!(status("2", with("subject_type", json!("file"))), Some(422));
    assert_eq!(status("2", json!({ "body": "x", "in_reply_to": 424242 })), Some(404));
    assert_eq!(status("2", json!({ "body": "x", "in_reply_to": issue_comment })), Some(404), "an issue comment");
    let left = plan_rc(&c, "2", ok()).unwrap();
    let IssueOp::Comment { on: CommentTarget::Review { at, .. }, .. } = left else { panic!() };
    assert_eq!(at.side, DiffSide::Right, "side defaults to RIGHT");

    // A check run by App 5, with a hidden character in its summary.
    let now = Timestamp(1_800_000_000_000);
    let body = json!({ "name": "lint2", "head_sha": sha, "status": "in_progress", "started_at": "2026-11-12T01:00:00Z",
        "details_url": "https://ci.example/7", "external_id": "e7",
        "output": { "title": "t", "summary": "s\u{200b}", "annotations": [
            { "path": "a.rs", "start_line": 1, "end_line": 2, "annotation_level": "warning", "message": "m" } ] } });
    // Two creates in one entry, then one in the next: `decide` hands each its own id from the metadata tier's cursor,
    // whatever id the plan carried, and the run's suite takes the same id.
    let op = plan_create_check_run(&body, AppId(DbId(5)), now).unwrap();
    let mut other = op.clone();
    let IssueOp::CreateCheck(u) = &mut other else { panic!("a create") };
    u.name = "lint3".into();
    let outs = c.commit_all(vec![(WRITER, op.clone()), (WRITER, other)]);
    let ids: Vec<DbId> = outs
        .iter()
        .map(|o| match o {
            Ok(IssueOut::Id(id)) => *id,
            o => panic!("{o:?}"),
        })
        .collect();
    let Ok(IssueOut::Id(third)) = c.commit(WRITER, op.clone()) else { panic!("a third create") };
    assert!(ids[0] != ids[1] && third != ids[0] && third != ids[1], "distinct ids: {ids:?} and {third:?}");
    let block = |id: DbId| (id.cell(), id.block());
    assert!(ids.iter().chain([&third]).all(|id| block(*id) == (0, 1) && id.0 > 0), "from the leased block: {ids:?}");
    let run_id = ids[0];
    let r = c.repo(0, &h, &dir);
    let run = check_run_created(&ack(IssueOut::Id(run_id)), &r, 0);
    let v = run.value();
    assert_eq!(run.status, 201);
    assert_eq!(
        (&v["check_suite"]["id"], &check_run_created(&ack(IssueOut::Id(ids[1])), &r, 0).value()["name"]),
        (&json!(run_id.0), &json!("lint3"))
    );
    assert_eq!(
        (&v["id"], &v["name"], &v["status"], &v["conclusion"], &v["started_at"], &v["completed_at"]),
        (
            &json!(run_id.0),
            &json!("lint2"),
            &json!("in_progress"),
            &Value::Null,
            &json!("2026-11-12T01:00:00Z"),
            &Value::Null
        )
    );
    assert_eq!((&v["output"]["annotations_count"], &v["external_id"]), (&json!(1), &json!("e7")));
    keep_rest_as("check-run-created", "POST", "/repos/{owner}/{repo}/check-runs", &run);
    assert_eq!(get_check_run(&r, &run_id.0.to_string()).value()["id"], json!(run_id.0));
    drop(r);

    // A conclusion completes the run at `now`, as GitHub does.
    let op = plan_create_check_run(
        &json!({ "name": "done", "head_sha": sha, "conclusion": "success" }),
        AppId(DbId(5)),
        now,
    )
    .unwrap();
    let IssueOp::CreateCheck(u) = &op else { panic!() };
    assert_eq!(
        (u.status, u.conclusion, u.completed, u.started),
        (CheckStatus::Completed, Some(CheckConclusion::Success), Some(now), Some(now))
    );
    let bad = |b: Value| plan_create_check_run(&b, AppId(DbId(5)), now).err().map(|r| r.status);
    let base = || json!({ "name": "n", "head_sha": sha });
    let mut b = base();
    b["status"] = json!("completed");
    assert_eq!(bad(b), Some(422), "completed without a conclusion");
    assert_eq!(bad(json!({ "name": "n", "head_sha": "abc" })), Some(422));
    assert_eq!(bad(json!({ "head_sha": sha })), Some(422));
    let mut b = base();
    b["started_at"] = json!("yesterday");
    assert_eq!(bad(b), Some(422));
    let mut b = base();
    b["conclusion"] = json!("great");
    assert_eq!(bad(b), Some(422));
    let mut b = base();
    b["output"] = json!({ "title": "t" });
    assert_eq!(bad(b), Some(422), "output without summary");
    let mut b = base();
    let one = json!({ "path": "a", "start_line": 1, "end_line": 1, "annotation_level": "notice", "message": "m" });
    b["output"] = json!({ "title": "t", "summary": "s", "annotations": vec![one; 51] });
    assert_eq!(bad(b), Some(422), "more than 50 annotations");

    // A repository with no ids left refuses a create until the lease loop records a block: 503, never a minted id.
    assert_eq!(write_refused(&IssueErr::NeedIdBlock, "rest/checks/runs#create-a-check-run").status, 503);
    // A later update of a created run, as `RecordCheck` version 2 under the id the create returned, replaces it.
    let IssueOp::CreateCheck(mut u) = op else { panic!() };
    (u.run, u.suite, u.version) =
        (graftyard_git::issues::CheckRunId(run_id), graftyard_git::issues::CheckSuiteId(run_id), 2);
    c.commit(WRITER, IssueOp::RecordCheck(u)).unwrap();
    assert_eq!(get_check_run(&c.repo(0, &h, &dir), &run_id.0.to_string()).value()["status"], json!("completed"));

    // The member's render, through the `What` each route sends, equals the in-process one.
    let hosted = HostedDir { home: Some(dir.home()), viewer: Some(AccountId(DbId(READER))), ..Default::default() };
    let render = |what: What| -> Render {
        let r = Render { host: h.name().to_owned(), isolation: false, dir: hosted.clone(), what, doc: None };
        serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap()
    };
    let m = &c.members[0];
    let wire = render_ok(&render(What::CheckRunCreated { id: 0 }), &ack(IssueOut::Id(ids[1])), &m.core, &m.meta);
    assert_eq!((wire.status, wire.body.as_ref().map(|b| &b["id"])), (201, Some(&json!(ids[1].0))), "the acked id");
    let wire = render_ok(&render(What::CheckRunCreated { id: 0 }), &ack(IssueOut::Done), &m.core, &m.meta);
    assert_eq!(wire.status, 500, "no id acked and none minted");
    let wire = render_ok(&render(What::ReviewCommentCreated { n: 2 }), &ack(first), &m.core, &m.meta);
    assert_eq!((wire.status, wire.body.as_ref().map(|b| &b["id"])), (201, Some(&json!(parent))));
    let e = render_err(&render(What::ReviewCommentCreated { n: 2 }), &IssueErr::NotPull);
    assert_eq!(e.status, 404);
    let e = render_err(&render(What::CheckRunCreated { id: 1 }), &IssueErr::Forbidden);
    assert_eq!(e.status, 403);
    // An Actions secret or variable write: a new name is 201 with a JSON body (go-gh decodes every non-204 reply, so
    // an empty 201 fails `gh secret set`), an update is 204, and a variable create on a taken name is 409, which
    // `gh variable set` answers with a PATCH.
    let wire = render_ok(&render(What::ActionsConfig), &ack(IssueOut::Created), &m.core, &m.meta);
    assert_eq!((wire.status, wire.body), (201, Some(json!({}))));
    let wire = render_ok(&render(What::ActionsConfig), &ack(IssueOut::Done), &m.core, &m.meta);
    assert_eq!((wire.status, wire.body), (204, None));
    assert_eq!(render_err(&render(What::ActionsConfig), &IssueErr::Exists).status, 409);
}

/// A pull request's `commits`, `additions`, `deletions`, and `changed_files` are the git cache's counts for its (base
/// tip, head), in REST and GraphQL alike: a render over a pair the edge has not read counts 0 and records the pair in
/// `asked`, and once the edge stores the shard's counts the next render shows them. The base tip is the branch's
/// current one, not the one the pull request was opened on.
#[test]
fn a_pull_requests_counts_are_the_git_caches_for_its_base_tip_and_head() {
    use graftyard_api::hosted::HostedDir;
    use graftyard_api::view::Compare;
    let mut c = seeded();
    c.push("refs/heads/main", oid(7));
    let (h, dir) = (host(), Dir::new(WRITER));
    let hosted = HostedDir { home: Some(dir.home()), viewer: Some(AccountId(DbId(WRITER))), ..Default::default() };
    let m = &c.members[0];
    let r = Repo { host: &h, at: dir.home(), core: &m.core, meta: &m.meta, dir: &hosted };
    let counts =
        |v: &Value| (v["commits"].clone(), v["additions"].clone(), v["deletions"].clone(), v["changed_files"].clone());
    let before = get_pull(&r, "2");
    assert_eq!(counts(before.value()), (json!(0), json!(0), json!(0), json!(0)));
    assert_eq!(*hosted.asked.borrow(), vec![(oid(7), oid(2))], "the current base tip, not the opening one");
    hosted
        .compares
        .borrow_mut()
        .push(((oid(7), oid(2)), Compare { commits: 2, additions: 5, deletions: 3, changed_files: 4 }));
    let after = get_pull(&r, "2");
    assert_eq!(counts(after.value()), (json!(2), json!(5), json!(3), json!(4)));
    let q = r#"query { repository(owner: "o", name: "r") { pullRequest(number: 2) {
        additions deletions commits { totalCount } } } }"#;
    let v = query(&Request::parse(q, None, None).unwrap(), Some(&r));
    let pr = &v["data"]["repository"]["pullRequest"];
    assert_eq!((&pr["additions"], &pr["deletions"], &pr["commits"]["totalCount"]), (&json!(5), &json!(3), &json!(2)));
}

/// `rest:branches`' branch protection, as BF-56 seeds its rule: a `PUT` on a branch with a rule edits that rule rather
/// than adding a second, its `contexts` and `checks` both become required names, the reply and a `GET` render the rule
/// the entry left, and a `DELETE` leaves the branch unprotected.
#[test]
fn branch_protection_put_edits_the_branch_s_rule_and_delete_removes_it() {
    use graftyard_api::protection::{get, plan_delete, plan_put, saved};
    let mut c = seeded();
    let (h, dir) = (host(), Dir::new(OWNER));
    let before = c.repo(0, &h, &dir).rules();
    assert_eq!(before.len(), 1, "seeded's rule on main");
    let body = json!({
        "required_status_checks": { "strict": true, "contexts": ["build"], "checks": [{ "context": "test", "app_id": 2 }] },
        "enforce_admins": true, "required_pull_request_reviews": null, "restrictions": null,
    });
    let op = plan_put(&c.repo(0, &h, &dir), "main", &body).unwrap();
    let IssueOut::Id(id) = c.commit(OWNER, op).unwrap() else { panic!() };
    let r = c.repo(0, &h, &dir);
    assert_eq!((r.rules().len(), id), (1, before[0].id), "the same rule, edited");
    assert!(r.is_required(&name("refs/heads/main"), "build", Some(AppId(DbId(9)))));
    assert!(r.is_required(&name("refs/heads/main"), "test", Some(AppId(DbId(2)))));
    assert!(!r.is_required(&name("refs/heads/main"), "test", Some(AppId(DbId(9)))), "test only from App 2");
    assert!(!r.is_required(&name("refs/heads/main"), "ci", None), "the PUT replaced the old checks");
    let reply = saved(&ack(IssueOut::Id(id)), &r, "main");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.value()["required_status_checks"]["contexts"], json!(["build", "test"]));
    assert_eq!(reply.value()["enforce_admins"]["enabled"], json!(true));
    assert_eq!(get(&r, "main").value(), reply.value());
    // M7-WP11: `required_signatures` turns the signature rule on and off without touching the rest of the rule, and
    // a later protection `PUT` keeps it, as GHES's `PUT` takes no such key.
    {
        use graftyard_api::protection::{get_signatures, plan_signatures, signatures_saved};
        let path = "/repos/{owner}/{repo}/branches/{branch}/protection/required_signatures";
        keep_rest("protection_signatures_off", path, &get_signatures(&r, "main"));
        assert_eq!(get_signatures(&r, "main").value()["enabled"], json!(false));
        let (op, checks) =
            (plan_signatures(&r, "main", true).unwrap(), r.rules()[0].protection.clone().unwrap().checks);
        c.commit(OWNER, op).unwrap();
        let on = c.repo(0, &h, &dir);
        keep_rest_as("protection_signatures_post", "POST", path, &signatures_saved(&on, "main", true));
        assert_eq!(get_signatures(&on, "main").value()["enabled"], json!(true));
        assert!(on.rules()[0].protection.as_ref().unwrap().signatures);
        assert_eq!(on.rules()[0].protection.as_ref().unwrap().checks, checks, "only signatures changed");
        let op = plan_put(&on, "main", &body).unwrap();
        c.commit(OWNER, op).unwrap();
        let kept = c.repo(0, &h, &dir);
        assert!(kept.rules()[0].protection.as_ref().unwrap().signatures, "a protection PUT keeps required_signatures");
        assert_eq!(get(&kept, "main").value()["required_signatures"]["enabled"], json!(true));
        let op = plan_signatures(&kept, "main", false).unwrap();
        c.commit(OWNER, op).unwrap();
        let off = c.repo(0, &h, &dir);
        assert_eq!(signatures_saved(&off, "main", false).status, 204);
        assert!(!off.rules()[0].protection.as_ref().unwrap().signatures);
        assert_eq!(plan_signatures(&off, "f", true).unwrap_err().status, 404);
        assert_eq!(get_signatures(&off, "f").status, 404);
    }
    let r = c.repo(0, &h, &dir);
    // A body missing one of GitHub's four required keys, or naming a wildcard branch, is 422 before any commit.
    assert_eq!(plan_put(&r, "main", &json!({ "required_status_checks": null })).unwrap_err().status, 422);
    assert_eq!(plan_put(&r, "rel*", &body).unwrap_err().status, 422);
    assert_eq!(get(&r, "f").status, 404);

    let op = plan_delete(&r, "main").unwrap();
    let out = c.commit(OWNER, op).unwrap();
    let r = c.repo(0, &h, &dir);
    assert_eq!(saved(&ack(out), &r, "main").status, 204);
    assert_eq!(get(&r, "main").status, 404);
    assert!(!r.is_required(&name("refs/heads/main"), "build", None));
    assert_eq!(plan_delete(&r, "main").unwrap_err().status, 404);
    // A writer's PUT is refused by the leader, as `SetRule` needs admin.
    let op = plan_put(&r, "main", &body).unwrap();
    assert!(matches!(c.commit(WRITER, op), Err(IssueErr::Forbidden)));

    // BF-37: `merge_queue` sets the rule's queue from GHES's ruleset parameters; a later PUT without the key keeps it,
    // `null` removes it, and a parameter out of GHES's bounds is 422.
    let mq = json!({ "check_response_timeout_minutes": 10, "grouping_strategy": "ALLGREEN", "max_entries_to_build": 4,
        "min_entries_to_merge": 1, "max_entries_to_merge": 3, "min_entries_to_merge_wait_minutes": 0, "merge_method": "SQUASH" });
    let mut with = body.clone();
    with["merge_queue"] = mq;
    let put = |c: &mut Chain, b: &Value| {
        let op = plan_put(&c.repo(0, &h, &dir), "main", b);
        op.map(|op| c.commit(OWNER, op).unwrap()).map_err(|r| r.status)
    };
    let queue = |c: &Chain| graftyard_git::queue::queue_settings(&c.repo(0, &h, &dir).rules());
    put(&mut c, &with).unwrap();
    let q = queue(&c).expect("a queue");
    assert_eq!((q.max_build, q.max_merge, q.min_merge, q.check_timeout_minutes), (4, 3, 1, 10));
    assert_eq!((q.grouping, q.method), (Grouping::AllGreen, MergeMethod::Squash));
    put(&mut c, &body).unwrap();
    assert!(queue(&c).is_some(), "a PUT without merge_queue keeps the queue");
    with["merge_queue"]["max_entries_to_build"] = json!(101);
    assert_eq!(put(&mut c, &with), Err(422));
    with["merge_queue"] = Value::Null;
    put(&mut c, &with).unwrap();
    assert!(queue(&c).is_none(), "null removes it");
}

/// `write-identity`: a write whose token row the edge took from its cache is refused at `decide` once the token is
/// revoked, and the member renders that refusal as the edge renders a token it refuses at the front: HTTP 401 with
/// GHES's `basic-error` "Bad credentials" for every REST and API write the edge may take from the cache, and HTTP 401
/// with `{"message": "Bad credentials"}` for a GraphQL mutation. On main a GraphQL mutation answered it at 200, and a
/// label or issue-labels write at 403.
#[test]
fn a_revoked_tokens_write_is_refused_at_decide_with_the_fronts_401() {
    use graftyard_api::hosted::{HostedDir, Render, What, render_err, render_merge_err};
    let mut c = seeded();
    let label = |name: &str| IssueOp::DefineLabel {
        id: None,
        name: LabelName(name.into()),
        color: [0x11, 0x22, 0x33],
        description: None,
    };
    // The same write passes before the revocation, so the refusal below is the revocation's.
    assert!(c.commit(WRITER, label("before")).is_ok());
    c.revoke(WRITER);
    let refused = c.commit(WRITER, label("after")).expect_err("decide reads the revoked row");
    assert!(matches!(refused, IssueErr::Unauthorized(_)), "{refused:?}");
    // The owner's token is not revoked: only the revoked caller is refused.
    assert!(c.commit(OWNER, label("owner")).is_ok());

    let render = |what: What| Render {
        host: host().name().to_owned(),
        isolation: false,
        dir: HostedDir::default(),
        what,
        doc: None,
    };
    let rest = json!({ "message": "Bad credentials", "documentation_url":
        "https://docs.github.com/enterprise-server@3.22/rest", "status": "401" });
    for what in [
        What::LabelCreated,
        What::IssueLabels { n: 1, empty: false },
        What::ReviewCommentCreated { n: 2 },
        What::CheckRunCreated { id: 0 },
        What::ReleaseCreated,
        What::ReleaseUpdated,
        What::Deleted,
        What::StatusCreated { sha: oid(2), id: 1 },
        What::Protection { branch: "main".into(), signatures: None },
        What::AgentPolicy,
        What::Task { created: true, contents: true },
        What::Lease { created: true },
    ] {
        let w = render_err(&render(what.clone()), &refused);
        assert_eq!((w.status, w.body.as_ref()), (401, Some(&rest)), "{what:?}");
    }
    let gql = What::Graphql {
        query: "mutation { addComment { clientMutationId } }".into(),
        variables: Value::Null,
        field: "addComment".into(),
        subject: Some(1),
    };
    let bad = json!({ "message": "Bad credentials", "status": "401" });
    let w = render_err(&render(gql.clone()), &refused);
    assert_eq!((w.status, w.body.as_ref()), (401, Some(&bad)));
    let merge = graftyard_git::merge::MergeError::Unauthorized(graftyard_identity::CredentialRefusal::Revoked);
    let w = render_merge_err(&render(gql.clone()), &merge);
    assert_eq!((w.status, w.body.as_ref()), (401, Some(&bad)));
    // Any other refusal of a mutation keeps GraphQL's error shape at 200.
    assert_eq!(render_err(&render(gql), &IssueErr::NotFound).status, 200);
}

/// The web app's chrome reads (`decisions/OPEN-QUESTIONS.md`, F61): branches, tags, labels, assignees, teams, check
/// suites, and reactions, each kept for `gh/validate.py` against the pinned description. The data is uneven on
/// purpose: a branch whose name sorts before `main` and is protected by a rule on `main` only, an annotated tag whose
/// object is not its commit, labels whose case-folded order differs from their byte order, suites from two Apps on
/// one commit and a run whose suite has no row, and a comment on another issue.
#[test]
fn the_web_apps_chrome_reads_render_ghes_shapes() {
    use graftyard_api::rest::{
        RepoTeam, list_assignees, list_branches, list_check_suites_for_ref, list_labels, list_reactions, list_tags,
        list_teams,
    };
    use graftyard_identity::RepoPermission as P;
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/Feature", oid(2));
    c.push("refs/heads/zed", oid(3));
    c.push("refs/tags/v1", oid(7));
    c.push("refs/tags/v2", oid(3));
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    c.commit(OWNER, protect(&["ci"])).unwrap();
    for (name, color) in [("bug", [1, 2, 3]), ("Alpha", [4, 5, 6]), ("beta", [7, 8, 9])] {
        c.commit(OWNER, IssueOp::DefineLabel { id: None, name: LabelName(name.into()), color, description: None })
            .unwrap();
    }
    c.commit(
        READER,
        IssueOp::OpenIssue { title: "t".into(), body: "b".into(), labels: SmallVec::new(), assignees: SmallVec::new() },
    )
    .unwrap();
    let comment = match c
        .commit(READER, IssueOp::Comment { on: CommentTarget::Issue(IssueNumber(1)), body: "c".into(), reply_to: None })
        .unwrap()
    {
        IssueOut::Id(id) => id.0,
        other => panic!("{other:?}"),
    };
    // Two suites on commit 3: App 5's suite 1 (row and two runs), and App 6's run 50 whose suite 9 has no row, as a
    // `POST /check-runs` run makes. Commit 1 has a run of its own, which must not be counted on commit 3.
    let mut other_app = run(50, 3, "lint", None);
    if let IssueOp::RecordCheck(u) = &mut other_app {
        u.app = AppId(DbId(6));
        u.suite = CheckSuiteId(DbId(9));
    }
    c.commit(WRITER, run(40, 3, "build", Some(CheckConclusion::Success))).unwrap();
    c.commit(WRITER, run(41, 3, "test", Some(CheckConclusion::Failure))).unwrap();
    c.commit(WRITER, other_app).unwrap();
    c.commit(WRITER, run(42, 1, "build", Some(CheckConclusion::Success))).unwrap();
    c.entry(
        EntryBody::Events(vec![graftyard_git::repo::RepoEvent::CheckSuite(graftyard_git::issues::CheckSuiteUpdate {
            suite: CheckSuiteId(DbId(1)),
            app: AppId(DbId(5)),
            head_sha: oid(3),
            head_branch: Some(name("refs/heads/zed")),
            version: 1,
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Failure),
        })]),
        TierSet::METADATA,
    );

    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);

    let branches = list_branches(&r, "");
    let got: Vec<(&str, bool, &str)> = branches
        .value()
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["name"].as_str().unwrap(), b["protected"].as_bool().unwrap(), b["commit"]["sha"].as_str().unwrap()))
        .collect();
    let hex = |n: u8| oid(n).hex();
    assert_eq!(got, [("Feature", false, &*hex(2)), ("main", true, &*hex(1)), ("zed", false, &*hex(3))]);
    keep_rest("web-branches", "/repos/{owner}/{repo}/branches", &branches);
    let only = |q: &str| -> Vec<String> {
        list_branches(&r, q).value().as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap().into()).collect()
    };
    assert_eq!(only("protected=true"), ["main"]);
    assert_eq!(only("protected=false"), ["Feature", "zed"]);
    let paged = list_branches(&r, "per_page=2&page=1");
    assert_eq!(paged.value().as_array().unwrap().len(), 2);
    assert!(next(&paged).is_some_and(|l| l.contains("page=2")), "{:?}", paged.header("link"));

    // v1 is annotated: its ref names the tag object 7, which peels to commit 1. v2 is lightweight.
    let peeled: std::collections::BTreeMap<String, graftyard_git::refs::ObjectId> =
        [("v1".to_owned(), oid(1))].into_iter().collect();
    let tags = list_tags(&r, "", &peeled);
    let got: Vec<(&str, &str)> = tags
        .value()
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["name"].as_str().unwrap(), t["commit"]["sha"].as_str().unwrap()))
        .collect();
    assert_eq!(got, [("v2", &*hex(3)), ("v1", &*hex(1))]);
    keep_rest("web-tags", "/repos/{owner}/{repo}/tags", &tags);

    let labels = list_labels(&r, "");
    let got: Vec<&str> = labels.value().as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(got, ["Alpha", "beta", "bug"]);
    keep_rest("web-labels", "/repos/{owner}/{repo}/labels", &labels);

    // A reader cannot be assigned; the owner and a writer can, in login order, each once.
    let (o, w, rd) = (AccountId(DbId(OWNER)), AccountId(DbId(WRITER)), AccountId(DbId(READER)));
    let people = [(rd, Some(P::Read)), (w, Some(P::Write)), (o, Some(P::Admin)), (w, Some(P::Write))];
    let assignees = list_assignees(&r, &people, "");
    let got: Vec<&str> = assignees.value().as_array().unwrap().iter().map(|u| u["login"].as_str().unwrap()).collect();
    assert_eq!(got, ["alice", "o"]);
    keep_rest("web-assignees", "/repos/{owner}/{repo}/assignees", &assignees);

    let team = |id, name: &str, permission| RepoTeam { id, name: name.into(), slug: name.to_lowercase(), permission };
    let teams = list_teams(&r, vec![team(12, "ops", P::Maintain), team(11, "Core", P::Write)], "");
    let got: Vec<(&str, &str, bool, bool)> = teams
        .value()
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let p = &t["permissions"];
            (t["slug"].as_str().unwrap(), t["permission"].as_str().unwrap(), p["push"] == true, p["admin"] == true)
        })
        .collect();
    assert_eq!(got, [("core", "push", true, false), ("ops", "maintain", true, false)]);
    keep_rest("web-teams", "/repos/{owner}/{repo}/teams", &teams);
    assert_eq!(list_teams(&r, Vec::new(), "").value(), &json!([]));

    // Commit 3's raw object, as the edge reads it from the git cache for `head_commit`.
    let raw = format!(
        "tree {}\nparent {}\nauthor A U <a@example.com> 1700000000 +0000\ncommitter C M <c@example.com> 1700000100 +0000\n\nthe subject\n",
        hex(9),
        hex(1)
    );
    let suites_of = |q: &str| list_check_suites_for_ref(&r, oid(3), raw.as_bytes(), q);
    let suites = suites_of("");
    let v = suites.value();
    let got: Vec<(i64, &str, Option<&str>, u64)> = v["check_suites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let runs = s["latest_check_runs_count"].as_u64().unwrap();
            (s["id"].as_i64().unwrap(), s["status"].as_str().unwrap(), s["head_branch"].as_str(), runs)
        })
        .collect();
    assert_eq!(v["total_count"], 2);
    let head = &v["check_suites"][1]["head_commit"];
    assert_eq!((head["id"].as_str(), head["tree_id"].as_str()), (Some(&*hex(3)), Some(&*hex(9))));
    assert_eq!((&head["message"], &head["author"]["email"]), (&json!("the subject"), &json!("a@example.com")));
    assert_eq!(head["committer"]["name"], "C M");
    assert_eq!(got, [(9, "in_progress", None, 1), (1, "completed", Some("zed"), 2)]);
    keep_rest("web-check-suites", "/repos/{owner}/{repo}/commits/{ref}/check-suites", &suites);
    let ids = |q: &str| -> Vec<i64> {
        let reply = suites_of(q);
        reply.value()["check_suites"].as_array().unwrap().iter().map(|s| s["id"].as_i64().unwrap()).collect()
    };
    assert_eq!(ids("app_id=6"), [9]);
    assert_eq!(ids("check_name=test"), [1]);
    assert_eq!(ids("check_name=nope"), Vec::<i64>::new());
    assert_eq!(list_check_suites_for_ref(&r, oid(1), raw.as_bytes(), "").value()["total_count"], 1, "commit 1's run");

    let on_issue = list_reactions(&r, &["issues", "1"], "");
    assert_eq!((on_issue.status, on_issue.value()), (200, &json!([])));
    keep_rest("web-issue-reactions", "/repos/{owner}/{repo}/issues/{issue_number}/reactions", &on_issue);
    let id = comment.to_string();
    let on_comment = list_reactions(&r, &["issues", "comments", &id], "");
    assert_eq!(on_comment.status, 200);
    keep_rest("web-comment-reactions", "/repos/{owner}/{repo}/issues/comments/{comment_id}/reactions", &on_comment);
    assert_eq!(list_reactions(&r, &["issues", "9"], "").status, 404);
    assert_eq!(list_reactions(&r, &["issues", "comments", "424242"], "").status, 404);
}

/// `raw-content`'s plan: the longest ref that names a commit wins (a branch `a/b` over a branch `a` holding `b/x`),
/// `HEAD` is the default branch, a full commit id and a tag resolve, and a ref with no path or no ref at all is no
/// file. Every answer, the 404 too, carries the sandbox CSP and `nosniff`, and text is never served as HTML.
#[test]
fn raw_resolves_the_longest_ref_and_every_answer_is_sandboxed_text() {
    use graftyard_api::raw::{self, RawAsk};
    let mut c = Chain::new(1);
    c.commit(OWNER, IssueOp::Settings(settings())).unwrap();
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/a", oid(2));
    c.push("refs/heads/a/b", oid(3));
    c.push("refs/tags/v1", oid(4));
    let (h, dir) = (host(), Dir::new(OWNER));
    let r = c.repo(0, &h, &dir);
    let ask = |commit, path: &str| Some(RawAsk { commit, path: path.into() });
    assert_eq!(raw::plan(&r, "a/b/x"), ask(oid(3), "x"));
    assert_eq!(raw::plan(&r, "a/c/x"), ask(oid(2), "c/x"));
    assert_eq!(raw::plan(&r, "HEAD/README.md"), ask(oid(1), "README.md"));
    assert_eq!(raw::plan(&r, "refs/heads/main/docs/a.md"), ask(oid(1), "docs/a.md"));
    assert_eq!(raw::plan(&r, "v1/x"), ask(oid(4), "x"));
    assert_eq!(raw::plan(&r, &format!("{}/x", oid(9).hex())), ask(oid(9), "x"));
    for none in ["main", "main/", "nope/x", ""] {
        assert_eq!(raw::plan(&r, none), None, "{none:?}");
    }
    for (reply, status, ty) in [
        (raw::file(b"<script>alert(1)</script>".to_vec(), "ab", false), 200, "text/plain; charset=utf-8"),
        (raw::file(vec![0x89, b'P', 0], "cd", true), 200, "application/octet-stream"),
        (raw::not_found(), 404, "text/plain; charset=utf-8"),
    ] {
        assert_eq!(reply.status, status);
        assert_eq!(reply.header("content-type"), Some(ty));
        assert_eq!(
            reply.header("content-security-policy"),
            Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
        );
        assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    }
    assert_eq!(raw::file(Vec::new(), "ab", false).header("etag"), Some("\"ab\""));
}

/// `rest:git` reads rendered from the raw objects git stores, against what api.github.com answered for
/// `octocat/Hello-World` on 2026-12-03 (the commit `7fd1a60`, its tree, and the README blob), less the host and the
/// repository's id: the same values field for field. Then the refusals the oracle gave, and the ref routes on the
/// fold.
#[test]
fn rest_git_objects_render_githubs_values_from_raw_objects() {
    use graftyard_api::git_objects::{self as g, Object};
    let (h, dir) = (host(), Dir::new(OWNER));
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    c.push("refs/heads/main2", oid(2));
    c.push("refs/heads/feature/a", oid(3));
    c.push("refs/tags/v1", oid(4));
    let r = c.repo(0, &h, &dir);
    let hex = |s: &str| graftyard_git::refs::ObjectId::parse_hex(s.as_bytes()).unwrap();
    let api = "https://ghes.example.com/api/v3/repos/o/r";
    let web = "https://ghes.example.com/o/r";
    let raw = b"tree b4eecafa9be2f2006ce1b709d6857b07069b4608\nparent 553c2077f0edc3d5dc5d17262f6aa498e69d6f8e\n\
parent 762941318ee16e59dabbacb1b4049eec22f0d303\nauthor The Octocat <octocat@nowhere.com> 1331075210 -0800\n\
committer The Octocat <octocat@nowhere.com> 1331075210 -0800\n\nMerge pull request #6 from Spaceghost/patch-1\n\n\
New line at end of file.";
    let sha = "7fd1a60b01f91b314f59955a4e4d4e80d8edf11d";
    let commit = g::commit(&r, &hex(sha), &Object { kind: "commit".into(), bytes: raw.to_vec() });
    let got = &commit;
    let who = json!({ "name": "The Octocat", "email": "octocat@nowhere.com", "date": "2012-03-06T23:06:50Z" });
    let parent =
        |p: &str| json!({ "sha": p, "url": format!("{api}/git/commits/{p}"), "html_url": format!("{web}/commit/{p}") });
    let node =
        |kind: &str, id: &str| graftyard_git::pack::b64::encode(format!("{:02}:{kind}7:{id}", kind.len()).as_bytes());
    assert_eq!(got.status, 200);
    assert_eq!(
        got.value(),
        &json!({
            "sha": sha, "node_id": node("Commit", sha), "url": format!("{api}/git/commits/{sha}"),
            "html_url": format!("{web}/commit/{sha}"), "author": who, "committer": who,
            "tree": { "sha": "b4eecafa9be2f2006ce1b709d6857b07069b4608",
                      "url": format!("{api}/git/trees/b4eecafa9be2f2006ce1b709d6857b07069b4608") },
            "message": "Merge pull request #6 from Spaceghost/patch-1\n\nNew line at end of file.",
            "parents": [parent("553c2077f0edc3d5dc5d17262f6aa498e69d6f8e"), parent("762941318ee16e59dabbacb1b4049eec22f0d303")],
            "verification": { "verified": false, "reason": "unsigned", "signature": null, "payload": null, "verified_at": null },
        })
    );
    // `node` is the oracle's form: with the oracle's repository id it gives the oracle's node id.
    let oracle = |kind: &str, id: &str| {
        graftyard_git::pack::b64::encode(format!("{:02}:{kind}1296269:{id}", kind.len()).as_bytes())
    };
    assert_eq!(oracle("Commit", sha), "MDY6Q29tbWl0MTI5NjI2OTo3ZmQxYTYwYjAxZjkxYjMxNGY1OTk1NWE0ZTRkNGU4MGQ4ZWRmMTFk");
    assert_eq!(
        oracle("Blob", "980a0d5f19a64b4b30a87d4206aade58726b60e3"),
        "MDQ6QmxvYjEyOTYyNjk6OTgwYTBkNWYxOWE2NGI0YjMwYTg3ZDQyMDZhYWRlNTg3MjZiNjBlMw=="
    );
    let tree = "b4eecafa9be2f2006ce1b709d6857b07069b4608";
    let blob = "980a0d5f19a64b4b30a87d4206aade58726b60e3";
    let listing = format!("100644 blob {blob}      13\tREADME\0").into_bytes();
    let tree_reply = g::tree(&r, &hex(tree), &Object { kind: "tree".into(), bytes: listing });
    let got = &tree_reply;
    assert_eq!(
        got.value(),
        &json!({ "sha": tree, "url": format!("{api}/git/trees/{tree}"), "truncated": false, "tree": [{
            "path": "README", "mode": "100644", "type": "blob", "sha": blob, "size": 13,
            "url": format!("{api}/git/blobs/{blob}") }] })
    );
    // A subtree's mode is six digits, and a submodule has no size and no url.
    let listing = format!("040000 tree {tree}       -\tsrc\x00160000 commit {sha}       -\tvendor\0").into_bytes();
    let got = g::tree(&r, &hex(tree), &Object { kind: "tree".into(), bytes: listing });
    assert_eq!(
        got.value()["tree"][0],
        json!({ "path": "src", "mode": "040000", "type": "tree", "sha": tree,
        "url": format!("{api}/git/trees/{tree}") })
    );
    assert_eq!(got.value()["tree"][1], json!({ "path": "vendor", "mode": "160000", "type": "commit", "sha": sha }));
    let blob_reply = g::blob(&r, &hex(blob), &Object { kind: "blob".into(), bytes: b"Hello World!\n".to_vec() });
    let got = &blob_reply;
    assert_eq!(
        got.value(),
        &json!({ "sha": blob, "node_id": node("Blob", blob), "size": 13, "url": format!("{api}/git/blobs/{blob}"),
                 "content": "SGVsbG8gV29ybGQhCg==\n", "encoding": "base64" })
    );
    // Base64 breaks at 60 characters, as GitHub's does (`git/git` COPYING: "CiBOb3Rl...R1BM\nIGFz...").
    let long = g::blob(&r, &hex(blob), &Object { kind: "blob".into(), bytes: vec![b'a'; 100] });
    let lines: Vec<&str> = long.value()["content"].as_str().unwrap().split_terminator('\n').collect();
    assert_eq!(lines.iter().map(|l| l.len()).collect::<Vec<_>>(), [60, 60, 16]);
    // The oracle's `git/git` v2.0.0 tag, whose message keeps its last newline.
    let tag = b"object e156455ea49124c140a67623f22a393db62d5d98\ntype commit\ntag v2.0.0\n\
tagger Junio C Hamano <gitster@pobox.com> 1401300269 -0700\n\nGit 2.0\n";
    let t = "18a07354e33f86c8349ffdc300d9087876658264";
    let tag_reply = g::tag(&r, &hex(t), &Object { kind: "tag".into(), bytes: tag.to_vec() });
    let got = &tag_reply;
    assert_eq!(got.value()["message"], "Git 2.0\n");
    assert_eq!(got.value()["tag"], "v2.0.0");
    assert_eq!(
        got.value()["tagger"],
        json!({ "name": "Junio C Hamano", "email": "gitster@pobox.com", "date": "2014-05-28T18:04:29Z" })
    );
    assert_eq!(
        got.value()["object"],
        json!({ "sha": "e156455ea49124c140a67623f22a393db62d5d98", "type": "commit",
        "url": format!("{api}/git/commits/e156455ea49124c140a67623f22a393db62d5d98") })
    );
    // An object of another kind than the route's is the route's 404, with the route's page.
    let wrong = g::commit(&r, &hex(blob), &Object { kind: "blob".into(), bytes: b"x".to_vec() });
    assert_eq!(
        (wrong.status, wrong.value()["documentation_url"].as_str().unwrap()),
        (404, "https://docs.github.com/enterprise-server@3.22/rest/git/commits#get-a-commit-object")
    );
    assert_eq!(g::bad_sha().status, 422);
    // Refs on the fold: one by name, and every ref under a prefix in name order, `[]` when none.
    let one = g::get_ref(&r, "heads/main");
    assert_eq!((one.status, one.value()["object"]["sha"].as_str().unwrap()), (200, oid(1).hex().as_str()));
    assert_eq!(one.value()["node_id"], graftyard_git::pack::b64::encode(b"03:Ref7:refs/heads/main"));
    assert_eq!(g::get_ref(&r, "heads/nope").status, 404);
    let names = |p: &str| -> Vec<String> {
        g::matching_refs(&r, p)
            .value()
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["ref"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names("heads/main"), ["refs/heads/main", "refs/heads/main2"]);
    assert_eq!(names("heads/feature"), ["refs/heads/feature/a"]);
    assert_eq!(names("heads/nope"), Vec::<String>::new());
    for (case, path, reply) in [
        ("git-commit", "/repos/{owner}/{repo}/git/commits/{commit_sha}", &commit),
        ("git-tree", "/repos/{owner}/{repo}/git/trees/{tree_sha}", &tree_reply),
        ("git-blob", "/repos/{owner}/{repo}/git/blobs/{file_sha}", &blob_reply),
        ("git-tag", "/repos/{owner}/{repo}/git/tags/{tag_sha}", &tag_reply),
        ("git-ref", "/repos/{owner}/{repo}/git/ref/{ref}", &one),
        ("git-matching-refs", "/repos/{owner}/{repo}/git/matching-refs/{ref}", &g::matching_refs(&r, "heads/")),
        ("git-not-found", "/repos/{owner}/{repo}/git/commits/{commit_sha}", &wrong),
    ] {
        keep_rest(case, path, reply);
    }
}

/// `rest:git` writes (format 32.44): the git cache's job each route plans, and the 201 it renders with `Location`. A
/// commit planned from octocat/Hello-World's own fields is that commit's bytes, so its id is the oracle's
/// (`7fd1a60b...`, git's own `hash-object` of them); a request with no author is the writer's at the edge's time, and
/// the committer follows the author. Then the refusals the body alone settles.
#[test]
fn rest_git_writes_plan_the_cache_job_and_render_201_with_location() {
    use graftyard_api::git_objects::{self as g, Written};
    let (h, dir) = (host(), Dir::new(OWNER));
    let mut c = Chain::new(1);
    c.push("refs/heads/main", oid(1));
    let r = c.repo(0, &h, &dir);
    let api = "https://ghes.example.com/api/v3/repos/o/r";
    let who =
        g::Writer { login: "mona", email: "7+mona@users.noreply.ghes.example.com", at: Timestamp(1_700_000_000_000) };
    let raw = |job: &Value| graftyard_git::pack::b64::decode(job["raw"].as_str().unwrap()).unwrap();
    let octocat = json!({ "name": "The Octocat", "email": "octocat@nowhere.com", "date": "2012-03-06T15:06:50-08:00" });
    let body = json!({
        "message": "Merge pull request #6 from Spaceghost/patch-1\n\nNew line at end of file.",
        "tree": "b4eecafa9be2f2006ce1b709d6857b07069b4608",
        "parents": ["553c2077f0edc3d5dc5d17262f6aa498e69d6f8e", "762941318ee16e59dabbacb1b4049eec22f0d303"],
        "author": octocat,
    });
    let job = g::plan_write("commits", &body, &who).unwrap();
    let bytes = raw(&job);
    let id = |kind: &str, b: &[u8]| {
        use sha1::Digest as _;
        let mut h = sha1::Sha1::new();
        h.update(format!("{kind} {}\0", b.len()).as_bytes());
        h.update(b);
        h.finalize().iter().map(|x| format!("{x:02x}")).collect::<String>()
    };
    assert_eq!(id("commit", &bytes), "7fd1a60b01f91b314f59955a4e4d4e80d8edf11d", "{}", String::from_utf8_lossy(&bytes));
    let sha = "7fd1a60b01f91b314f59955a4e4d4e80d8edf11d";
    let w = Written { oid: sha.into(), pack: Some(b"PACK".to_vec()), listing: None };
    let commit = g::written(&r, "commits", &job, &w);
    assert_eq!((commit.status, commit.header("location")), (201, Some(format!("{api}/git/commits/{sha}").as_str())));
    assert_eq!(commit.value()["message"], body["message"]);
    assert_eq!(commit.value()["parents"].as_array().unwrap().len(), 2);
    // No author: the writer, now; the committer is the author.
    let job = g::plan_write("commits", &json!({ "message": "m\n", "tree": sha }), &who).unwrap();
    let text = String::from_utf8(raw(&job)).unwrap();
    assert!(
        text.starts_with(&format!(
            "tree {sha}\nauthor mona <7+mona@users.noreply.ghes.example.com> 1700000000 +0000\ncommitter mona <7+mona@"
        )),
        "{text}"
    );
    assert!(text.ends_with("\n\nm\n"), "the message is kept as sent: {text:?}");
    // F266: the default author is the user's verified address, not an added but unverified one; a user with none
    // verified, or an App, writes the noreply form.
    {
        use graftyard_identity::email::{Address, AddressRow, EmailRows};
        let mut rows = EmailRows::default();
        let (a, z) = (Address::parse("a-unverified@x.example").unwrap(), Address::parse("mona@x.example").unwrap());
        rows.addresses.insert(a, AddressRow { verified: None });
        let host = "ghes.example.com";
        assert_eq!(g::default_email(Some(&rows), 7, "mona", host), "7+mona@users.noreply.ghes.example.com");
        rows.addresses.insert(z, AddressRow { verified: Some(Timestamp(1)) });
        assert_eq!(g::default_email(Some(&rows), 7, "mona", host), "mona@x.example");
        assert_eq!(g::default_email(None, 9, "bot[bot]", host), "9+bot[bot]@users.noreply.ghes.example.com");
        let email = g::default_email(Some(&rows), 7, "mona", host);
        let job = g::plan_write(
            "commits",
            &json!({ "message": "m\n", "tree": sha }),
            &g::Writer { email: &email, login: who.login, at: who.at },
        )
        .unwrap();
        let text = String::from_utf8(raw(&job)).unwrap();
        assert!(
            text.contains("\nauthor mona <mona@x.example> 1700000000 +0000\ncommitter mona <mona@x.example>"),
            "{text}"
        );
    }
    // A signature becomes the gpgsig header, each line after the first indented by one space.
    let sig = "-----BEGIN PGP SIGNATURE-----\n\nabc\n-----END PGP SIGNATURE-----\n";
    let job = g::plan_write("commits", &json!({ "message": "m", "tree": sha, "signature": sig }), &who).unwrap();
    let text = String::from_utf8(raw(&job)).unwrap();
    assert!(
        text.contains("\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n abc\n -----END PGP SIGNATURE-----\n\nm"),
        "{text:?}"
    );
    // Blobs: utf-8 by default, base64 with GitHub's line breaks.
    let blob = g::plan_write("blobs", &json!({ "content": "hi\n" }), &who).unwrap();
    assert_eq!(blob, json!({ "kind": "blob", "content": "aGkK" }));
    let blob64 = g::plan_write("blobs", &json!({ "content": "aG\nkK\n", "encoding": "base64" }), &who).unwrap();
    assert_eq!(blob64, blob);
    let b = "45b983be36b73c0788dc9cbcb76cbb80fc7bb057";
    let blob_reply = g::written(&r, "blobs", &blob, &Written { oid: b.into(), pack: None, listing: None });
    assert_eq!(blob_reply.value(), &json!({ "sha": b, "url": format!("{api}/git/blobs/{b}") }));
    assert_eq!(blob_reply.header("location"), Some(format!("{api}/git/blobs/{b}").as_str()));
    // Trees: Renovate's form, a base and entries by sha, null deleting, or by content.
    let tree = g::plan_write(
        "trees",
        &json!({ "base_tree": sha, "tree": [
            { "path": "a.txt", "mode": "100644", "type": "blob", "sha": b },
            { "path": "gone.txt", "mode": "100644", "type": "blob", "sha": null },
            { "path": "new.txt", "mode": "100644", "type": "blob", "content": "n\n" },
        ] }),
        &who,
    )
    .unwrap();
    assert_eq!(tree["base_tree"], sha);
    assert_eq!(tree["entries"][1]["sha"], Value::Null);
    assert_eq!(tree["entries"][2]["content"], "bgo=");
    let listing = format!("100644 blob {b}       3\ta.txt\0").into_bytes();
    let t = "1f7a7a472abf3dd9643fd615f6da379c4acb3e3a";
    let tree_reply = g::written(&r, "trees", &tree, &Written { oid: t.into(), pack: None, listing: Some(listing) });
    assert_eq!((tree_reply.status, tree_reply.value()["tree"][0]["size"].as_u64()), (201, Some(3)));
    assert_eq!(tree_reply.header("location"), Some(format!("{api}/trees/{t}").as_str()));
    // Tags: the tagger as given.
    let tag = g::plan_write(
        "tags",
        &json!({ "tag": "v1", "message": "one\n", "object": sha, "type": "commit", "tagger": octocat }),
        &who,
    )
    .unwrap();
    let text = String::from_utf8(raw(&tag)).unwrap();
    assert_eq!(
        text,
        format!(
            "object {sha}\ntype commit\ntag v1\ntagger The Octocat <octocat@nowhere.com> 1331075210 -0800\n\none\n"
        )
    );
    let tg = "940bd336248efae0f9ee5bc7b2d5c985887b16ac";
    let tag_reply = g::written(&r, "tags", &tag, &Written { oid: tg.into(), pack: None, listing: None });
    assert_eq!((tag_reply.status, tag_reply.value()["message"].as_str()), (201, Some("one\n")));
    // What the body alone refuses, each 422 with its route's page.
    for (kind, bad) in [
        ("blobs", json!({})),
        ("commits", json!({ "tree": sha })),
        ("commits", json!({ "message": "m", "tree": "nope" })),
        ("commits", json!({ "message": "m", "tree": sha, "parents": ["x"] })),
        ("commits", json!({ "message": "m", "tree": sha, "author": { "name": "a<b", "email": "e" } })),
        ("trees", json!({ "tree": [{ "path": "a", "mode": "100644", "type": "blob" }] })),
        ("trees", json!({ "tree": [{ "path": "a", "mode": "100644", "type": "blob", "sha": b, "content": "x" }] })),
        ("tags", json!({ "tag": "v1", "message": "m", "object": sha, "type": "branch" })),
    ] {
        let got = g::plan_write(kind, &bad, &who).unwrap_err();
        assert_eq!(got.status, 422, "{kind} {bad}");
        assert!(got.value()["documentation_url"].as_str().unwrap().ends_with(g::write_doc(kind)), "{kind}");
    }
    // A missing input once the cache caught up is the route's own 422.
    assert_eq!(g::write_refused("commits", 404, "no commit abc\n").value()["message"], "Tree SHA does not exist");
    assert_eq!(
        g::write_refused("trees", 422, "base_tree is not a valid tree oid\n").value()["message"],
        "base_tree is not a valid tree oid"
    );
    for (case, path, reply) in [
        ("git-create-blob", "/repos/{owner}/{repo}/git/blobs", &blob_reply),
        ("git-create-tree", "/repos/{owner}/{repo}/git/trees", &tree_reply),
        ("git-create-commit", "/repos/{owner}/{repo}/git/commits", &commit),
        ("git-create-tag", "/repos/{owner}/{repo}/git/tags", &tag_reply),
    ] {
        keep_rest_as(case, "POST", path, reply);
    }
}

/// `GET /user/gpg_keys/{id}` and the list (M7-WP11), from a key gpg made: GHES 3.22's `gpg-key` with the primary's
/// `name` and `raw_key`, an `emails` entry per user ID verified only when the account verified it, and the subkey's
/// `primary_key_id`, flags and expiry as gpg printed them.
#[test]
fn gpg_keys_render_ghes_s_gpg_key_from_the_armored_text() {
    use graftyard_api::gpg_keys::{gpg_id, gpg_key_json};
    let armored = include_str!("../../identity/tests/fixtures/gpg-mona.asc");
    let k = graftyard_identity::gpg::parse(armored).unwrap();
    let v = gpg_key_json(&k, "laptop", armored, &["mona@example.com"]);
    assert_eq!(v["id"], json!(gpg_id(0x67963F9E586A0DDA)));
    assert_eq!((v["key_id"].as_str(), v["name"].as_str()), (Some("67963F9E586A0DDA"), Some("laptop")));
    assert_eq!(v["raw_key"].as_str(), Some(armored));
    assert_eq!((v["created_at"].as_str(), &v["expires_at"]), (Some("2026-12-03T10:53:45Z"), &Value::Null));
    let mut emails: Vec<(String, bool)> = v["emails"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["email"].as_str().unwrap().to_owned(), e["verified"].as_bool().unwrap()))
        .collect();
    emails.sort();
    assert_eq!(emails, [("mona@example.com".into(), true), ("mona@work.example".into(), false)]);
    let s = &v["subkeys"][0];
    assert_eq!((s["key_id"].as_str(), &s["primary_key_id"]), (Some("FDB8AA77BCBE15D3"), &v["id"]));
    assert_eq!(s["expires_at"].as_str(), Some("2028-12-02T10:53:46Z"));
    assert_eq!((s["can_sign"].as_bool(), s["can_encrypt_storage"].as_bool()), (Some(false), Some(true)));
    // `public_key` is the key packet, so it decodes to a v4 EdDSA key.
    let p = graftyard_git::pack::b64::decode(v["public_key"].as_str().unwrap()).unwrap();
    assert_eq!((p[0], p[2], p[7]), (0xC6, 4, 22));
    let one = graftyard_api::wire::Reply::json(200, v.clone());
    keep_rest("gpg_key_get", "/user/gpg_keys/{gpg_key_id}", &one);
    keep_rest("gpg_keys_list", "/user/gpg_keys", &graftyard_api::wire::Reply::json(200, json!([v.clone()])));
    keep_rest_as("gpg_key_create", "POST", "/user/gpg_keys", &graftyard_api::wire::Reply::json(201, v));
}

/// M7-WP13's `rest:enterprise-admin` replies (`graftyard_api::enterprise_admin`, sent by the edge's
/// `enterprise_admin`): a created user is `simple-user`, a created org `organization-simple`, a rename GHES's 202, an
/// impersonation token `authorization` whose `scopes` say `repo` whatever was asked (F265), and the suspend, delete and
/// token-delete routes 204 with no body. A site admin renders `site_admin: true` wherever a `simple-user` names it, from
/// the install's `Authz` the edge read into the directory; anyone else, and every account where none was read, false.
#[test]
fn enterprise_admin_replies_render_ghes_shapes_and_site_admin() {
    use graftyard_api::enterprise_admin::{
        authorization, impersonated_by, impersonation_title, organization_simple, rename_queued,
    };
    use graftyard_api::hosted::HostedDir;
    use graftyard_api::wire::{Reply, account_json, simple_user};
    use graftyard_identity::ScopeSet;
    let h = Host::new("ghes.graftyard.test", false).unwrap();
    let (admin, user, org) = (AccountId(DbId(7)), AccountId(DbId(42)), AccountId(DbId(43)));
    let dir = HostedDir {
        logins: [(7, "root".to_owned()), (42, "mona".to_owned())].into(),
        site_admins: [7].into(),
        ..HostedDir::default()
    };
    assert_eq!(simple_user(&h, &dir, Some(admin))["site_admin"], json!(true));
    assert_eq!(simple_user(&h, &dir, Some(user))["site_admin"], json!(false));
    // No install fold read: false, as every directory before M7-WP13 rendered it.
    let none = HostedDir { site_admins: Default::default(), ..dir.clone() };
    assert_eq!(simple_user(&h, &none, Some(admin))["site_admin"], json!(false));
    keep_rest_as(
        "ea_create_user",
        "POST",
        "/admin/users",
        &Reply::json(201, account_json(&h, user, "mona", false, false)),
    );
    let admin_user = simple_user(&h, &dir, Some(admin));
    keep_rest_as("ea_create_user_site_admin", "POST", "/admin/users", &Reply::json(201, admin_user));
    let o = organization_simple(&h, org, "octo-org");
    assert_eq!(
        (o["login"].as_str(), o["url"].as_str()),
        (Some("octo-org"), Some("https://ghes.graftyard.test/api/v3/orgs/octo-org"))
    );
    keep_rest_as("ea_create_org", "POST", "/admin/organizations", &Reply::json(201, o));
    keep_rest_as(
        "ea_rename_user",
        "PATCH",
        "/admin/users/{username}",
        &Reply::json(202, rename_queued(&h, false, user)),
    );
    let r = rename_queued(&h, true, org);
    assert_eq!(r["url"].as_str(), Some("https://ghes.graftyard.test/api/v3/organizations/43"));
    keep_rest_as("ea_rename_org", "PATCH", "/admin/organizations/{org}", &Reply::json(202, r));
    // The token: the scopes it stores (M7-WP16), normalized as GitHub stores them, its last eight and its hash as
    // stored; one stored before 0x11.6 says `repo`.
    let tok = graftyard_identity::OpaqueToken::new(graftyard_identity::TokenKind::OAuth, [b'a'; 30]).unwrap();
    let title = impersonation_title("root", admin);
    let mona = || account_json(&h, user, "mona", false, false);
    let old = authorization(&h, &tok.text(), &tok.hash(), &title, ScopeSet(1), mona(), Timestamp(1));
    assert_eq!(old["scopes"], json!(["repo"]));
    let asked = ScopeSet::parse(["user", "read:user", "public_repo"]);
    let a = authorization(&h, &tok.text(), &tok.hash(), &title, asked, mona(), Timestamp(1));
    assert_eq!(a["scopes"], json!(["public_repo", "user"]));
    assert!(a["token"].as_str().unwrap().starts_with("gho_"));
    assert_eq!(a["token_last_eight"].as_str(), Some(&tok.text()[tok.text().len() - 8..]));
    assert_eq!(a["hashed_token"].as_str().map(str::len), Some(64));
    keep_rest_as("ea_impersonate", "POST", "/admin/users/{username}/authorizations", &Reply::json(201, a));
    // The `DELETE` finds this admin's tokens by the title, and no other admin's, after a rename too.
    assert!(impersonated_by(&title, admin));
    assert!(impersonated_by(&impersonation_title("root-renamed", admin), admin));
    assert!(!impersonated_by(&title, AccountId(DbId(77))));
    assert!(!impersonated_by("laptop (7)", admin));
    for (case, method, path) in [
        ("ea_suspend", "PUT", "/users/{username}/suspended"),
        ("ea_unsuspend", "DELETE", "/users/{username}/suspended"),
        ("ea_delete_user", "DELETE", "/admin/users/{username}"),
        ("ea_end_impersonation", "DELETE", "/admin/users/{username}/authorizations"),
    ] {
        keep_rest_as(case, method, path, &Reply::empty(204));
    }
}

/// M7-WP6 piece 2b: each `rest:migrations` route's reply, under an org and under `/user`, for `gh/validate.py`
/// against GHES 3.22's description; `lock_repositories: true` is the 422 of a feature this install lacks (F283).
#[test]
fn migrations_replies_are_ghes_s() {
    use graftyard_api::migrations as wire;
    use graftyard_api::wire::Reply;
    use graftyard_git::migrations::{ArchiveState, State, Status, options};
    let (c, h, dir) = (seeded(), host(), Dir::new(WRITER));
    let repo = graftyard_api::activity::minimal_repository(&c.repo(0, &h, &dir));
    let o = options(&json!({ "repositories": ["o/r"], "exclude_attachments": true })).unwrap();
    let mut s = Status::new(
        1_700_000_000_000_123,
        "0b989ba4-242f-41e5-81e1-c7b6966d2516".into(),
        AccountId(DbId(OWNER)),
        true,
        o,
        vec![repo.clone()],
        Timestamp(1_700_000_000_000),
    );
    for (org, base) in [(Some("o"), "/orgs/{org}/migrations"), (None, "/user/migrations")] {
        let tag = if org.is_some() { "org" } else { "user" };
        let owner = graftyard_api::wire::account_json(&h, AccountId(DbId(OWNER)), "o", org.is_some(), false);
        s.state = State::Pending;
        s.archive = ArchiveState::None;
        let made = Reply::json(201, wire::migration(&h, &s, org, owner.clone(), false));
        assert_eq!((made.value()["state"].clone(), made.value().get("archive_url")), (json!("pending"), None));
        keep_rest_as(&format!("migration-{tag}-created"), "POST", base, &made);
        s.state = State::Exported;
        s.archive = ArchiveState::Held { bytes: 10 };
        let one = Reply::json(200, wire::migration(&h, &s, org, owner.clone(), false));
        let url = format!("https://ghes.example.com/api/v3{}", wire::path(org, s.id));
        assert_eq!(one.value()["archive_url"], json!(format!("{url}/archive")));
        assert_eq!(one.value()["repositories"][0]["full_name"], json!("o/r"));
        let list = Reply::json(200, json!([wire::migration(&h, &s, org, owner.clone(), true)]));
        assert_eq!(list.value()[0]["repositories"], json!([]), "exclude=repositories empties the list");
        keep_rest_as(&format!("migration-{tag}-list"), "GET", base, &list);
        // The list pages as `octokit.paginate` follows it: three exports one per page, `exclude` kept on each link.
        let url = format!("https://ghes.example.com/api/v3{}", base.replace("{org}", "o"));
        let three: Vec<Value> = (1..=3).map(|i| json!({ "id": i })).collect();
        let (mut q, mut seen) = ("per_page=1&exclude=repositories".to_owned(), Vec::new());
        loop {
            let p = wire::page(&url, &q, &three);
            seen.extend(p.value().as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap()));
            let Some(n) = next(&p) else { break };
            let n = n.trim_matches(['<', '>']);
            assert!(n.starts_with(&url) && n.contains("exclude=repositories"), "{n}");
            q = n.split_once('?').unwrap().1.to_owned();
        }
        assert_eq!(seen, [1, 2, 3]);
        assert_eq!(wire::page(&url, "", &three).header("link"), None, "one page has no link");
        if org.is_some() {
            keep_rest_as("migration-org-one", "GET", "/orgs/{org}/migrations/{migration_id}", &one);
        }
        let repos = Reply::json(200, json!([repo.clone()]));
        keep_rest_as(
            &format!("migration-{tag}-repositories"),
            "GET",
            &format!("{base}/{{migration_id}}/repositories"),
            &repos,
        );
        let to = wire::archive_redirect("https://ghes.example.com/_services/migration/100/1/abc".into());
        assert_eq!((to.status, to.header("location").is_some()), (302, true));
        keep_rest_as(&format!("migration-{tag}-archive"), "GET", &format!("{base}/{{migration_id}}/archive"), &to);
        let lacks = wire::lacks("lock_repositories", org.is_some());
        assert_eq!(lacks.value()["errors"][0]["field"], json!("lock_repositories"));
        keep_rest_as(&format!("migration-{tag}-lock-refused"), "POST", base, &lacks);
        keep_rest_as(
            &format!("migration-{tag}-invalid"),
            "POST",
            base,
            &wire::invalid("repositories is empty", org.is_some()),
        );
    }
    let base = "/orgs/{org}/migrations/{migration_id}";
    keep_rest_as("migration-org-archive-deleted", "DELETE", &format!("{base}/archive"), &Reply::empty(204));
    keep_rest_as("migration-org-unlocked", "DELETE", &format!("{base}/repos/{{repo_name}}/lock"), &Reply::empty(204));
}

/// F255: an imported record whose archive user has no account here names `GHOST`, the id 0, which REST renders as
/// GHES's `ghost` user and GraphQL as login `ghost`; an author with no account at all (`None`) stays `null` in REST,
/// so `GHOST` and `None` stay apart. No login is read for `GHOST`, since no account has it.
#[test]
fn an_imported_ghost_author_renders_ghes_ghost_and_none_stays_null() {
    let mut c = seeded();
    let issue = |n: u32, author| graftyard_git::repo::RepoEvent::IssueOpened {
        n: IssueNumber(n),
        capture: graftyard_git::issues::IssueCapture {
            id: DbId(9000 + i64::from(n)),
            author,
            title: "imported".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    };
    let ghost = graftyard_git::import::GHOST;
    let tag = TierSet::CORE.union(TierSet::METADATA);
    c.entry(EntryBody::Events(vec![issue(20, Some(ghost)), issue(21, None)]), tag);
    let (h, dir) = (host(), Dir::new(WRITER));
    let r = c.repo(0, &h, &dir);
    let g = graftyard_api::rest::get_issue(&r, "20");
    assert_eq!(g.status, 200);
    let user = &g.value()["user"];
    assert_eq!((user["login"].clone(), user["type"].clone()), (json!("ghost"), json!("User")), "{user}");
    assert_eq!(user["html_url"], json!("https://ghes.example.com/ghost"));
    assert_ne!(user["id"], json!(0), "GHES's ghost id, not the sentinel");
    assert_eq!(graftyard_api::rest::get_issue(&r, "21").value()["user"], Value::Null);
    let q = r#"query { repository(owner: "o", name: "r") { issue(number: 20) { author { login } } } }"#;
    let v = query(&Request::parse(q, None, None).unwrap(), Some(&r));
    assert_eq!(v["data"]["repository"]["issue"]["author"]["login"], json!("ghost"), "{v}");
    let named = graftyard_api::hosted::accounts(&c.members[0].core, &c.members[0].meta);
    assert!(!named.contains(&ghost), "no login is read for GHOST");
}
