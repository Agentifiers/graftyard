#!/usr/bin/env python3
"""BF-86 caps row, the Unset line's probe (`tests/m7/bf86/caps-plan.md`): as each seeded account, the push
advertisement's status and headers, then one small push's `--porcelain` lines. Run before edge day 1 and after edge
day 2; the row compares the two outputs. Headers that change per request are dropped (date, ray, request id, timing,
the test install's `x-graft-*` stage headers). The token comes from <seed.json> and never reaches argv or the output.

    python3 tests/m7/bf86/probe.py <edge url> <seed.json>
"""
import base64, json, os, random, subprocess, sys, tempfile, urllib.request

EDGE, SEED = sys.argv[1], json.load(open(sys.argv[2]))
VOLATILE = {"date", "cf-ray", "x-github-request-id", "server-timing", "nel", "report-to", "alt-svc", "server",
            "content-length", "transfer-encoding", "connection"}

for role in ("capa", "capb"):
    s = SEED[role]
    url = f"{EDGE}/{s['login']}/{s['repo']}.git"
    auth = "Basic " + base64.b64encode(f"x:{s['token']}".encode()).decode()
    req = urllib.request.Request(f"{url}/info/refs?service=git-receive-pack",
                                 headers={"authorization": auth, "user-agent": "git/2.56.0"})
    with urllib.request.urlopen(req, timeout=60) as r:
        heads = sorted((k.lower(), v) for k, v in r.getheaders()
                       if k.lower() not in VOLATILE and not k.lower().startswith("x-graft"))
        print(json.dumps({"who": role, "advert": r.status, "headers": heads}))
    d = tempfile.mkdtemp(prefix="bf86-probe-")
    tok = os.path.join(d, "t")
    with open(os.open(tok, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(s["token"])
    ask = os.path.join(d, "ask.sh")
    with open(ask, "w") as f:
        f.write(f"#!/bin/sh\ncase \"$1\" in Username*) echo x;; *) cat '{tok}';; esac\n")
    os.chmod(ask, 0o700)
    env = dict(os.environ, GIT_ASKPASS=ask, GIT_TERMINAL_PROMPT="0", GIT_AUTHOR_NAME="p", GIT_AUTHOR_EMAIL="p@x",
               GIT_COMMITTER_NAME="p", GIT_COMMITTER_EMAIL="p@x", GIT_HTTP_MAX_RETRIES="1")
    w = os.path.join(d, "w")
    git = lambda *a: subprocess.run(["git", "-C", w, *a], env=env, capture_output=True, text=True)
    subprocess.run(["git", "init", "-q", "-b", "probe", w], env=env, check=True)
    with open(os.path.join(w, "f"), "wb") as f:
        f.write(random.randbytes(4096))
    git("add", "-A")
    git("commit", "-qm", "probe")
    # A new branch each probe, so before and after both read `[new branch]`.
    r = git("push", "--porcelain", url, f"HEAD:refs/heads/probe-{random.randrange(1 << 30)}")
    # The porcelain status lines without the ref column, which names the probe's branch.
    lines = [" ".join(l.split("\t")[::2]) if "\t" in l else l for l in r.stdout.splitlines()]
    print(json.dumps({"who": role, "push_exit": r.returncode, "porcelain": lines}))
