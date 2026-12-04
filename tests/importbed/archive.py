"""BF-65's synthetic `ghe-migrator` archive for a live install (M7-WP6; `tests/m7/results/m7-wp6-bf65.md`), built from
GitHub's documented format as `crates/git/tests/import.rs`'s `archive()` is, with a real bare repository, under m7y
names: org `m7yo` (`m7ya` and the mapped `m7yc` admins, `m7yb` a member), repository `m7yo/tool`, users `m7ya` and
`m7yb` (new here), `m7yc` and `m7yw` (mapped: accounts with PATs before the import), and `m7yz`, who is named by an
issue but is no user of the archive, so its records import as `ghost`. Issues and pull requests 1, 3, 4 and 7 (out of
order, with gaps): #3 merged with its merge commit on `main`, #7 open with a review and a review comment, comments that
mention `@m7yw` (who watches before the import) and link `#N`, a release, a protected branch, a milestone, a label,
a webhook on push, issues, issue_comment and pull_request, collaborator `m7yw` (read), team `core`, and
`.github/workflows/ci.yml` on `main`; and files (F254): an image attached to #1's comment, whose body links it, a log
attached to #4 by `m7yz`, the release's asset `tool.tgz`, and one LFS object under the bare repository's `lfs/objects`.

    python3 tests/importbed/archive.py <out dir> <hook url>

Writes <out>/archive.tar.gz and <out>/expect.json (each issue's number, title, created_at, author login, and merged
state; the refs) for the driver.
"""
import hashlib
import json
import os
import subprocess
import sys
import tarfile
import io

OUT, HOOK = sys.argv[1], sys.argv[2]
HOST = "https://ghes.m7y.example"
SRC = "m7yo/tool"
SHOT_URL = f"{HOST}/storage/user/1/files/1b2c"


def u(login):
    return f"{HOST}/{login}"


def r(path=""):
    return f"{HOST}/{SRC}{path}"


def git(*args, cwd):
    env = dict(os.environ, GIT_AUTHOR_NAME="m7ya", GIT_AUTHOR_EMAIL="m7ya@m7y.example", GIT_COMMITTER_NAME="m7ya",
               GIT_COMMITTER_EMAIL="m7ya@m7y.example", GIT_AUTHOR_DATE="2019-01-02T03:04:05Z",
               GIT_COMMITTER_DATE="2019-01-02T03:04:05Z")
    return subprocess.run(["git", *args], cwd=cwd, env=env, check=True, capture_output=True, text=True).stdout.strip()


os.makedirs(OUT, exist_ok=True)
work = os.path.join(OUT, "work")
subprocess.run(["rm", "-rf", work, os.path.join(OUT, "tool.git")], check=True)
os.makedirs(os.path.join(work, ".github", "workflows"))
git("init", "-q", "-b", "main", cwd=work)
open(os.path.join(work, "README.md"), "w").write("tool\n")
open(os.path.join(work, ".github", "workflows", "ci.yml"), "w").write(
    "on: [push, pull_request]\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo hi\n")
os.makedirs(os.path.join(work, "src"))
open(os.path.join(work, "src", "lib.rs"), "w").write("pub fn one() {}\n")
git("add", "-A", cwd=work)
git("commit", "-q", "-m", "one", cwd=work)
c1 = git("rev-parse", "HEAD", cwd=work)
git("checkout", "-q", "-b", "fix", cwd=work)
open(os.path.join(work, "src", "lib.rs"), "a").write("pub fn fix() {}\n")
git("commit", "-q", "-am", "Fix #1", cwd=work)
c2 = git("rev-parse", "HEAD", cwd=work)
git("checkout", "-q", "main", cwd=work)
git("merge", "-q", "--no-ff", "-m", "Merge pull request #3 from m7yo/fix", "fix", cwd=work)
c3 = git("rev-parse", "HEAD", cwd=work)
git("tag", "v1.0", cwd=work)
git("checkout", "-q", "-b", "idea", cwd=work)
open(os.path.join(work, "src", "lib.rs"), "a").write("pub fn idea() {}\npub fn more() {}\n")
git("commit", "-q", "-am", "Draft idea", cwd=work)
c4 = git("rev-parse", "HEAD", cwd=work)
git("checkout", "-q", "main", cwd=work)
bare = os.path.join(OUT, "tool.git")
subprocess.run(["git", "clone", "-q", "--bare", work, bare], check=True)

