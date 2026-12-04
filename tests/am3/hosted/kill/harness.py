#!/usr/bin/env python3
"""LM-3's kill row's scripted harness (`build/BUILD-PLAN.md`, AM3-WP1): one Graftyard-run task's work, as a Sandbox runs
it under `graft-controller`'s `TaskBox`. It clones the task's base through the outbound router, checks out
`GRAFTYARD_START` (the last acked push, empty for the base), and every `INTERVAL` seconds commits one file
`work/<n>.txt` and pushes it to `refs/heads/graftyard/<task>/work`, until the branch holds `PUSHES` commits; then it
reports `Finished` to the box. A held task (below) reads `/verdicts` while held and reports its session log
(`/log`) before `Finished`. Each commit's message names the Sandbox and its wall time, so the row reads from the
branch which Sandbox made each push and when.

Environment, from the box (`GRAFTYARD_SANDBOX`, `GRAFTYARD_START`, and `GRAFTYARD_TEST` when the base's
`.github/agents/graftyard.yml` names a test command) and the image's entrypoint arguments:
    python3 /harness.py <host> <owner>/<repo> [pushes] [interval s] [path every push rewrites]
With `GRAFTYARD_TEST` set, each commit is tested before its push: the command runs in the checkout with `sh -c`, and
the result goes to the box as `{"tested": {"commit", "ok", "exit"}}`, which the box's push gate reads (AM3-WP6). A
failing commit is still pushed once, so the log shows the gate's refusal, and then the harness reports `Failed`.
Without it the harness runs as before.
The container's CA is per container (`tests/m0/results/m0-wp14.md`, item 6), so git and curl are pointed at it. No
credential is held here: the router attaches the task's tokens.
"""
import json
import os
import subprocess
import sys
import time
import urllib.request

host, repo = sys.argv[1], sys.argv[2]
pushes = int(sys.argv[3]) if len(sys.argv) > 3 else 8
interval = float(sys.argv[4]) if len(sys.argv) > 4 else 15
# AM4's A5 row: a path every push also rewrites (its first line names the Sandbox and push), so X's work overlaps and
# conflicts with another agent's edit of the same file.
touch = sys.argv[5] if len(sys.argv) > 5 else None
# LF-19's rotation cell: a held task also pushes one more commit every `hold_every` seconds while held, so the row
# reads an acked push after each key switch. 0 or absent: no pushes while held, as before.
hold_every = float(sys.argv[6]) if len(sys.argv) > 6 else 0
sandbox = os.environ["GRAFTYARD_SANDBOX"]
start = os.environ.get("GRAFTYARD_START", "")
test = os.environ.get("GRAFTYARD_TEST", "")
task = sandbox.rsplit("-", 1)[0]
ref = f"refs/heads/graftyard/{task}/work"
CA = "/etc/cloudflare/certs/cloudflare-containers-ca.crt"
env = dict(os.environ, GIT_SSL_CAINFO=CA, GIT_TERMINAL_PROMPT="0", GIT_AUTHOR_NAME="lm3-harness",
           GIT_AUTHOR_EMAIL="lm3@graftyard.invalid", GIT_COMMITTER_NAME="lm3-harness",
           GIT_COMMITTER_EMAIL="lm3@graftyard.invalid")
# LF-19 runs tasks on several repositories under one controller: `<owner>/<repo>` may list several, comma-separated,
# and the harness takes the first the router lets it read, which is the task's base (it refuses every other).
if "," in repo:
    for r in repo.split(","):
        if subprocess.run(["git", "ls-remote", f"https://{host}/{r}.git", "HEAD"], env=env, capture_output=True,
                          timeout=120).returncode == 0:
            repo = r
            break
    print(f"base {repo}", flush=True)
url = f"https://{host}/{repo}.git"


def git(*a, check=True):
    r = subprocess.run(["git", *a], cwd="/work/r", env=env, capture_output=True, text=True)
    if check and r.returncode:
        raise SystemExit(f"git {a[0]}: {r.stderr.strip()[-300:]}")
    return r.stdout.strip()


def controller(path, body=None):
    """One request to the box at `controller.graftyard.internal`: (status, parsed JSON or None)."""
    ctx = __import__("ssl").create_default_context(cafile=CA)
    req = urllib.request.Request(f"https://controller.graftyard.internal{path}", method="GET" if body is None else "POST",
                                 data=None if body is None else json.dumps(body).encode(),
                                 headers={"content-type": "application/json"})
    try:
        with urllib.request.urlopen(req, context=ctx, timeout=30) as r:
            return r.status, json.loads(r.read() or b"null")
    except urllib.error.HTTPError as e:
        return e.code, None


def report(event):
    status, _ = controller("/report", event)
    print(f"report {event}: {status}", flush=True)


def tested():
    """Runs the test command on HEAD and reports the result. True when it passed, or with no `GRAFTYARD_TEST`."""
    if not test:
        return True
    commit = git("rev-parse", "HEAD")
    r = subprocess.run(["sh", "-c", test], cwd="/work/r", env=env, capture_output=True, text=True)
    print(f"test {commit} exit {r.returncode}: {(r.stdout + r.stderr).strip()[-200:]}", flush=True)
    report({"tested": {"commit": commit, "ok": r.returncode == 0, "exit": r.returncode}})
    return r.returncode == 0


