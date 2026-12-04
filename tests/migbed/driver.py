#!/usr/bin/env python3
"""REST `/migrations`' driver (M7-WP6 piece 2b), for `tests/migbed/run.sh` and the hosted row on graft-m7w4.

Usage: driver.py <edge url> <seed dir> [<api host>]

Reads <seed dir>/seed.json (`seed.mjs`). With <api host> the REST calls carry it as `host` (a bed's front sets it
itself). Checks, each a line `PASS` or `FAIL`:

1. Org export of `m7x/one` and `m7x/two` by the org admin: 201 `pending`, then `exported` with an `archive_url`; the
   archive's 302 followed with no token; the BF-65 oracle on it: `tar -xzf`, `git fsck --strict --no-dangling` with
   every ref of each repository at the object `git ls-remote` reads, and `a_downloaded_rest_export_imports_to_the_same_
   records` (crates/git/tests/import.rs) for each repository. The list and `repositories` routes name both; `DELETE
   .../archive` is 204, the archive route then 404 and the export's `archive_url` gone.
2. User export of `m7xa/own` by m7xa: the same oracle.
3. `m7x/big` (over `EXPORT_PACK_MAX`): `failed`. `m7x/mid` (under it): `exported` and its archive whole, with the
   run's own time (`updated_at` less `created_at`) printed against `RUN_MS` (F293's measured figure).
4. A non-admin: the org member `m7xm` and the outsider `m7xo` get 404 on the org's list, start and export; `m7xo`
   gets 404 on m7xa's export id under `/user`.
5. `lock_repositories: true` is 422, and the unlock route 204; a download naming an owner with no `Placement` row 404.
Each export start that answers 5xx (a leader reset) is retried once after 5 s, and every retry is printed and kept.
Writes <seed dir>/driver.jsonl, one line per check with its numbers. Exits 1 on any FAIL.
"""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

EDGE = sys.argv[1].rstrip("/")
DIR = sys.argv[2]
HOST = sys.argv[3] if len(sys.argv) > 3 else None
ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
seed = json.load(open(os.path.join(DIR, "seed.json")))
tok = {u: v["token"] for u, v in seed["users"].items()}
out = open(os.path.join(DIR, "driver.jsonl"), "a")
fails = []


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a, **k):
        return None


opener = urllib.request.build_opener(NoRedirect)


def call(method, path, who=None, body=None, url=None, timeout=120):
    h = {"accept": "application/vnd.github+json", "user-agent": "graftyard-migbed"}
    if who:
        h["authorization"] = f"token {tok[who]}"
    if HOST:
        h["host"] = HOST
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        h["content-type"] = "application/json"
    r = urllib.request.Request(url or f"{EDGE}/api/v3{path}", data=data, method=method, headers=h)
    try:
        with opener.open(r, timeout=timeout) as a:
            s, hd, b = a.status, dict(a.headers), a.read()
    except urllib.error.HTTPError as e:
        s, hd, b = e.code, dict(e.headers), e.read()
    hd = {k.lower(): v for k, v in hd.items()}
    try:
        v = json.loads(b) if b else None
    except ValueError:
        v = b
    return s, hd, v


def check(name, ok, **facts):
    out.write(json.dumps({"check": name, "ok": bool(ok), **facts}) + "\n")
    out.flush()
    print(f"{'PASS' if ok else 'FAIL'} {name} {json.dumps(facts)[:300]}", flush=True)
    if not ok:
        fails.append(name)


retries = []


def start(base, who, body):
    """A start, retried once on a 5xx (a leader reset answers 503 `not leader` or `shed`); each retry recorded."""
    s, h, v = call("POST", base, who, body)
    if s >= 500:
        retries.append({"start": base, "repositories": body.get("repositories"), "first": s,
                        "message": (v or {}).get("message") if isinstance(v, dict) else None})
        time.sleep(5)
        s, h, v = call("POST", base, who, body)
        retries[-1]["then"] = s
    return s, h, v


def wait(base, who, mid, until=600):
    t0 = time.time()
    while time.time() - t0 < until:
        # `/user` has no route for one export (GHES 3.22): its list names it.
        if base.startswith("/user"):
            s, _, lst = call("GET", f"{base}?per_page=100", who)
            v = next((m for m in lst if m["id"] == mid), None) if s == 200 else None
        else:
            s, _, v = call("GET", f"{base}/{mid}", who)
        if s == 200 and v and v["state"] in ("exported", "failed"):
            return v, time.time() - t0
        time.sleep(2)
    return None, time.time() - t0