repo = [{
    "type": "repository", "url": r(), "owner": u("m7yo"), "name": "tool", "description": "imported by BF-65",
    "website": "", "private": True, "has_issues": True, "has_wiki": False, "default_branch": "main",
    "git_url": "tarball://root/repositories/m7yo/tool.git", "created_at": "2019-01-02T03:04:05Z",
    "labels": [{"url": r("/labels/bug#label-9001"), "name": "bug", "color": "d73a4a", "description": "broken",
                "created_at": "2019-01-02T03:04:06Z"}],
    "webhooks": [{"payload_url": HOOK, "content_type": "json", "active": True, "insecure_ssl": "0",
                  "events": ["push", "issues", "issue_comment", "pull_request"], "created_at": "2019-01-03T00:00:00Z"}],
    "collaborators": [{"user": u("m7yw"), "permission": "pull"}],
}]
users = [
    {"type": "user", "url": u("m7ya"), "login": "m7ya", "name": "A", "created_at": "2018-01-02T03:04:05Z",
     "emails": [{"address": "m7ya@m7y.example", "primary": True}]},
    {"type": "user", "url": u("m7yb"), "login": "m7yb", "created_at": "2018-02-03T04:05:06Z"},
    {"type": "user", "url": u("m7yc"), "login": "m7yc"},
    {"type": "user", "url": u("m7yw"), "login": "m7yw"},
]
orgs = [{"type": "organization", "url": u("m7yo"), "login": "m7yo", "name": "M7Y",
         "members": [{"user": u("m7ya"), "role": "admin", "state": "active"},
                     {"user": u("m7yc"), "role": "admin", "state": "active"},
                     {"user": u("m7yb"), "role": "direct_member", "state": "active"}]}]
teams = [{"type": "team", "url": f"{HOST}/orgs/m7yo/teams/core", "organization": u("m7yo"), "name": "core",
          "permissions": [{"repository": r(), "access": "push"}],
          "members": [{"user": u("m7ya"), "role": "maintainer"}, {"user": u("m7yb"), "role": "member"}]}]
milestones = [{"type": "milestone", "url": r("/milestones/2"), "repository": r(), "user": u("m7ya"), "title": "v1",
               "state": "open", "created_at": "2019-02-01T00:00:00Z"}]
issues = [
    {"type": "issue", "url": r("/issues/4"), "repository": r(), "user": u("m7yz"), "title": "see #3",
     "body": "Fixed by #3, reported in #1. cc @m7yw", "labels": [r("/labels/bug")], "milestone": r("/milestones/2"),
     "created_at": "2019-03-04T05:06:07Z", "closed_at": None},
    {"type": "issue", "url": r("/issues/1"), "repository": r(), "user": u("m7yb"), "title": "first",
     "body": "@m7yw please look", "labels": [], "created_at": "2019-03-01T00:00:00Z",
     "closed_at": "2019-03-05T00:00:00Z"},
]
pulls = [
    {"type": "pull_request", "url": r("/pull/3"), "repository": r(), "user": u("m7ya"), "title": "Fix #1",
     "body": "Closes #1", "base": {"ref": "main", "sha": c1}, "head": {"ref": "fix", "sha": c2}, "labels": [],
     "work_in_progress": False, "created_at": "2019-03-02T00:00:00Z", "merged_at": "2019-03-05T00:00:00Z",
     "closed_at": "2019-03-05T00:00:00Z", "merge_commit_sha": c3},
    {"type": "pull_request", "url": r("/pull/7"), "repository": r(), "user": u("m7yb"), "title": "Draft idea",
     "body": "", "base": {"ref": "main", "sha": c3}, "head": {"ref": "idea", "sha": c4}, "labels": [],
     "work_in_progress": False, "created_at": "2019-04-01T00:00:00Z", "closed_at": None},
]
events = [{"type": "issue_event", "url": r("/pull/3"), "pull_request": r("/pull/3"), "actor": u("m7yb"),
           "event": "merged", "commit_id": c3, "created_at": "2019-03-05T00:00:00Z"}]