for attempt in range(30):
    if subprocess.run(["git", "clone", "-q", url, "/work/r"], env=env).returncode == 0:
        break
    time.sleep(5)
else:
    raise SystemExit("clone failed")
# Fork mode (`fork-mode`): the router refuses receive-pack on the base and routes the workspace fork
# `<owner>-agents/<name>`, so pushes go there when the router lets the fork be read; in-repo it refuses the fork
# (`OtherRepo`) and pushes stay on the base.
owner, name = repo.split("/", 1)
fork_url = f"https://{host}/{owner}-agents/{name}.git"
src = "origin"
if subprocess.run(["git", "ls-remote", fork_url, "HEAD"], env=env, capture_output=True).returncode == 0:
    git("remote", "set-url", "--push", "origin", fork_url)
    git("fetch", "-q", fork_url, f"+refs/heads/*:refs/remotes/fork/*", check=False)
    src = fork_url
    print(f"pushing to the workspace fork {owner}-agents/{name}", flush=True)
if start:
    # The last acked push is on the task's branch; fetch it, since a fresh clone of the base may not hold it.
    # The last acked push is on the task's branch, or was before a push the box never saw acked replaced it; fetch the
    # branch and the commit itself, then push with force from it (a later unacked push is lost work, not history).
    git("fetch", "-q", src, f"+{ref}:refs/remotes/origin/work")
    git("fetch", "-q", src, start, check=False)
    git("checkout", "-q", start)
done = int(git("rev-list", "--count", "HEAD")) - int(git("rev-list", "--count", "origin/HEAD"))
print(f"{sandbox} from {start or 'base'}: {done} of {pushes} pushes done", flush=True)
def push_one():
    """One commit of 256 KiB of noise, tested when the base names a test command, pushed with up to 5 tries."""
    global done
    done += 1
    os.makedirs("/work/r/work", exist_ok=True)
    # 256 KiB of noise per push, so a push lasts long enough for the row to kill a Sandbox during one.
    open(f"/work/r/work/{done}.txt", "w").write(f"{done}\n{os.urandom(131072).hex()}\n")
    git("add", "work")
    if touch:
        os.makedirs(os.path.dirname(f"/work/r/{touch}") or "/work/r", exist_ok=True)
        open(f"/work/r/{touch}", "w").write(f"package auth // {sandbox} push {done}\n")
        git("add", touch)
    git("commit", "-q", "-m", f"push {done} by {sandbox} at {time.time():.3f}")
    if not tested():
        # The push is sent once so the row reads the gate's refusal; then the task ends failed.
        r = subprocess.run(["git", "push", "origin", f"+HEAD:{ref}"], cwd="/work/r", env=env, capture_output=True,
                           text=True)
        print(f"push {done} with failing tests: exit {r.returncode}: {r.stderr.strip()[-400:]}", flush=True)
        report({"Failed": {"reason": f"tests failed on push {done}"}})
        time.sleep(3600)
        raise SystemExit(1)
    for t in range(5):
        r = subprocess.run(["git", "push", "-q", "origin", f"+HEAD:{ref}"], cwd="/work/r", env=env,
                           capture_output=True, text=True)
        if r.returncode == 0:
            print(f"push {done} ok at {time.time():.3f}", flush=True)
            break
        print(f"push {done} try {t}: {r.stderr.strip()[-200:]}", flush=True)
        time.sleep(3)
    else:
        raise SystemExit(f"push {done} failed")


while done < pushes:
    time.sleep(interval)
    push_one()
# LM-3's in-repo row holds a task live while `refs/heads/hold/<task>` exists on the base (the row pushes and deletes
# it), at most 50 minutes. Each read goes through the router, so it counts as the Sandbox's activity (SILENT_MAX).
# While held it reads its verdicts between steps, as a harness wrapper would between turns (F146, OPEN-QUESTIONS A65):
# `GET /verdicts` every 20 s, each verdict printed and kept for the session log's plan.
hold, t0 = f"refs/heads/hold/{task}", time.time()
seen = []
last = t0
while time.time() - t0 < 50 * 60:
    r = subprocess.run(["git", "ls-remote", url, hold], env=env, capture_output=True, text=True)
    if r.returncode == 0 and not r.stdout.strip():
        break
    status, got = controller("/verdicts")
    for v in (got or {}).get("verdicts", []):
        seen.append(v)
        print(f"verdict {v.get('name')} on {v.get('refname')} at {v.get('head_sha')}: {v.get('title')}", flush=True)
    print(f"held by {hold} ({r.returncode}); verdicts {status}, {len(seen)} read", flush=True)
    if hold_every and time.time() - last >= hold_every:
        last = time.time()
        push_one()
    time.sleep(20)
# The session log, once: the host adds the acked pushes and one `graftyard/verdict` step per verdict read.
plan = "".join(f"read {v.get('name')} on {v.get('refname')}: {v.get('title')}\n" for v in seen)
status, _ = controller("/log", {"harness": {"name": "lm3-harness", "version": "1", "model": "none"}, "plan": plan,
                                "steps": []})
print(f"log: {status}", flush=True)
report("Finished")
time.sleep(3600)