def iso(t):
    return time.mktime(time.strptime(t, "%Y-%m-%dT%H:%M:%SZ"))


def local_url(location):
    # The 302 names the install's host; on a bed the front is the way in.
    if HOST:
        return location
    path = location.split("://", 1)[1].split("/", 1)[1]
    return f"{EDGE}/{path}"


def remote_refs(full):
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
    a = tempfile.NamedTemporaryFile("w", delete=False, prefix="mb-askpass-")
    tf = a.name + ".tok"
    with open(tf, "w") as f:
        f.write(tok["m7xa"])
    os.chmod(tf, 0o600)
    a.write(f"#!/bin/sh\ncase \"$1\" in Username*) echo x;; *) cat '{tf}';; esac\n")
    a.close()
    os.chmod(a.name, 0o700)
    env["GIT_ASKPASS"] = a.name
    try:
        o = subprocess.run(["git", "ls-remote", f"{EDGE}/{full}.git"], env=env, capture_output=True, text=True, timeout=120)
    finally:
        os.remove(a.name)
        os.remove(tf)
    return sorted(l for l in o.stdout.splitlines()
                  if l.split("\t")[1].startswith(("refs/heads/", "refs/tags/")) and not l.endswith("^{}"))


def oracle(tag, base, who, mig, repos):
    v, secs = wait(base, who, mig["id"])
    check(f"{tag}: exported", v and v["state"] == "exported" and v.get("archive_url"), seconds=round(secs, 1),
          state=v and v["state"])
    if not v or v["state"] != "exported":
        return
    s, h, _ = call("GET", f"{base}/{mig['id']}/archive", who)
    loc = h.get("location", "")
    check(f"{tag}: archive 302", s == 302 and "/_services/migration/" in loc, status=s)
    t0 = time.time()
    s2, h2, body = call("GET", None, None, url=local_url(loc), timeout=600)
    took = time.time() - t0
    check(f"{tag}: download with no token", s2 == 200 and isinstance(body, bytes), status=s2,
          bytes=len(body) if isinstance(body, bytes) else None, seconds=round(took, 1))
    if s2 != 200:
        return
    work = tempfile.mkdtemp(prefix=f"mb-{tag}-")
    with open(f"{work}/a.tar.gz", "wb") as f:
        f.write(body)
    os.mkdir(f"{work}/x")
    t = subprocess.run(["tar", "-xzf", f"{work}/a.tar.gz", "-C", f"{work}/x"], capture_output=True, text=True)
    check(f"{tag}: tar -xzf", t.returncode == 0, err=t.stderr[-200:])
    for full in repos:
        bare = f"{work}/x/repositories/{full}.git"
        f = subprocess.run(["git", "--git-dir", bare, "fsck", "--strict", "--no-dangling"], capture_output=True,
                           text=True)
        check(f"{tag}: {full} fsck --strict", f.returncode == 0, err=f.stderr[-300:])
        got = subprocess.run(["git", "--git-dir", bare, "for-each-ref", "--format=%(objectname)\t%(refname)"],
                             capture_output=True, text=True).stdout.splitlines()
        want = remote_refs(full)
        check(f"{tag}: {full} refs", sorted(got) == want and want, refs=len(want))
        env = dict(os.environ, MIGRATION_ARCHIVE_DIR=f"{work}/x", MIGRATION_SOURCE=full, CARGO_INCREMENTAL="0")
        r = subprocess.run(["cargo", "test", "-q", "-p", "graftyard-git", "--test", "import",
                            "a_downloaded_rest_export_imports_to_the_same_records", "--", "--ignored", "--nocapture"],
                           cwd=ROOT, env=env, capture_output=True, text=True)
        line = next((l for l in r.stdout.splitlines() if l.startswith(full)), r.stderr[-300:])
        check(f"{tag}: {full} re-imports to the same records", r.returncode == 0, said=line)
    shutil.rmtree(work, ignore_errors=True)


org = seed["org"]["login"]
obase, ubase = f"/orgs/{org}/migrations", "/user/migrations"

# 4b. The download for an owner that does not exist here (no `Placement` row): 404, as GHES hides it.
s, _, _ = call("GET", None, None, url=f"{EDGE}/_services/migration/9999999/1/{'0' * 32}")
check("download for an owner with no Placement row is 404", s == 404, status=s)