comments = [
    {"type": "issue_comment", "url": r("/issues/1#issuecomment-5001"), "issue": r("/issues/1"), "user": u("m7ya"),
     "body": f"Will fix in #3, @m7yw ![shot]({SHOT_URL})", "created_at": "2019-03-01T12:00:00Z"},
    {"type": "issue_comment", "url": r("/pull/3#issuecomment-5002"), "pull_request": r("/pull/3"),
     "user": u("m7yz"), "body": "LGTM, cc @m7yb", "created_at": "2019-03-03T00:00:00Z"},
]
reviews = [
    {"type": "pull_request_review", "url": r("/pull/3#pullrequestreview-6001"), "pull_request": r("/pull/3"),
     "user": u("m7yb"), "body": "ok", "state": "APPROVED", "head_sha": c2, "submitted_at": "2019-03-04T00:00:00Z"},
    {"type": "pull_request_review", "url": r("/pull/7#pullrequestreview-6002"), "pull_request": r("/pull/7"),
     "user": u("m7ya"), "body": "", "state": "COMMENTED", "head_sha": c4, "submitted_at": "2019-04-02T00:00:00Z"},
]
review_comments = [
    {"type": "pull_request_review_comment", "url": r("/pull/7#discussion_r7001"), "pull_request": r("/pull/7"),
     "pull_request_review": r("/pull/7#pullrequestreview-6002"), "user": u("m7ya"), "body": "why?",
     "path": "src/lib.rs", "line": 3, "side": "RIGHT", "commit_id": c4, "created_at": "2019-04-02T00:00:00Z"},
]
releases = [{"type": "release", "url": r("/releases/tag/v1.0#release-8001"), "repository": r(), "user": u("m7ya"),
             "tag_name": "v1.0", "target_commitish": "main", "name": "One", "body": "first", "draft": False,
             "prerelease": False, "created_at": "2019-03-06T00:00:00Z",
             "release_assets": [{"id": 8101, "name": "tool.tgz", "label": "Tool", "content_type": "application/gzip",
                                 "asset_url": "tarball://root/release_assets/5f60/tool.tgz",
                                 "created_at": "2019-03-06T00:01:00Z"}]}]
# F254: an attachment on #1's comment (its body links it) and one on #4 by `m7yz` (ghost); a release asset; an LFS
# object where `git lfs fetch --all` puts it in the bare repository (Graftyard's extension).
files = {"attachments/1b2c/shot.png": b"\x89PNG m7y shot", "attachments/3d4e/log.txt": b"m7y log\n",
         "release_assets/5f60/tool.tgz": b"m7y tool tarball"}
lfs_bytes = b"m7y lfs object bytes\n"
lfs_oid = hashlib.sha256(lfs_bytes).hexdigest()
files[f"repositories/{SRC}.git/lfs/objects/{lfs_oid[:2]}/{lfs_oid[2:4]}/{lfs_oid}"] = lfs_bytes
attachments = [
    {"type": "attachment", "url": SHOT_URL, "issue": r("/issues/1"), "issue_comment": r("/issues/1#issuecomment-5001"),
     "user": u("m7ya"), "asset_name": "shot.png", "asset_content_type": "image/png",
     "asset_url": "tarball://root/attachments/1b2c/shot.png", "created_at": "2019-03-01T12:00:00Z"},
    {"type": "attachment", "url": f"{HOST}/storage/user/1/files/3d4e", "issue": r("/issues/4"), "user": u("m7yz"),
     "asset_name": "log.txt", "asset_content_type": "text/plain",
     "asset_url": "tarball://root/attachments/3d4e/log.txt", "created_at": "2019-03-04T05:06:08Z"},
]
protected = [{"type": "protected_branch", "name": "main", "url": r("/protected_branches/1"), "repository": r(),
              "admin_enforced": False, "required_status_checks": [], "required_approving_review_count": 1}]

path = os.path.join(OUT, "archive.tar.gz")
with tarfile.open(path, "w:gz") as t:
    def add(name, v):
        b = json.dumps(v).encode()
        i = tarfile.TarInfo(f"./{name}")
        i.size = len(b)
        i.mode = 0o644
        t.addfile(i, io.BytesIO(b))
    add("schema.json", {"version": "1.0.1"})
    for name, v in [("users", users), ("organizations", orgs), ("teams", teams), ("repositories", repo),
                    ("milestones", milestones), ("issues", issues), ("pull_requests", pulls),
                    ("issue_events", events), ("issue_comments", comments), ("pull_request_reviews", reviews),
                    ("pull_request_review_comments", review_comments), ("releases", releases),
                    ("protected_branches", protected), ("attachments", attachments)]:
        add(f"{name}_000001.json", v)
    t.add(bare, arcname="repositories/m7yo/tool.git")
    for name, b in files.items():
        i = tarfile.TarInfo(name)
        i.size = len(b)
        i.mode = 0o644
        t.addfile(i, io.BytesIO(b))

