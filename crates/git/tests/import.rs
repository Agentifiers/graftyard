//! BF-65 (`build/BUILD-PLAN.md`, M7-WP6) in memory, and the `rest:migrations` round trip: a synthetic `ghe-migrator`
//! archive built from GitHub's documented format (`graftyard_git::migration`), with a webhook, a workflow file, watchers,
//! a merged pull request and `#N` links, imported into `repo:7` on three real `graftyard_raft::Member<RepoCmd>`s. Every
//! consumer that fires something reads the import's entries and finds nothing: `Webhooks`, `ActionsTrigger` (push,
//! pull request and gate), `Notify` and `Email` (`inbox::notices`), `PrSync`, `MergeQueue` and `Insights`. A user's
//! comment after the import is the control: the same readers find it. Numbers, `created_at`, authors and merged state
//! match the archive, `legacy_id` resolves every archive id, and an export of the imported repository is the archive
//! back, record for record. A real GHES export's records (`tests/ghes_real`, F253) map and come back too.

mod common;

use common::*;
use graftyard_actions::trigger::{gate_events, pr_events, push_events};
use graftyard_git::hooks::webhooks;
use graftyard_git::import::{
    GHOST, ImportBatch, ImportCmd, ImportErr, ImportItem, ImportStep, LegacyKind, REPO_FORMAT_IMPORT,
    REPO_FORMAT_IMPORT_BLOBS, importing, legacy_id,
};
use graftyard_git::inbox::notices;
use graftyard_git::issues::{CommentTarget, IssueKind, PrState, ReviewState};
use graftyard_git::migration::{self, Accounts, Git, Records, plan};
use graftyard_git::tiers::{CommentRow, IssueRow, ReleaseRow, ReviewRow, get_rec, n_key, pull_head};
use graftyard_git::watch::{CountsCmd, WatcherRow, WatcherUpdate};
use graftyard_identity::{AuthzEvent, NameEpoch, RepoEntry, RepoName};
use graftyard_raft::{EntryBody, LogEntry};
use graftyard_types::Index;
use serde_json::{Value, json};

const HOST: &str = "ghes.example.com";
const SRC: &str = "octo/tool";

/// The archive's users that exist on this install; `mallory` does not, so her records import as `ghost`.
struct Who;

impl Accounts for Who {
    fn account(&self, login: &str) -> Option<AccountId> {
        match login {
            "alice" => Some(AccountId(DbId(WRITER))),
            "bob" => Some(AccountId(DbId(WRITER2))),
            "carol" => Some(AccountId(DbId(READER))),
            _ => None,
        }
    }
    fn login(&self, id: AccountId) -> Option<String> {
        match id.0.0 {
            WRITER => Some("alice".into()),
            WRITER2 => Some("bob".into()),
            READER => Some("carol".into()),
            _ => None,
        }
    }
}

fn u(login: &str) -> String {
    format!("https://{HOST}/{login}")
}
fn r(path: &str) -> String {
    format!("https://{HOST}/{SRC}{path}")
}
fn hex(n: u32) -> String {
    oid(n).hex()
}

/// The archive's files (F254), by their path in it, with their bytes.
fn file_bytes() -> Vec<(String, &'static [u8])> {
    vec![
        ("attachments/1b2c/shot.png".into(), b"\x89PNG shot".as_slice()),
        ("attachments/3d4e/log.txt".into(), b"a log\n".as_slice()),
        ("release_assets/5f60/tool.tgz".into(), b"tool tarball bytes".as_slice()),
        (migration::lfs_path(SRC, &sha(b"lfs object bytes")), b"lfs object bytes".as_slice()),
    ]
}

fn sha(b: &[u8]) -> Digest {
    use sha2::Digest as _;
    Digest(sha2::Sha256::digest(b).into())
}

/// Each file as the driver placed it: its SHA-256 and size, in sites 0 and 1.
fn placed(b: &[u8]) -> graftyard_git::blob::BlobRef {
    graftyard_git::blob::BlobRef {
        oid: sha(b),
        bytes: b.len() as u64,
        sites: graftyard_types::SiteSet::of([SiteId(0), SiteId(1)]),
    }
}

/// The attachment link the archive's bodies use, and where it points once imported here.
const SHOT: &str = "https://ghes.example.com/storage/user/1/files/1b2c";
const HERE: &str = "graftyard.test";