# 5. The lock, refused; checked first so a refusal writes no export.
s, _, v = start(obase, "m7xa", {"repositories": [f"{org}/one"], "lock_repositories": True})
check("lock_repositories: true is 422", s == 422 and v["errors"][0]["field"] == "lock_repositories", status=s)

# 4. Non-admins.
for who in ("m7xm", "m7xo"):
    s1, _, _ = call("GET", obase, who)
    s2, _, _ = call("POST", obase, who, {"repositories": [f"{org}/one"]})
    check(f"{who} (not an org admin) gets 404 on the org's list and start", (s1, s2) == (404, 404), list=s1, start=s2)

# 1. The org export.
t0 = time.time()
s, _, mig = start(obase, "m7xa", {"repositories": [f"{org}/one", f"{org}/two"]})
check("org export: 201 pending", s == 201 and mig["state"] == "pending" and len(mig["repositories"]) == 2, status=s)
if s == 201:
    for who in ("m7xm", "m7xo"):
        s3, _, _ = call("GET", f"{obase}/{mig['id']}", who)
        check(f"{who} gets 404 on the org's export", s3 == 404, status=s3)
    oracle("org", obase, "m7xa", mig, [f"{org}/one", f"{org}/two"])
    s, _, lst = call("GET", obase, "m7xa")
    check("org list names it", s == 200 and any(m["id"] == mig["id"] for m in lst), status=s)
    s, _, rs = call("GET", f"{obase}/{mig['id']}/repositories", "m7xa")
    check("org repositories", s == 200 and sorted(r["full_name"] for r in rs) == [f"{org}/one", f"{org}/two"], status=s)
    s, _, _ = call("DELETE", f"{obase}/{mig['id']}/repos/one/lock", "m7xa")
    check("unlock is 204", s == 204, status=s)
    s, _, _ = call("DELETE", f"{obase}/{mig['id']}/archive", "m7xa")
    s2, _, _ = call("GET", f"{obase}/{mig['id']}/archive", "m7xa")
    s3, _, v = call("GET", f"{obase}/{mig['id']}", "m7xa")
    check("archive delete: 204, then 404, no archive_url", (s, s2) == (204, 404) and "archive_url" not in v,
          delete=s, archive=s2)

# 2. The user export.
s, _, mig = start(ubase, "m7xa", {"repositories": ["m7xa/own"]})
check("user export: 201 pending", s == 201 and mig["state"] == "pending", status=s)
if s == 201:
    s3, _, _ = call("GET", f"{ubase}/{mig['id']}/repositories", "m7xo")
    check("m7xo gets 404 on m7xa's export", s3 == 404, status=s3)
    oracle("user", ubase, "m7xa", mig, ["m7xa/own"])

# 3. Over EXPORT_PACK_MAX.
s, _, mig = start(obase, "m7xa", {"repositories": [f"{org}/big"]})
t201 = time.time()
check("big export: 201", s == 201, status=s)
if s == 201:
    v, secs = wait(obase, "m7xa", mig["id"])
    # The status's own clock: created at the start, updated when the run wrote `failed` (seconds, as GHES prints).
    ran = v and (iso(v["updated_at"]) - iso(v["created_at"]))
    check("big export fails (EXPORT_PACK_MAX)", v and v["state"] == "failed", state=v and v["state"],
          run_seconds=ran, seconds_to_failed_seen=round(time.time() - t201, 1))

# 3b. Under EXPORT_PACK_MAX, near it: the run's time against RUN_MS.
s, _, mig = start(obase, "m7xa", {"repositories": [f"{org}/mid"]})
check("mid export: 201", s == 201, status=s)
if s == 201:
    v, secs = wait(obase, "m7xa", mig["id"])
    ran = v and (iso(v["updated_at"]) - iso(v["created_at"]))
    check("mid export: exported within RUN_MS", v and v["state"] == "exported", state=v and v["state"],
          run_seconds=ran, seconds_seen=round(secs, 1))
    if v and v["state"] == "exported":
        s2, h, _ = call("GET", f"{obase}/{mig['id']}/archive", "m7xa")
        s3, _, body = call("GET", None, None, url=local_url(h.get("location", "")), timeout=600)
        check("mid export: archive downloads", s3 == 200 and isinstance(body, bytes),
              bytes=len(body) if isinstance(body, bytes) else None)

out.write(json.dumps({"retries": retries}) + "\n")
print(f"start retries: {json.dumps(retries)}")
print(f"{len(fails)} failed: {fails}" if fails else "all passed")
sys.exit(1 if fails else 0)