login = lambda url: url.rsplit("/", 1)[1]
on = lambda v: int((v.get("issue") or v["pull_request"]).rsplit("/", 1)[1])
known = {"m7ya", "m7yb", "m7yc", "m7yw"}
expect = {
    "issues": sorted([{"number": int(i["url"].rsplit("/", 1)[1]), "title": i["title"], "created_at": i["created_at"],
                       "user": login(i["user"]) if login(i["user"]) in known else "ghost",
                       "closed": i["closed_at"] is not None, "pull": "/pull/" in i["url"],
                       "merged_at": i.get("merged_at"), "merge_commit_sha": i.get("merge_commit_sha")}
                      for i in issues + pulls], key=lambda i: i["number"]),
    "comments": sorted([{"created_at": c["created_at"], "body": c["body"].replace(SHOT_URL, "{shot}"),
                         "user": login(c["user"]) if login(c["user"]) in known else "ghost"} for c in comments],
                       key=lambda c: c["created_at"]),
    "release": {"tag_name": "v1.0", "created_at": "2019-03-06T00:00:00Z", "author": "m7ya",
                "assets": [{"name": "tool.tgz", "sha256": hashlib.sha256(files["release_assets/5f60/tool.tgz"]).hexdigest()}]},
    # F254: each file by its bytes' SHA-256, with its archive path, name and content type where it has one.
    "files": [{"path": p, "sha256": hashlib.sha256(b).hexdigest(), "bytes": len(b)} for p, b in files.items()],
    "attachments": [{"name": a["asset_name"], "content_type": a["asset_content_type"],
                     "sha256": hashlib.sha256(files[a["asset_url"][len("tarball://root/"):]]).hexdigest()}
                    for a in attachments],
    "lfs": [{"oid": lfs_oid, "size": len(lfs_bytes)}],
    "refs": {"refs/heads/main": c3, "refs/heads/fix": c2, "refs/heads/idea": c4, "refs/tags/v1.0": c3},
    # Every archive id a `legacy_id` row maps, read off the records above: the repository's by kind and number
    # (`graftyard_git::import::LegacyKind`; a hook, a rule and an attachment by their place in their file, a milestone
    # by its number; a comment or review with the number it is on), and the owner's `Authz` rows by URL, each user and org (not `m7yz`, who has no record) and the
    # team and the repository.
    "legacy": {
        "repo": sorted(
            [["Issue", int(i["url"].rsplit("/", 1)[1])] for i in issues + pulls]
            + [["Comment", int(c["url"].rsplit("-", 1)[1]), on(c)] for c in comments]
            + [["ReviewComment", int(c["url"].rsplit("_r", 1)[1]), on(c)] for c in review_comments]
            + [["Review", int(v["url"].rsplit("-", 1)[1]), on(v)] for v in reviews]
            + [["Release", int(v["url"].rsplit("-", 1)[1])] for v in releases]
            + [["Label", int(l["url"].rsplit("-", 1)[1])] for l in repo[0]["labels"]]
            + [["Milestone", int(m["url"].rsplit("/", 1)[1])] for m in milestones]
            + [["Hook", i + 1] for i, _ in enumerate(repo[0]["webhooks"])]
            + [["Rule", i + 1] for i, _ in enumerate(protected)]
            + [["Asset", a["id"]] for v in releases for a in v["release_assets"]]
            + [["Attachment", i + 1] for i, _ in enumerate(attachments)]),
        "authz": sorted([["Account", a["url"]] for a in users + orgs] + [["Team", t["url"]] for t in teams]
                        + [["Repo", repo[0]["url"]]]),
    },
}
json.dump(expect, open(os.path.join(OUT, "expect.json"), "w"), indent=1)
print(f"{path}: {os.path.getsize(path)} bytes")
