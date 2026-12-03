#!/usr/bin/env python3
"""AM4-WP1's oracle for LM-4's rerun of L0-05: an implementation independent of `crates/git/src/predict.rs` and
`containers/git/server/predict.go`, from M0-WP16's `tests/m0/wp16/jobs.py` (the overlap rule) and `truth.py` (queue truth).

  python3 tests/am4/predictbed/truth.py --repo <linux bare repo> --events events.json --out truth.json [--workers 4]

For each push of `tests/m0/wp16/replay.py`'s events, in order: the live PathSet rows (a ref leaves when master merges
it), the other refs whose paths overlap the push's (a truncated row's directory overlaps every path under it), and for
each overlapping (push, other) pair the verdict a merge queue would reach on the push's base: land the head as a merge
commit on base, then `git merge-tree --write-tree` that commit with the other ref's head; HeadStale or OtherStale when a
side conflicts with base itself. Writes {"jobs": [{"i", "ref", "others": [{"ref", "head", "shared", "truth"}]}]}.
"""
import argparse, json, os, subprocess
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache

ap = argparse.ArgumentParser()
ap.add_argument("--repo", required=True)
ap.add_argument("--events", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--workers", type=int, default=4)
a = ap.parse_args()
ENV = {**os.environ, "GIT_AUTHOR_NAME": "q", "GIT_AUTHOR_EMAIL": "q@example.com", "GIT_COMMITTER_NAME": "q",
       "GIT_COMMITTER_EMAIL": "q@example.com", "GIT_AUTHOR_DATE": "1785542400 +0000", "GIT_COMMITTER_DATE": "1785542400 +0000"}


def git(*args, ok=(0,)):
    p = subprocess.run(["git", "-C", a.repo, *args], capture_output=True, text=True, env=ENV)
    if p.returncode not in ok:
        raise RuntimeError(f"{args}: {p.returncode} {p.stderr[:200]}")
    return p


def shared(p, q):
    """Paths of p that some path of q overlaps, as jobs.py counts them."""
    n = 0
    for x in p["paths"]:
        for y in q["paths"]:
            if x == y or (p["truncated"] and y.startswith(x + "/")) or (q["truncated"] and x.startswith(y + "/")):
                n += 1
                break
    return n


@lru_cache(maxsize=None)
def landed_commit(base, x):
    m = git("merge-tree", "--write-tree", "--no-messages", base, x, ok=(0, 1))
    if m.returncode == 1:
        return None
    return git("commit-tree", m.stdout.split()[0], "-p", base, "-p", x, "-m", "land").stdout.strip()


def truth(base, head, other):
    c1 = landed_commit(base, head)
    if c1 is None:
        return "HeadStale"
    if landed_commit(base, other) is None:
        return "OtherStale"
    m = git("merge-tree", "--write-tree", "--name-only", "--no-messages", c1, other, ok=(0, 1))
    return "Conflict" if m.returncode == 1 else "Clean"


events = json.load(open(a.events))["events"]
merged = {e["ref"]: e["merged"] for e in events}
rows, jobs, work = {}, [], []
for e in events:
    for ref in [r for r in rows if merged.get(r, 0) <= e["t"]]:
        rows.pop(ref)
    others = []
    for r, row in rows.items():
        if r == e["ref"]:
            continue
        n = shared(e, row)
        if n:
            others.append({"ref": r, "head": row["head"], "shared": n})
            work.append((e["base"], e["head"], row["head"]))
    jobs.append({"i": e["i"], "ref": e["ref"], "others": others})
    rows[e["ref"]] = e
with ThreadPoolExecutor(a.workers) as ex:
    res = list(ex.map(lambda w: truth(*w), work))
k = 0
for j in jobs:
    for o in j["others"]:
        o["truth"] = res[k]
        k += 1
json.dump({"jobs": jobs}, open(a.out, "w"))
from collections import Counter
print(json.dumps({"pushes": len(jobs), "pairs": len(work), "truth": Counter(res),
                  "pushesWithOverlap": sum(1 for j in jobs if j["others"]),
                  "over8": sum(1 for j in jobs if len(j["others"]) > 8)}))