/// The synthetic archive: numbers out of order and with a gap (1, 3, 4, 7), a merged pull request whose merge
/// commit is on `main`, a closed one, an open one with a review thread, comments that link `#N`, a release, a
/// protected branch, a milestone, a webhook and `.github/workflows` on `main` (the workflow is in the git data, which
/// a run would read on any push or pull request event).
fn archive() -> Records {
    let mut a = Records::default();
    let file = |a: &mut Records, name: &str, v: Value| a.add_file(name, v.to_string().as_bytes()).unwrap().unwrap();
    file(
        &mut a,
        "users_000001.json",
        json!([{ "type": "user", "url": u("alice"), "login": "alice" },
        { "type": "user", "url": u("bob"), "login": "bob" }, { "type": "user", "url": u("mallory"), "login": "mallory" }]),
    );
    file(
        &mut a,
        "repositories_000001.json",
        json!([{ "type": "repository", "url": r(""), "owner": u("octo"), "name": "tool",
        "description": "imported", "website": "", "private": true, "has_issues": true, "has_wiki": false,
        "default_branch": "main", "git_url": "tarball://root/repositories/octo/tool.git", "created_at": "2019-01-02T03:04:05Z",
        "labels": [{ "url": r("/labels/bug#label-9001"), "name": "bug", "color": "d73a4a", "description": "broken",
                     "created_at": "2019-01-02T03:04:06Z" }],
        "webhooks": [{ "payload_url": "https://ci.example.com/hook", "content_type": "json", "events": ["push", "pull_request"],
                       "active": true, "insecure_ssl": "0", "created_at": "2019-01-03T00:00:00Z" }] }]),
    );
    file(
        &mut a,
        "milestones_000001.json",
        json!([{ "type": "milestone", "url": r("/milestones/2"), "repository": r(""),
        "user": u("alice"), "title": "v1", "state": "open", "created_at": "2019-02-01T00:00:00Z" }]),
    );
    file(
        &mut a,
        "issues_000001.json",
        json!([
            { "type": "issue", "url": r("/issues/4"), "repository": r(""), "user": u("mallory"), "title": "see #3",
              "body": "Fixed by #3, reported in #1.", "labels": [r("/labels/bug")], "milestone": r("/milestones/2"),
              "created_at": "2019-03-04T05:06:07Z", "closed_at": null },
            { "type": "issue", "url": r("/issues/1"), "repository": r(""), "user": u("bob"), "title": "first",
              "body": "@alice please look", "labels": [], "created_at": "2019-03-01T00:00:00Z", "closed_at": "2019-03-05T00:00:00Z" },
        ]),
    );
    file(
        &mut a,
        "pull_requests_000001.json",
        json!([
            { "type": "pull_request", "url": r("/pull/3"), "repository": r(""), "user": u("alice"), "title": "Fix #1",
              "body": "Closes #1", "base": { "ref": "main", "sha": hex(1) }, "head": { "ref": "fix", "sha": hex(3) },
              "labels": [], "work_in_progress": false, "created_at": "2019-03-02T00:00:00Z",
              "merged_at": "2019-03-05T00:00:00Z", "closed_at": "2019-03-05T00:00:00Z", "merge_commit_sha": hex(30) },
            { "type": "pull_request", "url": r("/pull/7"), "repository": r(""), "user": u("bob"), "title": "Draft idea",
              "body": "", "base": { "ref": "main", "sha": hex(30) }, "head": { "ref": "idea", "sha": hex(7) },
              "labels": [], "work_in_progress": false, "created_at": "2019-04-01T00:00:00Z", "closed_at": null },
        ]),
    );
    file(
        &mut a,
        "issue_events_000001.json",
        json!([{ "type": "issue_event", "url": r("/pull/3"), "pull_request": r("/pull/3"),
        "actor": u("bob"), "event": "merged", "commit_id": hex(30), "created_at": "2019-03-05T00:00:00Z" }]),
    );
    file(
        &mut a,
        "issue_comments_000001.json",
        json!([
            { "type": "issue_comment", "url": r("/issues/1#issuecomment-5001"), "issue": r("/issues/1"), "user": u("alice"),
              "body": format!("Will fix in #3, see ![shot]({SHOT})"), "created_at": "2019-03-01T12:00:00Z" },
            { "type": "issue_comment", "url": r("/pull/3#issuecomment-5002"), "pull_request": r("/pull/3"), "user": u("mallory"),
              "body": "LGTM, cc @bob", "created_at": "2019-03-03T00:00:00Z" },
        ]),
    );
    file(
        &mut a,
        "pull_request_reviews_000001.json",
        json!([{ "type": "pull_request_review",
        "url": r("/pull/3#pullrequestreview-6001"), "pull_request": r("/pull/3"), "user": u("bob"), "body": "ok",
        "state": 40, "head_sha": hex(3), "submitted_at": "2019-03-04T00:00:00Z" },
        { "type": "pull_request_review", "url": r("/pull/7#pullrequestreview-6002"), "pull_request": r("/pull/7"),
          "user": u("alice"), "body": "", "state": "COMMENTED", "head_sha": hex(7), "submitted_at": "2019-04-02T00:00:00Z" }]),
    );
    file(
        &mut a,
        "pull_request_review_comments_000001.json",
        json!([
            { "type": "pull_request_review_comment", "url": r("/pull/7#discussion_r7001"), "pull_request": r("/pull/7"),
              "pull_request_review": r("/pull/7#pullrequestreview-6002"), "user": u("alice"), "body": "why?",
              "path": "src/lib.rs", "line": 3, "side": "RIGHT", "commit_id": hex(7), "created_at": "2019-04-02T00:00:00Z" },
            { "type": "pull_request_review_comment", "url": r("/pull/7#discussion_r7002"), "pull_request": r("/pull/7"),
              "in_reply_to": r("/pull/7#discussion_r7001"), "user": u("bob"), "body": "see #4",
              "path": "src/lib.rs", "line": 3, "side": "RIGHT", "commit_id": hex(7), "created_at": "2019-04-03T00:00:00Z" },
        ]),
    );
    file(
        &mut a,
        "releases_000001.json",
        json!([{ "type": "release", "url": r("/releases/tag/v1.0#release-8001"),
        "repository": r(""), "user": u("alice"), "tag_name": "v1.0", "target_commitish": "main", "name": "One",
        "body": "first", "draft": false, "prerelease": false, "created_at": "2019-03-06T00:00:00Z",
        "release_assets": [{ "id": 8101, "name": "tool.tgz", "label": "Tool", "content_type": "application/gzip",
            "asset_url": "tarball://root/release_assets/5f60/tool.tgz", "created_at": "2019-03-06T00:01:00Z" }] }]),
    );
    // One attachment on a comment (mallory's, so ghost), one on an issue.
    file(
        &mut a,
        "attachments_000001.json",
        json!([
            { "type": "attachment", "url": SHOT, "issue": r("/issues/1"), "issue_comment": r("/issues/1#issuecomment-5001"),
              "user": u("mallory"), "asset_name": "shot.png", "asset_content_type": "image/png",
              "asset_url": "tarball://root/attachments/1b2c/shot.png", "created_at": "2019-03-01T12:00:00Z" },
            { "type": "attachment", "url": "https://ghes.example.com/storage/user/1/files/3d4e", "issue": r("/issues/4"),
              "user": u("alice"), "asset_name": "log.txt", "asset_content_type": "text/plain",
              "asset_url": "tarball://root/attachments/3d4e/log.txt", "created_at": "2019-03-04T05:06:08Z" },
        ]),
    );
    file(
        &mut a,
        "protected_branches_000001.json",
        json!([{ "type": "protected_branch", "name": "main",
        "url": r("/protected_branches/1"), "repository": r(""), "admin_enforced": true,
        "required_status_checks": ["build"], "required_approving_review_count": 1 }]),
    );
    a
}

/// The bundle: `main` at the merge commit, `fix` (merged), `idea`, the release tag, and `.github/workflows` in
/// `main`'s tree [inference: the objects are not modeled here; the refs are what the fold reads].
fn git() -> Git {
    Git {
        refs: vec![
            (name("refs/heads/main"), oid(30)),
            (name("refs/heads/fix"), oid(3)),
            (name("refs/heads/idea"), oid(7)),
            (name("refs/tags/v1.0"), oid(30)),
        ],
        pack: Some(PackRef::Inline(b"PACK\0\0\0\x02\0\0\0\x04import".to_vec())),
        files: file_bytes().into_iter().map(|(p, b)| (p, placed(b))).collect(),
    }
}

fn t(s: &str) -> Timestamp {
    graftyard_wire::parse_iso(s).unwrap()
}

/// `repo:7` named `Live` on its owner's chain, a hook-free control push, and a watcher who would get notices.
fn world() -> World {
    let mut w = World::new();
    w.ident.owner.apply(&AuthzEvent::RepoName {
        key: RepoName::parse("tool").unwrap().key(),
        entry: Some(RepoEntry::Live { repo: REPO, epoch: NameEpoch(1) }),
    });
    let watch = WatcherUpdate::Watcher {
        account: AccountId(DbId(READER)),
        row: WatcherRow { starred_at: None, watching: true, ignored: false, src: Index(1) },
    };
    let rid = w.rid();
    w.commit(RepoCmd::Counts(CountsCmd { updates: vec![watch], request: rid })).expect("a watcher");
    w
}

fn step(w: &mut World, b: ImportBatch) -> RepoOutcome {
    let request = w.rid();
    w.commit(RepoCmd::Import(ImportCmd { batch: b, request }))
}

/// Imports `archive()`; the index of the first and the last import entry.
fn import(w: &mut World) -> (Index, Index) {
    let p = plan(&archive(), SRC, REPO, Ulid(77), &Who, git(), Some(HERE), 8).expect("the archive maps");
    assert_eq!((p.issues, p.pulls, p.merged, p.comments, p.reviews, p.releases, p.hooks), (2, 2, 1, 4, 2, 1, 1));
    assert_eq!((p.assets, p.attachments, p.lfs, p.rewritten), (1, 2, 1, 1));
    assert_eq!(p.ghosts, ["mallory"], "only mallory has no account");
    let first = Index(w.repo.members[0].last_index().0 + 1);
    for b in p.steps {
        step(w, b).expect("each step commits");
    }
    let l = w.repo.leader();
    (first, w.repo.members[l.0 as usize].last_index())
}

