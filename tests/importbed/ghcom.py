#!/usr/bin/env python3
"""F253 (iv): a real migration export of a throwaway GitHub org, run through `graftyard import ghes` (M7-WP6; the
lead's ruling, 2026-12-05). The public real archives (`crates/git/tests/ghes_real`) carry no teams, protected branches,
review comments, hooks, release assets or LFS objects; this seeds each in one repository of an org the operator gives,
pulls a `/orgs/{org}/migrations` export of it, and checks what the archive holds and what the import maps.

    python3 tests/importbed/ghcom.py <org> --token-file <file> --out <dir> [--api https://api.github.com]
    python3 tests/importbed/ghcom.py --archive <archive.tar.gz> --out <dir>    # the checks only, on an export

The token (a classic PAT with `repo`, `admin:org` and `admin:repo_hook`, or the fine-grained equivalent) is read from
the file and never printed. Seeding, in repository `<org>/f253-probe` (created private with a README, reused when it
exists): a team `f253-core` with `push` on it; `main` protected (one approving review, status check `ci`); branch
`feature` with a commit and pull request #N from it, a COMMENT review on it with two review comments, the second a
reply; an issue with a comment; an inactive hook to https://example.com/f253-hook on push; a release `v0.1` on `main`
with the asset `f253.bin`; and an LFS object (uploaded through the batch API, its pointer committed as `big.bin`).
Attachments are not seeded: no API uploads one. Then the export: `POST /orgs/{org}/migrations` with the repository and
`lock_repositories: false`, polled until `exported`, and its archive downloaded to <out>/archive.tar.gz. Nothing is
deleted: the operator deletes the org when done.

The checks, each a line PASS or FAIL, and <out>/ghcom.jsonl:
1. Which record kinds the archive holds, with counts, against those F253 lists as unchecked (a kind the seeding made
   but the archive lacks is a FAIL, and a finding for F253: the reader cannot be checked against it).
2. `graftyard import ghes` through every stage for each repository, every archive user and org mapped to an account
   (so no claims): the accounts stage, then `--repo 7`; each must exit 0.
3. Per repository, the import's items counted against the archive's records: issues, pull requests, merged ones,
   comments, review comments, reviews, releases, release assets and attachments (skipped files named).
4. The `rest:migrations` round trip, `a_downloaded_rest_export_imports_to_the_same_records`, per repository. A real
   export carries fields and events the export does not write (F253: `referenced`, `closed` and `head_ref_deleted`
   events; `reactions`, `assignees`), so this line is a report, not a gate.

The live half, `tests/importbed/drive.mjs` against this archive, needs that driver to take an archive other than
`archive.py`'s; it does not yet.
"""
import argparse
import base64
import collections
import glob
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "../.."))
CLI = os.environ.get("GRAFTYARD_CLI", os.path.join(ROOT, "target/debug/graftyard"))
REPO = "f253-probe"
UNCHECKED = ["teams", "protected_branches", "pull_request_review_comments", "pull_request_reviews", "releases",
             "attachments", "issue_comments"]

fails = []


def check(out, name, ok, **facts):
    out.write(json.dumps({"check": name, "ok": bool(ok), **facts}) + "\n")
    out.flush()
    print(f"{'PASS' if ok else 'FAIL'} {name} {json.dumps(facts)[:400]}", flush=True)
    if not ok:
        fails.append(name)


class Api:
    def __init__(self, base, token):
        self.base, self.token = base.rstrip("/"), token

    def call(self, method, path, body=None, raw=None, ctype=None, ok=(200, 201, 204), url=None):
        h = {"accept": "application/vnd.github+json", "authorization": f"token {self.token}",
             "user-agent": "graftyard-f253", "x-github-api-version": "2022-11-28"}
        data = raw
        if body is not None:
            data, h["content-type"] = json.dumps(body).encode(), "application/json"
        if ctype:
            h["content-type"] = ctype
        r = urllib.request.Request(url or f"{self.base}{path}", data=data, method=method, headers=h)
        try:
            with urllib.request.urlopen(r, timeout=300) as a:
                s, b = a.status, a.read()
        except urllib.error.HTTPError as e:
            s, b = e.code, e.read()
        v = json.loads(b) if b[:1] in (b"{", b"[") else b
        if s not in ok:
            raise SystemExit(f"{method} {url or path}: {s} {str(v)[:300]}")
        return s, v