fn entries(w: &World, from: Index, to: Index) -> Vec<LogEntry<RepoEvent>> {
    let l = w.repo.leader();
    let m = &w.repo.members[l.0 as usize];
    (from.0..=to.0).map(|i| m.entry_at(Index(i)).expect("in the window").clone()).collect()
}

/// What every firing consumer reads from `es`, against the fold after them: webhooks, runs, notices, PrSync,
/// MergeQueue and Insights work items.
fn fired(w: &mut World, es: &[LogEntry<RepoEvent>]) -> Vec<String> {
    let f = w.fold();
    let core = f.scratch();
    let core = core.core();
    let mut out = Vec::new();
    for e in es {
        let now = e.at.0;
        out.extend(webhooks(core, REPO, e).into_iter().map(|h| format!("hook {} {:?}", h.event, h.action)));
        out.extend(push_events(e, now).into_iter().map(|p| format!("push run {}", p.r#ref.display())));
        out.extend(pr_events(core, REPO, e, now).into_iter().map(|p| format!("pr run {} {}", p.n.0, p.action)));
        out.extend(gate_events(e, now).into_iter().map(|g| format!("gate run {g:?}")));
        out.extend(graftyard_git::prsync::touched(core, REPO, e).into_iter().map(|n| format!("prsync {}", n.0)));
        out.extend(graftyard_git::prsync::pushes(core, REPO, e).into_iter().map(|p| format!("pusher {}", p.n.0)));
        out.extend(
            graftyard_git::queue_consumer::touched(core, REPO, e).into_iter().map(|b| format!("queue {}", b.display())),
        );
        if let EntryBody::Events(evs) = &e.body {
            out.extend(
                graftyard_git::insights::jobs(REPO, evs, core, &*f.meta)
                    .into_iter()
                    .map(|j| format!("insight {:?}", j.refname)),
            );
        }
    }
    let login = |l: &str| Who.account(l);
    for (a, ns) in notices(REPO, &*f.meta, es, &login) {
        out.extend(
            ns.into_iter()
                .flat_map(|(_, n)| n)
                .map(|n| format!("notice {} #{} {:?}", a.0.0, n.thread.number, n.reason)),
        );
    }
    out
}

fn row(w: &mut World, n: u32) -> IssueRow {
    get_rec(&*w.fold().meta, "issue", &[n_key(IssueNumber(n))]).unwrap_or_else(|| panic!("#{n} imported"))
}

#[test]
fn an_archive_import_fires_nothing_and_keeps_numbers_times_and_authors() {
    let mut w = world();
    let (from, to) = import(&mut w);
    let es = entries(&w, from, to);
    // A step that carries a file is 32.59 (F254); every other step stays 32.56.
    for e in &es {
        let EntryBody::Events(v) = &e.body else { panic!("an import entry holds events") };
        let RepoEvent::Imported(b) = &v[0] else { panic!("an import entry holds its step") };
        let files = b.items.iter().any(|i| graftyard_git::import::blob_of(&i.event).is_some());
        assert_eq!(e.format, if files { REPO_FORMAT_IMPORT_BLOBS } else { REPO_FORMAT_IMPORT });
    }
    assert!(es.iter().any(|e| e.format == REPO_FORMAT_IMPORT_BLOBS), "the files rode a 32.59 step");
    assert!(
        es.iter().all(
            |e| matches!(&e.body, EntryBody::Events(v) if v.iter().all(|ev| matches!(ev, RepoEvent::Imported(_))))
        ),
        "every entry the import wrote is `Imported` and nothing else"
    );
    assert_eq!(fired(&mut w, &es), Vec::<String>::new(), "no hook, run or notice from the import");

    // The control: a user's comment on imported #1 after the import notifies, hooks and is read as any other.
    let rid = w.rid();
    let cmd = issue_cmd(WRITER2, rid);
    w.commit(cmd).expect("a comment");
    let l = w.repo.leader();
    let last = w.repo.members[l.0 as usize].last_index();
    let es2 = entries(&w, last, last);
    let control = fired(&mut w, &es2);
    assert!(control.iter().any(|s| s.starts_with("hook issue_comment")), "the control hooks: {control:?}");
    assert!(control.iter().any(|s| s.starts_with("notice")), "the control notifies: {control:?}");

    // Numbers and the counter: the next issue takes 8, past the largest imported number.
    let f = w.fold();
    for n in [1, 3, 4, 7] {
        assert!(get_rec::<IssueRow>(&*f.meta, "issue", &[n_key(IssueNumber(n))]).is_some(), "#{n} kept its number");
    }
    for n in [2, 5, 6] {
        assert!(
            get_rec::<IssueRow>(&*f.meta, "issue", &[n_key(IssueNumber(n))]).is_none(),
            "#{n} was never in the archive"
        );
    }
    let opened = w.commit(issue(
        user(WRITER),
        IssueOp::OpenIssue {
            title: "after".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    ));
    assert_eq!(number(&opened), 8, "the counter moved past #7");

    // Times and authors as the archive has them; mallory's are `ghost`.
    let one = row(&mut w, 1);
    assert_eq!(
        (one.created, one.closed, one.author),
        (t("2019-03-01T00:00:00Z"), Some(t("2019-03-05T00:00:00Z")), Some(AccountId(DbId(WRITER2))))
    );
    assert!(!one.open);
    let four = row(&mut w, 4);
    assert_eq!((four.created, four.author, four.open), (t("2019-03-04T05:06:07Z"), Some(GHOST), true));
    assert_eq!(&*four.body, "Fixed by #3, reported in #1.", "a `#N` link names the number it named before");
    let pr = row(&mut w, 3);
    assert_eq!(
        (pr.kind, pr.created, pr.author),
        (IssueKind::PullRequest, t("2019-03-02T00:00:00Z"), Some(AccountId(DbId(WRITER))))
    );

    // The merged pull request shows merged, by bob at its time, at the archive's merge commit, with no `Merged` event.
    let f = w.fold();
    let ph = pull_head(&*f.core, IssueNumber(3)).unwrap();
    assert_eq!(
        ph.state,
        PrState::Merged {
            at: t("2019-03-05T00:00:00Z"),
            by: UserId(AccountId(DbId(WRITER2))),
            merge_commit: oid(30),
            final_head: oid(3)
        }
    );
    assert_eq!(pr.closed, Some(t("2019-03-05T00:00:00Z")));
    assert!(
        !es.iter().any(
            |e| matches!(&e.body, EntryBody::Events(v) if v.iter().any(|ev| matches!(ev, RepoEvent::Merged { .. })))
        )
    );
    assert!(matches!(pull_head(&*f.core, IssueNumber(7)).unwrap().state, PrState::Open { .. }), "#7 stays open");
    assert_eq!(w.get("refs/heads/main"), Some(oid(30)));
    assert_eq!(
        graftyard_git::repo::packs_of(
            &es.iter()
                .flat_map(|e| match &e.body {
                    EntryBody::Events(v) => v.clone(),
                    _ => Vec::new(),
                })
                .collect::<Vec<_>>()
        )
        .len(),
        1,
        "shards catch up the import's pack"
    );

    // `legacy_id` resolves every archive id to the record that has it.
    let meta = &*f.meta;
    for n in [1, 3, 4, 7] {
        let id = legacy_id(meta, LegacyKind::Issue, n).unwrap_or_else(|| panic!("issue {n}"));
        assert_eq!(get_rec::<IssueRow>(meta, "issue", &[n_key(IssueNumber(n as u32))]).unwrap().id, id);
    }
    for (kind, legacy) in [
        (LegacyKind::Comment, 5001),
        (LegacyKind::Comment, 5002),
        (LegacyKind::ReviewComment, 7001),
        (LegacyKind::ReviewComment, 7002),
    ] {
        let id = legacy_id(meta, kind, legacy).unwrap_or_else(|| panic!("{kind:?} {legacy}"));
        let c: CommentRow = get_rec(meta, "comment", &[tiers::int(id.0)]).unwrap();
        if legacy == 7002 {
            assert_eq!(
                c.reply_to.map(|r| r.0),
                legacy_id(meta, LegacyKind::ReviewComment, 7001),
                "a reply names its parent's new id"
            );
        }
        if legacy == 7001 {
            let CommentTarget::Review { review, .. } = c.on else { panic!("a review comment") };
            assert_eq!(review.map(|r| r.0), legacy_id(meta, LegacyKind::Review, 6002));
        }
    }
    // 6001's state is the number 40, as a real export writes an approval (F253).
    for (legacy, state) in [(6001, ReviewState::Approved), (6002, ReviewState::Commented)] {
        let id = legacy_id(meta, LegacyKind::Review, legacy).unwrap();
        assert_eq!(get_rec::<ReviewRow>(meta, "review", &[tiers::int(id.0)]).unwrap().state, state);
    }
    let rel = legacy_id(meta, LegacyKind::Release, 8001).unwrap();
    let row: ReleaseRow =
        get_rec(meta, "release", &[tiers::release_key(graftyard_git::issues::RepoReleaseId(rel))]).unwrap();
    assert_eq!(
        (row.rec.target, row.created, row.rec.author),
        (oid(30), t("2019-03-06T00:00:00Z"), Some(AccountId(DbId(WRITER))))
    );
    let label = legacy_id(meta, LegacyKind::Label, 9001).unwrap();
    assert!(meta.get("issue_label", &[n_key(IssueNumber(4)), tiers::int(label.0)]).is_some(), "#4 keeps its label");
    assert_eq!(tiers::issue_milestone(meta, IssueNumber(4)), Some(2), "#4 keeps its milestone");
    assert_eq!(graftyard_git::hooks::hooks(&*f.core).len(), 1, "the hook came over, with no secret");
    assert!(graftyard_git::hooks::hooks(&*f.core)[0].1.secret.is_none());
    assert!(importing(&*f.core).is_none(), "Finish cleared `importing`");

    // F254: the files, each as the driver placed it. The release asset is on the imported release, the attachments on
    // their issue and comment, and the comment's body links this install's address for its attachment.
    let asset = legacy_id(meta, LegacyKind::Asset, 8101).expect("the asset's legacy id");
    let a: tiers::AssetRow = get_rec(meta, "asset", &[tiers::int(asset.0)]).unwrap();
    assert_eq!((a.release.0, &*a.rec.name, a.rec.label.as_deref()), (rel, "tool.tgz", Some("Tool")));
    assert_eq!(
        (a.rec.blob, a.uploader, a.created),
        (placed(b"tool tarball bytes"), Some(AccountId(DbId(WRITER))), t("2019-03-06T00:01:00Z"))
    );
    let lfs: tiers::LfsRow = get_rec(meta, "lfs_object", &[tiers::lfs_key(&sha(b"lfs object bytes"))]).unwrap();
    assert_eq!(lfs.blob, placed(b"lfs object bytes"));
    let shot = tiers::attachments(meta, &sha(b"\x89PNG shot"));
    assert_eq!(shot.len(), 1);
    let c5001 = legacy_id(meta, LegacyKind::Comment, 5001).unwrap();
    assert_eq!(
        (shot[0].rec.n, shot[0].rec.comment.map(|c| c.0), shot[0].rec.uploader, &*shot[0].rec.content_type),
        (IssueNumber(1), Some(c5001), Some(GHOST), "image/png")
    );
    assert_eq!(legacy_id(meta, LegacyKind::Attachment, 1), Some(shot[0].rec.id));
    let log = tiers::attachments(meta, &sha(b"a log\n"));
    assert_eq!((log[0].rec.n, log[0].rec.comment, log[0].at), (IssueNumber(4), None, t("2019-03-04T05:06:08Z")));
    let c: CommentRow = get_rec(meta, "comment", &[tiers::int(c5001.0)]).unwrap();
    let link = format!("https://{HERE}/{SRC}/files/{}/shot.png", sha(b"\x89PNG shot").hex());
    assert_eq!(&*c.body, format!("Will fix in #3, see ![shot]({link})"), "the link names this install's file");
    let mut named = vec![sha(b"\x89PNG shot"), sha(b"a log\n"), sha(b"tool tarball bytes"), sha(b"lfs object bytes")];
    named.sort();
    let mut kept = graftyard_git::gc::blobs_named(meta, &named);
    kept.sort();
    assert_eq!(kept, named, "blob GC keeps every imported file");
}

fn issue_cmd(who: i64, _rid: RequestId) -> RepoCmd {
    issue(
        user(who),
        IssueOp::Comment { on: CommentTarget::Issue(IssueNumber(1)), body: "still broken".into(), reply_to: None },
    )
}

/// The import-only set runs only between its own `Begin` and `Finish`, refuses a number already used, an event
/// outside the set, an archive id twice, and a repository its owner does not name `Live`.
#[test]
fn the_import_set_runs_only_while_importing_and_refuses_what_it_would_overwrite() {
    let mut w = world();
    let items = |n: u32, legacy: i64| -> Vec<ImportItem> {
        let capture = graftyard_git::issues::IssueCapture {
            id: DbId(1),
            author: None,
            title: "x".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        };
        vec![ImportItem {
            event: RepoEvent::IssueOpened { n: IssueNumber(n), capture },
            legacy,
            created: Timestamp(5),
            author: None,
            merged: None,
        }]
    };
    let batch = |s: ImportStep, it: Vec<ImportItem>| ImportBatch { import: Ulid(9), step: s, items: it };
    assert_eq!(step(&mut w, batch(ImportStep::Items, items(1, 1))), Err(RepoErr::Import(ImportErr::NotImporting)));
    step(&mut w, batch(ImportStep::Begin, Vec::new())).unwrap();
    let other = ImportBatch { import: Ulid(10), step: ImportStep::Begin, items: Vec::new() };
    assert_eq!(step(&mut w, other), Err(RepoErr::Import(ImportErr::Importing)), "one import at a time");
    step(&mut w, batch(ImportStep::Items, items(5, 5))).unwrap();
    assert_eq!(step(&mut w, batch(ImportStep::Items, items(5, 6))), Err(RepoErr::Import(ImportErr::NumberUsed(5))));
    assert!(
        matches!(step(&mut w, batch(ImportStep::Items, items(6, 5))), Err(RepoErr::Import(ImportErr::Invalid(_)))),
        "archive id 5 twice"
    );
    // A client's issue during the import takes the next number after the counter, never an archive's.
    let opened = w.commit(issue(
        user(WRITER),
        IssueOp::OpenIssue {
            title: "during".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    ));
    assert_eq!(number(&opened), 6);
    assert_eq!(step(&mut w, batch(ImportStep::Items, items(6, 7))), Err(RepoErr::Import(ImportErr::NumberUsed(6))));
    // A step out of number order still moves the counter past its largest number.
    step(&mut w, batch(ImportStep::Items, [items(9, 9), items(8, 8)].concat())).unwrap();
    let opened = w.commit(issue(
        user(WRITER),
        IssueOp::OpenIssue {
            title: "after".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    ));
    assert_eq!(number(&opened), 10, "past #9, though #8 came last");
    // Anything that would fire or rewrite history outside the import set.
    let merged = RepoEvent::Merged {
        n: IssueNumber(5),
        base: up("refs/heads/main", Some(oid(1)), Some(oid(2))),
        head: oid(2),
        method: MergeMethod::Merge,
        also: Vec::new(),
        pack: None,
        verified: TreeDiffDigest(Digest([0; 32])),
        engine: EngineVersion("1".into()),
        by: UserId(AccountId(DbId(WRITER))),
    };
    let bad = vec![ImportItem { event: merged, legacy: 1, created: Timestamp(5), author: None, merged: None }];
    assert!(matches!(step(&mut w, batch(ImportStep::Items, bad)), Err(RepoErr::Import(ImportErr::Invalid(_)))));
    // A hook that would deliver outside http(s), and a milestone number already used.
    let one =
        |event: RepoEvent| vec![ImportItem { event, legacy: 1, created: Timestamp(5), author: None, merged: None }];
    let hook = graftyard_git::hooks::HookRecord {
        url: graftyard_identity::Url("file:///etc/passwd".into()),
        events: smallvec::smallvec![graftyard_identity::EventKind("push".into())],
        content_type: graftyard_git::hooks::HookContentType::Json,
        active: true,
        insecure_ssl: false,
        secret: None,
        retry: false,
    };
    let hook =
        RepoEvent::Hook { id: graftyard_git::hooks::HookId(DbId(1)), record: Some(hook), actor: None, created: false };
    assert!(matches!(step(&mut w, batch(ImportStep::Items, one(hook))), Err(RepoErr::Import(ImportErr::Invalid(_)))));
    let milestone = |n: u32| {
        RepoEvent::Milestones(graftyard_git::issues::MilestoneEvent::Defined {
            n,
            id: DbId(n as i64),
            title: "m".into(),
            description: None,
            open: true,
            due_on: None,
            actor: None,
        })
    };
    step(&mut w, batch(ImportStep::Items, one(milestone(2)))).unwrap();
    let again = ImportItem { legacy: 3, ..one(milestone(2)).remove(0) };
    assert_eq!(step(&mut w, batch(ImportStep::Items, vec![again])), Err(RepoErr::Import(ImportErr::NumberUsed(2))));
    // F254: a file whose blob the driver did not place, or an attachment on an issue the import never brought, is
    // refused; a placed one on an imported issue commits at 32.59. Its command says 32.59 on the wire, and a step that
    // claims 32.56 for it is not read.
    let attach = |n: u32, sites: graftyard_types::SiteSet| {
        RepoEvent::Attachment(graftyard_git::import::Attachment {
            id: DbId(1),
            n: IssueNumber(n),
            comment: None,
            name: "a.png".into(),
            content_type: "image/png".into(),
            blob: graftyard_git::blob::BlobRef { oid: Digest([7; 32]), bytes: 3, sites },
            uploader: None,
        })
    };
    let two = graftyard_types::SiteSet::of([SiteId(0), SiteId(1)]);
    let unplaced = batch(ImportStep::Items, one(attach(5, graftyard_types::SiteSet::default())));
    assert!(matches!(step(&mut w, unplaced), Err(RepoErr::Import(ImportErr::Invalid(_)))), "a blob with no site");
    let nowhere = batch(ImportStep::Items, one(attach(77, two)));
    assert!(matches!(step(&mut w, nowhere), Err(RepoErr::Import(ImportErr::Invalid(_)))), "no issue #77");
    let ok = ImportCmd { batch: batch(ImportStep::Items, one(attach(5, two))), request: w.rid() };
    assert_eq!(ok.format(), REPO_FORMAT_IMPORT_BLOBS);
    let mut wire = serde_json::to_value(&ok).unwrap();
    assert_eq!(wire["format"], json!([0x20, 59]));
    wire["format"] = json!([0x20, 56]);
    assert!(serde_json::from_value::<ImportCmd>(wire).is_err(), "a file step that claims 32.56");
    w.commit(RepoCmd::Import(ok)).expect("a placed attachment on #5");
    assert_eq!(tiers::attachments(&*w.fold().meta, &Digest([7; 32])).len(), 1);
    step(&mut w, batch(ImportStep::Finish, Vec::new())).unwrap();
    assert_eq!(step(&mut w, batch(ImportStep::Items, items(9, 9))), Err(RepoErr::Import(ImportErr::NotImporting)));
    assert_eq!(
        step(&mut w, batch(ImportStep::Items, one(attach(5, two)))),
        Err(RepoErr::Import(ImportErr::NotImporting)),
        "no attachment outside an import"
    );
    assert!(importing(&*w.fold().core).is_none());

    // A repository whose owner's chain does not name it `Live` takes no import.
    let mut w = World::new();
    assert_eq!(step(&mut w, batch(ImportStep::Begin, Vec::new())), Err(RepoErr::Import(ImportErr::NotLive)));
}

/// The `rest:migrations` round trip: export the imported repository, plan the export, and get the same records back;
/// import that into a second repository, and the two export the same archive.
#[test]
fn an_import_exports_the_archive_it_came_from() {
    let mut w = world();
    import(&mut w);
    let f = w.fold();
    let out = migration::export(HOST, SRC, &*f.core, &*f.meta, &Who);
    let back = |k: &str| -> Vec<Value> {
        let mut v = out.of(k).to_vec();
        v.sort_by_key(|x| x["url"].as_str().unwrap_or("").to_owned());
        v
    };
    // The archive as an import here rewrites it (F254): an attachment's link in a body, and its own `url`, are this
    // install's address for it, and a file's `asset_url` is where the export puts it, under its SHA-256.
    let here = |v: &str| -> String {
        let mut v = v.to_owned();
        for (p, b) in file_bytes() {
            let name = p.rsplit('/').next().unwrap();
            if p.starts_with("attachments/") {
                let at = format!("https://{HERE}{}", migration::file_path(SRC, &sha(b), name));
                v = v.replace(&format!("https://ghes.example.com/storage/user/1/files/{}", &p[12..16]), &at);
                v = v.replace(
                    &format!("tarball://root/{p}"),
                    &format!("tarball://root/{}", migration::attachment_path(&sha(b), name)),
                );
            } else if p.starts_with("release_assets/") {
                v = v.replace(
                    &format!("tarball://root/{p}"),
                    &format!("tarball://root/{}", migration::release_asset_path(&sha(b), name)),
                );
            }
        }
        v
    };
    let want = |k: &str| -> Vec<Value> {
        let mut v: Vec<Value> =
            archive().of(k).iter().map(|x| serde_json::from_str(&here(&x.to_string())).unwrap()).collect();
        v.sort_by_key(|x| x["url"].as_str().unwrap_or("").to_owned());
        v
    };
    // Every field the archive gave comes back as it was, but a ghost's login, which the install never had.
    for kind in [
        "issues",
        "pull_requests",
        "issue_comments",
        "pull_request_reviews",
        "pull_request_review_comments",
        "releases",
        "milestones",
        "protected_branches",
        "attachments",
    ] {
        let (got, w) = (back(kind), want(kind));
        assert_eq!(got.len(), w.len(), "{kind}: {got:#?}");
        for (g, x) in got.iter().zip(&w) {
            for (k, v) in x.as_object().unwrap() {
                let skip = (k == "user" && v.as_str() == Some(&u("mallory")))
                    || k == "target_commitish"
                    || k == "labels" && kind != "issues"
                    // A review's numeric state (40) comes back as its name, APPROVED, checked on import above.
                    || k == "state" && kind == "pull_request_reviews" && v == &json!(40) && g[k] == json!("APPROVED")
                    // An attachment's own address names the exporting host, which here is not the importing one.
                    || k == "url" && kind == "attachments";
                if !skip && !v.is_null() && v.as_str() != Some("") {
                    assert_eq!(&g[k], v, "{kind} {} field {k}", x["url"]);
                }
            }
        }
    }
    assert_eq!(back("issue_events").len(), 1, "the merged event comes back");
    assert_eq!(back("issue_events")[0]["actor"], json!(u("bob")));

    // The export imports again into another repository, and that one exports the same records.
    let mut refs = Git {
        refs: migration::bundle_refs(&*f.core)
            .into_iter()
            .filter(|(n, _)| !n.as_bytes().starts_with(b"refs/pull/"))
            .collect(),
        pack: None,
        files: migration::files(SRC, &*f.meta),
    };
    refs.refs.sort();
    let other = RepoId(DbId(8));
    w.add_repo(other);
    w.ident.owner.apply(&AuthzEvent::RepoName {
        key: RepoName::parse("tool2").unwrap().key(),
        entry: Some(RepoEntry::Live { repo: other, epoch: NameEpoch(1) }),
    });
    w.switch(other);
    let p = plan(&out, SRC, other, Ulid(78), &Who, refs, Some(HERE), 8).expect("the export maps");
    for b in p.steps {
        step(&mut w, b).expect("the second import commits");
    }
    let g = w.fold();
    let again = migration::export(HOST, SRC, &*g.core, &*g.meta, &Who);
    assert_eq!(again, out, "the second import exports the same archive");
    let _ = GHOST;
}

/// BF-65's `rest:migrations` oracle (M7-WP6 piece 2b): the archive `GET .../archive` serves, from the imported
/// repository and a real pack, unpacks with `tar`, its bare repository passes `git fsck` with every ref, its record
/// files are the export's plus the org's members, teams and collaborators, and `plan` imports them again.
#[test]
fn a_rest_export_archive_unpacks_checks_and_imports_again() {
    use graftyard_git::migrations::{ExportOwner, ExportRepo, ExportTeam, Options, archive};
    use graftyard_identity::{OrgRole, RepoPermission};
    use std::process::Command;
    let run = |dir: &std::path::Path, args: &[&str]| -> String {
        let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    let scratch = std::env::temp_dir().join(format!("graftyard-rest-export-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let src = scratch.join("src");
    std::fs::create_dir_all(&src).unwrap();
    run(&src, &["init", "-q", "-b", "main"]);
    for n in 0..3 {
        std::fs::write(src.join("f.txt"), "x\n".repeat(200 + n)).unwrap();
        run(&src, &["add", "f.txt"]);
        run(&src, &["-c", "user.name=a", "-c", "user.email=a@x", "commit", "-q", "-m", &format!("c{n}")]);
    }
    run(&src, &["-c", "user.name=a", "-c", "user.email=a@x", "tag", "-a", "v1.0", "-m", "v1.0"]);
    run(&src, &["branch", "fix", "HEAD~1"]);
    let refs: Vec<(graftyard_git::refs::RefName, graftyard_git::refs::ObjectId)> =
        run(&src, &["for-each-ref", "--format=%(objectname) %(refname)"])
            .lines()
            .map(|l| {
                let (o, n) = l.split_once(' ').unwrap();
                (name(n), graftyard_git::refs::ObjectId::parse_hex(o.as_bytes()).unwrap())
            })
            .collect();
    let pack = Command::new("sh")
        .arg("-c")
        .arg("git rev-list --objects --all | git pack-objects --stdout -q")
        .current_dir(&src)
        .output()
        .unwrap()
        .stdout;

    let mut w = world();
    import(&mut w);
    let f = w.fold();
    let owner = ExportOwner {
        login: "octo".into(),
        org: true,
        members: vec![("alice".into(), OrgRole::Admin), ("bob".into(), OrgRole::Member)],
        teams: vec![ExportTeam {
            name: "Tool Owners".into(),
            slug: "tool-owners".into(),
            members: vec!["bob".into()],
            grants: vec![(SRC.into(), RepoPermission::Maintain)],
        }],
    };
    let repo = ExportRepo {
        source: SRC.into(),
        core: f.core.as_any().downcast_ref::<graftyard_fold::MemStore>().unwrap(),
        meta: f.meta.as_any().downcast_ref::<graftyard_fold::MemStore>().unwrap(),
        collaborators: vec![("carol".into(), RepoPermission::Triage)],
        git: Some((refs.clone(), pack)),
        files: Vec::new(),
    };
    let o = Options { repositories: vec![SRC.into()], ..Options::default() };
    // F254: the files the export carries are the import's four, at the paths the records name, with the bytes the blob
    // store would answer; each exclude flag drops its own kind, and the attachment records with their files.
    let by_sha: std::collections::BTreeMap<Digest, &[u8]> =
        file_bytes().into_iter().map(|(_, b)| (sha(b), b)).collect();
    let wanted = graftyard_git::migrations::export_files(SRC, repo.meta, &o);
    assert_eq!(wanted.len(), 4, "{wanted:?}");
    let repo = ExportRepo { files: wanted.iter().map(|(p, b)| (p.clone(), by_sha[&b.oid].to_vec())).collect(), ..repo };
    let kinds = |o: &Options| -> Vec<String> {
        let f = graftyard_git::migrations::export_files(SRC, repo.meta, o);
        let mut k: Vec<String> = f.keys().map(|p| p.split('/').next().unwrap().to_owned()).collect();
        k.dedup();
        k
    };
    assert_eq!(kinds(&Options { exclude_attachments: true, ..o.clone() }), ["release_assets", "repositories"]);
    assert_eq!(kinds(&Options { exclude_releases: true, ..o.clone() }), ["attachments", "repositories"]);
    assert_eq!(kinds(&Options { exclude_git_data: true, ..o.clone() }), ["attachments", "release_assets"]);
    assert_eq!(kinds(&Options { exclude_metadata: true, ..o.clone() }), ["repositories"]);
    assert!(kinds(&Options { org_metadata_only: true, ..o.clone() }).is_empty());
    let no_att = graftyard_git::migrations::records(
        HOST,
        &ExportOwner { login: "octo".into(), org: false, members: Vec::new(), teams: Vec::new() },
        std::slice::from_ref(&repo),
        &[],
        &Who,
        &Options { exclude_attachments: true, ..o.clone() },
    );
    assert!(no_att.of("attachments").is_empty() && !no_att.of("releases").is_empty());
    let users = ["alice".to_owned(), "bob".to_owned(), "carol".to_owned()];
    let tgz = archive(HOST, &owner, &[repo], &users, &Who, &o).expect("the archive builds");

    let out = scratch.join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(scratch.join("a.tar.gz"), &tgz).unwrap();
    let t = Command::new("tar").arg("-xzf").arg(scratch.join("a.tar.gz")).arg("-C").arg(&out).output().unwrap();
    assert!(t.status.success(), "tar: {}", String::from_utf8_lossy(&t.stderr));
    let bare = out.join(format!("repositories/{SRC}.git"));
    run(&bare, &["fsck", "--strict", "--no-dangling"]);
    let mut back: Vec<String> =
        run(&bare, &["for-each-ref", "--format=%(objectname) %(refname)"]).lines().map(str::to_owned).collect();
    let mut want: Vec<String> = refs.iter().map(|(n, o)| format!("{} {}", o.hex(), n.display())).collect();
    back.sort();
    want.sort();
    assert_eq!(back, want, "every ref comes back at its object");
    assert_eq!(run(&bare, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    for (p, b) in &wanted {
        let got = std::fs::read(out.join(p)).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(sha(&got), b.oid, "{p} comes back byte for byte");
    }

    let mut recs = Records::default();
    for e in std::fs::read_dir(&out).unwrap() {
        let p = e.unwrap().path();
        let file = p.file_name().unwrap().to_str().unwrap().to_owned();
        if file != "schema.json" && file.ends_with(".json") {
            recs.add_file(&file, &std::fs::read(&p).unwrap()).expect("a record file").unwrap();
        }
    }
    let schema: Value = serde_json::from_slice(&std::fs::read(out.join("schema.json")).unwrap()).unwrap();
    assert_eq!(schema["version"], json!(migration::SCHEMA_VERSION));
    let export = migration::export(HOST, SRC, &*f.core, &*f.meta, &Who);
    for (kind, v) in &export.0 {
        if kind != "repositories" {
            assert_eq!(recs.of(kind), &v[..], "{kind} is the export's");
        }
    }
    let repo_rec = &recs.of("repositories")[0];
    assert_eq!(repo_rec["collaborators"], json!([{ "user": u("carol"), "permission": "triage" }]));
    assert_eq!(recs.of("users").len(), 3);
    assert_eq!(
        recs.of("organizations")[0]["members"],
        json!([{ "user": u("alice"), "role": "admin", "state": "active" },
            { "user": u("bob"), "role": "direct_member", "state": "active" }])
    );
    assert_eq!(recs.of("teams")[0]["permissions"], json!([{ "repository": r(""), "access": "maintain" }]));

    let other = RepoId(DbId(8));
    w.add_repo(other);
    w.ident.owner.apply(&AuthzEvent::RepoName {
        key: RepoName::parse("tool2").unwrap().key(),
        entry: Some(RepoEntry::Live { repo: other, epoch: NameEpoch(1) }),
    });
    w.switch(other);
    let p = plan(
        &recs,
        SRC,
        other,
        Ulid(79),
        &Who,
        Git { refs: refs.clone(), pack: None, files: migration::files(SRC, &*f.meta) },
        Some(HERE),
        8,
    )
    .expect("the archive maps");
    assert_eq!((p.issues, p.pulls, p.merged, p.releases), (2, 2, 1, 1));
    for b in p.steps {
        step(&mut w, b).expect("the archive imports again");
    }
    let g = w.fold();
    let mut again = migration::export(HOST, SRC, &*g.core, &*g.meta, &Who);
    let mut first = export.clone();
    for e in [&mut again, &mut first] {
        e.0.remove("repositories");
    }
    assert_eq!(again, first, "the archive's import exports the same records");
    let _ = std::fs::remove_dir_all(&scratch);
}

/// The hosted row's re-import (`tests/migbed/driver.py`; M7-WP6 piece 2b): `MIGRATION_ARCHIVE_DIR` is a downloaded REST
/// export unpacked, `MIGRATION_SOURCE` one of its repositories. Its records import into `repo:8` here, with every
/// archive user an account, its files (F254) each placed under the SHA-256 its path names, and the import exports the
/// archive's records back, kind for kind. Ignored: the driver runs it with both variables set.
#[test]
#[ignore]
fn a_downloaded_rest_export_imports_to_the_same_records() {
    let dir = std::path::PathBuf::from(std::env::var("MIGRATION_ARCHIVE_DIR").expect("MIGRATION_ARCHIVE_DIR"));
    let source = std::env::var("MIGRATION_SOURCE").expect("MIGRATION_SOURCE");
    let mut recs = Records::default();
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let file = p.file_name().unwrap().to_str().unwrap().to_owned();
        if file != "schema.json" && file.ends_with(".json") {
            recs.add_file(&file, &std::fs::read(&p).unwrap()).expect("a record file").unwrap();
        }
    }
    let host = recs.of("repositories").iter().find_map(|r| {
        let u = r["url"].as_str()?;
        (migration::repo_of(u).as_deref() == Some(&*source)).then(|| u.split('/').nth(2).unwrap().to_owned())
    });
    let host = host.expect("the source's repository record");
    let logins: Vec<String> = recs.of("users").iter().filter_map(|u| u["login"].as_str().map(str::to_owned)).collect();
    struct All(Vec<String>);
    impl Accounts for All {
        fn account(&self, login: &str) -> Option<AccountId> {
            self.0.iter().position(|l| l.eq_ignore_ascii_case(login)).map(|i| AccountId(DbId(200 + i as i64)))
        }
        fn login(&self, id: AccountId) -> Option<String> {
            self.0.get(usize::try_from(id.0.0 - 200).ok()?).cloned()
        }
    }
    let who = All(logins);
    let bare = dir.join(format!("repositories/{source}.git"));
    let refs = if bare.exists() {
        let o = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(&bare)
            .args(["for-each-ref", "--format=%(objectname) %(refname)"])
            .output()
            .unwrap();
        String::from_utf8(o.stdout)
            .unwrap()
            .lines()
            .map(|l| {
                let (o, n) = l.split_once(' ').unwrap();
                (name(n), graftyard_git::refs::ObjectId::parse_hex(o.as_bytes()).unwrap())
            })
            .collect()
    } else {
        Vec::new()
    };
    // F254: the export's files, each by its archive path, as the driver would place them; a file whose bytes are
    // not the SHA-256 its path names fails here.
    let mut files = std::collections::BTreeMap::new();
    let lfs = migration::lfs_dir(&source);
    let mut walk = vec![dir.clone()];
    while let Some(d) = walk.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk.push(p);
                continue;
            }
            let rel = p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned();
            if rel.starts_with("attachments/") || rel.starts_with("release_assets/") || rel.starts_with(&lfs) {
                let b = std::fs::read(&p).unwrap();
                let named = rel.rsplit('/').nth(usize::from(!rel.starts_with(&lfs))).unwrap();
                assert_eq!(sha(&b).hex(), named, "{rel}: the bytes are the SHA-256 its path names");
                files.insert(rel, placed(&b));
            }
        }
    }
    let mut w = world();
    let other = RepoId(DbId(8));
    w.add_repo(other);
    w.ident.owner.apply(&AuthzEvent::RepoName {
        key: RepoName::parse("again").unwrap().key(),
        entry: Some(RepoEntry::Live { repo: other, epoch: NameEpoch(1) }),
    });
    w.switch(other);
    let p = plan(&recs, &source, other, Ulid(80), &who, Git { refs, pack: None, files }, Some(&host), 8)
        .expect("the archive maps");
    let issues = p.issues;
    for b in p.steps {
        step(&mut w, b).expect("the archive imports");
    }
    let g = w.fold();
    let again = migration::export(&host, &source, &*g.core, &*g.meta, &who);
    let mut n = 0;
    for (kind, v) in &again.0 {
        if kind == "repositories" {
            continue;
        }
        let mine: Vec<Value> = recs
            .of(kind)
            .iter()
            .filter(|x| {
                x["repository"].as_str().or(x["url"].as_str()).and_then(migration::repo_of).as_deref() == Some(&*source)
            })
            .cloned()
            .collect();
        assert_eq!(&mine, v, "{kind} comes back as the archive holds it");
        n += v.len();
    }
    let f = migration::files(&source, &*g.meta).len();
    println!("{source}: {issues} issues, {n} records the same, {f} files");
}

/// A whole import sent again past the `request` rows' retention, under fresh request ids (`decisions/DECISIONS.md`,
/// "`import-route`"): each item that writes a row of its own (`own`: an issue, pull request, comment, review comment,
/// review, release, asset, label, milestone, hook, rule or attachment), sent again alone, is refused, so none
/// commits a duplicate row. `Begin`, the git step and `Finish` are not refused, nor are items that only change a row
/// (`Settings`, a close, a milestone's `Set`, an LFS object), so `graftyard import send` refuses a completed send
/// past `IMPORT_FRESH_MS` instead.
#[test]
fn a_replay_past_retention_commits_no_row_twice() {
    let mut w = world();
    let p = plan(&archive(), SRC, REPO, Ulid(77), &Who, git(), Some(HERE), 8).expect("the archive maps");
    for b in p.steps.clone() {
        step(&mut w, b).expect("each step commits");
    }
    let batch = |s: ImportStep, items: Vec<ImportItem>| ImportBatch { import: Ulid(77), step: s, items };
    assert!(step(&mut w, batch(ImportStep::Begin, Vec::new())).is_ok(), "a finished import's Begin runs again");
    let (mut owning, mut changing) = (0, Vec::new());
    for it in p.steps.iter().flat_map(|b| &b.items) {
        let again = step(&mut w, batch(ImportStep::Items, vec![it.clone()]));
        if graftyard_git::import::own(&it.event).is_some() {
            owning += 1;
            assert!(
                matches!(again, Err(RepoErr::Import(ImportErr::Invalid(_) | ImportErr::NumberUsed(_)))),
                "{:?} legacy {} committed twice: {again:?}",
                graftyard_git::import::own(&it.event).map(|o| o.0),
                it.legacy
            );
        } else {
            changing.push((std::mem::discriminant(&it.event), again.is_ok()));
        }
    }
    // 2 issues, 2 pulls, 2 comments, 2 review comments, 2 reviews, a release, its asset, a label, a milestone, the hook,
    // the rule and 2 attachments.
    assert_eq!(owning, 18, "every row-writing item of the archive was sent again");
    assert!(changing.iter().any(|(_, ok)| *ok), "the git step and the other changes commit again: the CLI's guard");
    assert!(step(&mut w, batch(ImportStep::Finish, Vec::new())).is_ok());
}

/// F253: a real GHES export's records (`tests/ghes_real`, schema 1.0.1, from a GHES test instance, kept in
/// mona-actions/gh-commit-remap's `test/` under its MIT licence; the bare repository is left out). Every record maps
/// with both users as accounts: the open issue #5, the four merged pull requests at their `merge_commit_sha` by the
/// `merged` event's actor, the open #6, and the counter past #6. The export writes the same records back.
#[test]
fn a_real_ghes_export_maps_and_comes_back() {
    let dir = std::path::PathBuf::from(format!("{}/tests/ghes_real", env!("CARGO_MANIFEST_DIR")));
    let mut recs = Records::default();
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let file = p.file_name().unwrap().to_str().unwrap().to_owned();
        if file != "schema.json" && file.ends_with(".json") {
            recs.add_file(&file, &std::fs::read(&p).unwrap()).expect("a record file").unwrap();
        }
    }
    let schema: Value = serde_json::from_slice(&std::fs::read(dir.join("schema.json")).unwrap()).unwrap();
    assert_eq!(schema["version"], json!(migration::SCHEMA_VERSION));
    struct Real;
    impl Accounts for Real {
        fn account(&self, login: &str) -> Option<AccountId> {
            match login {
                "kuhlman-labs" => Some(AccountId(DbId(WRITER))),
                "amenocal" => Some(AccountId(DbId(WRITER2))),
                _ => None,
            }
        }
        fn login(&self, id: AccountId) -> Option<String> {
            match id.0.0 {
                WRITER => Some("kuhlman-labs".into()),
                WRITER2 => Some("amenocal".into()),
                _ => None,
            }
        }
    }
    let (src, host) = ("Test/TestRepo", "kuhlman-labs-03403a53280db4479.ghe-test.ninja");
    let mut w = world();
    let git = Git { refs: Vec::new(), pack: None, files: Default::default() };
    let p = plan(&recs, src, REPO, Ulid(81), &Real, git, Some(host), 8).expect("the real export maps");
    assert_eq!((p.issues, p.pulls, p.merged, p.comments, p.reviews), (1, 5, 4, 0, 0));
    assert!(p.ghosts.is_empty(), "{:?}", p.ghosts);
    for b in p.steps {
        step(&mut w, b).expect("the real export imports");
    }
    let five = row(&mut w, 5);
    assert_eq!(
        (five.kind, five.created, five.author, five.open),
        (IssueKind::Issue, t("2024-07-26T14:58:43Z"), Some(AccountId(DbId(WRITER))), true)
    );
    let f = w.fold();
    let one = pull_head(&*f.core, IssueNumber(1)).unwrap();
    assert_eq!(
        one.state,
        PrState::Merged {
            at: t("2024-07-26T14:47:57Z"),
            by: UserId(AccountId(DbId(WRITER))),
            merge_commit: graftyard_git::refs::ObjectId::parse_hex(b"f3725f4807e6805bc0923c970788f511402e1bd1")
                .unwrap(),
            final_head: graftyard_git::refs::ObjectId::parse_hex(b"ee262a2438f7afec9edb23e48dd0b42e66e67b3e").unwrap(),
        }
    );
    assert!(matches!(pull_head(&*f.core, IssueNumber(6)).unwrap().state, PrState::Open { .. }), "#6 stays open");
    let opened = w.commit(issue(
        user(WRITER),
        IssueOp::OpenIssue {
            title: "after".into(),
            body: "".into(),
            labels: SmallVec::new(),
            assignees: SmallVec::new(),
        },
    ));
    assert_eq!(number(&opened), 7, "the counter moved past #6");

    // Each field the export writes for an issue or pull request is the archive's.
    let export = migration::export(host, src, &*f.core, &*f.meta, &Real);
    for kind in ["issues", "pull_requests"] {
        let (got, want) = (&export.0[kind], recs.of(kind));
        assert_eq!(got.len(), want.len(), "{kind}");
        for (g, x) in got.iter().zip(want) {
            for k in ["url", "user", "title", "created_at", "closed_at", "merged_at"] {
                assert_eq!(g[k], x[k], "{kind} {} field {k}", x["url"]);
            }
            for k in ["ref", "sha"] {
                for side in ["base", "head"] {
                    assert_eq!(g[side][k], x[side][k], "{kind} {} {side}.{k}", x["url"]);
                }
            }
        }
    }
}