def seed(api, org):
    s, me = api.call("GET", "/user")
    full = f"{org}/{REPO}"
    s, _ = api.call("GET", f"/repos/{full}", ok=(200, 404))
    if s == 404:
        api.call("POST", f"/orgs/{org}/repos", {"name": REPO, "private": True, "auto_init": True})
        time.sleep(3)
    _, main = api.call("GET", f"/repos/{full}/git/ref/heads/main")
    put = lambda path, text, branch, msg: api.call(
        "PUT", f"/repos/{full}/contents/{path}",
        {"message": msg, "content": base64.b64encode(text).decode(), "branch": branch}, ok=(200, 201, 422))
    # The LFS object: uploaded through the batch API, then its pointer committed on main.
    blob = b"f253 lfs object\n" * 64
    oid = hashlib.sha256(blob).hexdigest()
    host = api.base.replace("://api.", "://").rstrip("/") if "api.github.com" in api.base else api.base[:-len("/api/v3")]
    _, batch = api.call("POST", "", {"operation": "upload", "transfers": ["basic"],
                                     "objects": [{"oid": oid, "size": len(blob)}]},
                        url=f"{host}/{full}.git/info/lfs/objects/batch")
    act = (batch.get("objects") or [{}])[0].get("actions") or {}
    if "upload" in act:
        u = act["upload"]
        r = urllib.request.Request(u["href"], data=blob, method="PUT",
                                   headers={**u.get("header", {}), "content-type": "application/octet-stream"})
        urllib.request.urlopen(r, timeout=300).read()
    put(".gitattributes", b"*.bin filter=lfs diff=lfs merge=lfs -text\n", "main", "lfs")
    put("big.bin", f"version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {len(blob)}\n".encode(),
        "main", "an lfs pointer")
    _, main = api.call("GET", f"/repos/{full}/git/ref/heads/main")
    api.call("POST", f"/repos/{full}/git/refs", {"ref": "refs/heads/feature", "sha": main["object"]["sha"]},
             ok=(201, 422))
    put("feature.txt", b"one\ntwo\nthree\n", "feature", "a feature")
    _, pulls = api.call("GET", f"/repos/{full}/pulls?state=all&head={org}:feature")
    if pulls:
        pr = pulls[0]
    else:
        _, pr = api.call("POST", f"/repos/{full}/pulls", {"title": "F253 probe", "head": "feature", "base": "main",
                                                          "body": "Probe for the import, see #1."})
    n = pr["number"]
    _, rcs = api.call("GET", f"/repos/{full}/pulls/{n}/comments")
    if not rcs:
        api.call("POST", f"/repos/{full}/pulls/{n}/reviews", {"event": "COMMENT", "body": "a review",
                 "comments": [{"path": "feature.txt", "line": 2, "body": "why two?"}]})
        _, rcs = api.call("GET", f"/repos/{full}/pulls/{n}/comments")
        api.call("POST", f"/repos/{full}/pulls/{n}/comments/{rcs[0]['id']}/replies", {"body": "because"})
    _, issues = api.call("GET", f"/repos/{full}/issues?state=all&per_page=100")
    plain = [i for i in issues if "pull_request" not in i]
    if not plain:
        _, i = api.call("POST", f"/repos/{full}/issues", {"title": "F253 issue", "body": f"Fixed by #{n}"})
        api.call("POST", f"/repos/{full}/issues/{i['number']}/comments", {"body": f"cc @{me['login']}"})
    _, teams = api.call("GET", f"/orgs/{org}/teams")
    if not any(t["slug"] == "f253-core" for t in teams):
        api.call("POST", f"/orgs/{org}/teams", {"name": "f253-core", "repo_names": [full], "permission": "push"})
    api.call("PUT", f"/repos/{full}/branches/main/protection", {
        "required_status_checks": {"strict": False, "contexts": ["ci"]}, "enforce_admins": False,
        "required_pull_request_reviews": {"required_approving_review_count": 1}, "restrictions": None})
    _, hooks = api.call("GET", f"/repos/{full}/hooks")
    if not hooks:
        api.call("POST", f"/repos/{full}/hooks", {"name": "web", "active": False, "events": ["push"],
                 "config": {"url": "https://example.com/f253-hook", "content_type": "json"}})
    s, rel = api.call("GET", f"/repos/{full}/releases/tags/v0.1", ok=(200, 404))
    if s == 404:
        _, rel = api.call("POST", f"/repos/{full}/releases", {"tag_name": "v0.1", "target_commitish": "main",
                                                              "name": "v0.1", "body": "the probe's release"})
    if not rel.get("assets"):
        up = rel["upload_url"].split("{")[0] + "?name=f253.bin"
        api.call("POST", "", raw=b"f253 release asset\n", ctype="application/octet-stream", url=up)
    print(f"seeded {full}: pull request #{n}, LFS object {oid[:12]}")
    return full


def export(api, org, full, out):
    _, m = api.call("POST", f"/orgs/{org}/migrations", {"repositories": [full], "lock_repositories": False})
    for _ in range(120):
        _, m = api.call("GET", f"/orgs/{org}/migrations/{m['id']}")
        if m["state"] in ("exported", "failed"):
            break
        time.sleep(15)
    if m["state"] != "exported":
        raise SystemExit(f"migration {m['id']}: {m['state']}")
    req = urllib.request.Request(f"{api.base}/orgs/{org}/migrations/{m['id']}/archive",
                                 headers={"authorization": f"token {api.token}", "user-agent": "graftyard-f253",
                                          "accept": "application/vnd.github+json"})
    path = os.path.join(out, "archive.tar.gz")
    with urllib.request.urlopen(req, timeout=600) as a, open(path, "wb") as f:
        f.write(a.read())
    print(f"migration {m['id']} exported: {os.path.getsize(path)} bytes")
    return path


def checks(archive, out, seeded):
    log = open(os.path.join(out, "ghcom.jsonl"), "w")
    d = os.path.join(out, "x")
    subprocess.run(["rm", "-rf", d], check=True)
    os.makedirs(d)
    with tarfile.open(archive) as t:
        t.extractall(d, filter="data")
    L = lambda k: sum((json.load(open(f)) for f in sorted(glob.glob(f"{d}/{k}_*.json"))), [])
    kinds = collections.Counter()
    for f in glob.glob(f"{d}/*_[0-9][0-9][0-9][0-9][0-9][0-9].json"):
        kinds[os.path.basename(f).rsplit("_", 1)[0]] += len(json.load(open(f)))
    assets = sum(len(r.get("release_assets") or []) for r in L("releases"))
    lfs = glob.glob(f"{d}/repositories/*/*.git/lfs/objects/*/*/*")
    hooks = sum(len(r.get("webhooks") or []) for r in L("repositories"))
    held = {**kinds, "release_assets": assets, "lfs_objects": len(lfs), "webhooks": hooks}
    schema = json.load(open(os.path.join(d, "schema.json"))) if os.path.exists(os.path.join(d, "schema.json")) else {}
    want = UNCHECKED + ["release_assets", "lfs_objects", "webhooks"] if seeded else []
    missing = [k for k in want if not held.get(k)]
    check(log, "the archive holds each record kind the seeding made", not missing,
          schema=schema.get("version"), held=dict(sorted(held.items())), missing=missing)

    def login_urls():
        for r in L("users") + L("organizations"):
            yield r["url"].rsplit("/", 1)[1].lower()
        for k in kinds:
            for r in L(k):
                for key in ("user", "actor", "owner"):
                    v = r.get(key)
                    if isinstance(v, str) and re.match(r"https://[^/]+/[^/]+$", v):
                        yield v.rsplit("/", 1)[1].lower()
    acc = {login: 100 + i for i, login in enumerate(sorted(set(login_urls())))}
    accounts = os.path.join(out, "accounts.json")
    json.dump(acc, open(accounts, "w"))
    inst = os.path.join(out, "install.toml")
    open(inst, "w").write('install = "01JM7Y00000000000000001MP0"\naccount = "x"\nzone = "x"\ncustomer_key = "'
                          + "0" * 64 + '"\n\n[default_placement]\nname = "Tri"\nsites = [0, 1, 2]\nhome = 0\n'
                          'generation = 1\nat = 1\n')
    own = lambda u, src: bool(u) and re.match(r"https://[^/]+/" + re.escape(src) + r"(/|$|#)", u)
    for repo in L("repositories"):
        src = repo["url"].split("/", 3)[3]
        o = os.path.join(out, "import", src.replace("/", "_"))
        run = lambda *a: subprocess.run([CLI, "--config", inst, "import", "ghes", archive, "--source", src, "--out", o,
                                         "--accounts", accounts, "--host", "here.example", *a],
                                        capture_output=True, text=True)
        a, b = run(), run("--repo", "7")
        said = (b.stdout + b.stderr).strip().splitlines()
        check(log, f"{src}: graftyard import ghes maps every stage", a.returncode == 0 and b.returncode == 0,
              accounts_stage=(a.stdout + a.stderr).strip()[-200:], said=said[-3:])
        if b.returncode:
            continue
        got = collections.Counter()
        for r in json.load(open(os.path.join(o, "requests.json"))):
            for it in r["cmd"]["import"]["batch"]["items"]:
                ev = it["event"]
                k = next(iter(ev)) if isinstance(ev, dict) else ev
                if k == "Comment":
                    k = "ReviewComment" if "Review" in json.dumps(ev["Comment"]["Created"]["on"]) else "Comment"
                got[k] += 1
                got["Merged"] += k == "PrOpened" and bool(it.get("merged"))
        on = lambda x, *ks: next((x[k] for k in ks if x.get(k)), None)
        skipped = sum(1 for line in said if "attachments skipped" in line)
        rec = {
            "IssueOpened": [x for x in L("issues") if own(on(x, "repository", "url"), src)],
            "PrOpened": [x for x in L("pull_requests") if own(on(x, "repository", "url"), src)],
            "Comment": [x for x in L("issue_comments") if own(on(x, "issue", "pull_request"), src)],
            "ReviewComment": [x for x in L("pull_request_review_comments") if own(x.get("pull_request"), src)],
            "Review": [x for x in L("pull_request_reviews") if own(x.get("pull_request"), src)],
            "Release": [x for x in L("releases") if own(x.get("repository"), src)],
        }
        want = {k: len(v) for k, v in rec.items()}
        want["Merged"] = sum(1 for x in rec["PrOpened"] if x.get("merged_at"))
        want["ReleaseAsset"] = sum(len(x.get("release_assets") or []) for x in rec["Release"])
        atts = [x for x in L("attachments") if own(on(x, "issue", "pull_request", "issue_comment"), src)]
        diff = {k: (w, got[k]) for k, w in want.items() if got[k] != w}
        n_att = len(atts) - got["Attachment"]
        check(log, f"{src}: every record the archive holds becomes an import item", not diff and (n_att == 0 or skipped),
              want=want, got={k: got[k] for k in want}, attachments=len(atts), attachments_skipped=n_att, diff=diff)
        t = subprocess.run(["cargo", "test", "-q", "-p", "graftyard-git", "--test", "import",
                            "a_downloaded_rest_export_imports_to_the_same_records", "--", "--ignored", "--nocapture"],
                           cwd=ROOT, capture_output=True, text=True,
                           env={**os.environ, "MIGRATION_ARCHIVE_DIR": d, "MIGRATION_SOURCE": src,
                                "CARGO_INCREMENTAL": "0"})
        said = t.stdout + t.stderr
        m = re.search(r"failed: (\S+) comes back as the archive holds it", said)
        first = f"{m.group(1)} differ" if m else next(
            (line for line in t.stdout.splitlines() if line.startswith(src)), said.strip()[-200:])
        line = {"check": f"{src}: rest:migrations round trip (a report, not a gate)", "same": t.returncode == 0,
                "said": first[:300]}
        log.write(json.dumps(line) + "\n")
        print(f"INFO {line['check']} same={line['same']} {line['said']}", flush=True)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("org", nargs="?")
    p.add_argument("--token-file")
    p.add_argument("--api", default="https://api.github.com")
    p.add_argument("--archive")
    p.add_argument("--out", required=True)
    a = p.parse_args()
    os.makedirs(a.out, exist_ok=True)
    if not os.path.exists(CLI):
        subprocess.run(["cargo", "build", "-q", "-p", "graftyard"], cwd=ROOT, check=True,
                       env={**os.environ, "CARGO_INCREMENTAL": "0"})
    if a.archive:
        checks(a.archive, a.out, seeded=False)
    else:
        if not (a.org and a.token_file):
            p.error("<org> and --token-file, or --archive")
        api = Api(a.api, open(a.token_file).read().strip())
        full = seed(api, a.org)
        checks(export(api, a.org, full, a.out), a.out, seeded=True)
    print(f"{'FAIL' if fails else 'PASS'}: {len(fails)} failed" + (f": {fails}" if fails else ""))
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
