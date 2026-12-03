#!/usr/bin/env python3
"""restorebed's calls (`run.sh`), through the driver's `/call` and `/raw` routes. One step per run:

  drive.py source <port> <genesis hex> <dir>
      On the source install: the `Release` group from its signed genesis (as tests/sourcebed's `release` step), then
      `tokens:7`, `ids` and `names:<repo's shard>` under the genesis's record, each led from site 0 and given writes:
      two `RevokeJti` rows, two `IdsCmd` leases, and two `RepoOwner` rows. Then the cutoff, and one more `RevokeJti` after
      it. Each chain's committed rows, read from a follower's `/log_rows`, go into <dir>/vault as the vault Worker stores
      them (`entries/<chain>/<from>-<to>`, framed, and an empty `state/vault`), and the cutoff and every row's SHA-256
      into <dir>/source.json.
  drive.py check <port> <dir> <report>
      On the destination after `graftyard restore apply`: each chain leads, its first rows are the source's byte for
      byte up to the plan's index and none past the cutoff, the folds are the source's, and a new write commits on
      each. The edge refuses a manifest that is not hex and rows that are not the manifest's. Exits 1 on any failure.
"""
import hashlib
import json
import os
import sys
import time
import urllib.error
import urllib.request

A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
OPERATOR = {"account": None, "key": None}
REPO, OWNER, OWNER2 = 900123, 4242, 4343
CHAINS = ["tokens:7", "ids"]


def names_chain(repo):
    h = hashlib.sha256(b"graftyard/names/repo/" + repo.to_bytes(8, "big", signed=True)).digest()
    return f"names:{int.from_bytes(h[:4], 'big') % 1024}"


CHAINS.append(names_chain(REPO))


def ulid(v):
    return "".join(A[(v >> (5 * i)) & 31] for i in range(25, -1, -1))


def rid():
    return ulid(int(time.time() * 1000) << 80 | int.from_bytes(os.urandom(10), "big"))


def jti_on(shard):
    """A jti whose `jti_shard` is `shard` (`crates/identity/src/tokens.rs`)."""
    while True:
        v = int(time.time() * 1000) << 80 | int.from_bytes(os.urandom(10), "big")
        h = hashlib.sha256(b"graftyard/jti/" + v.to_bytes(16, "big")).digest()
        if int.from_bytes(h[:4], "big") % 3072 == shard:
            return ulid(v)


class Bed:
    def __init__(self, port):
        self.base = f"http://127.0.0.1:{port}"

    def call(self, site, name, path, body=None):
        req = urllib.request.Request(f"{self.base}/call", method="POST",
                                     data=json.dumps({"site": site, "name": name, "path": path, "body": body}).encode())
        return json.load(urllib.request.urlopen(req, timeout=120))

    def rows(self, chain, site):
        """The committed rows a follower answers from `/log_rows`, as stored."""
        q = urllib.parse.urlencode({"site": site, "name": f"{chain}#1#f{site}", "path": "/log_rows?from=1"})
        r = json.load(urllib.request.urlopen(f"{self.base}/raw?{q}", timeout=60))
        b = bytes.fromhex(r["hex"])
        frames = []
        while b:
            n = int.from_bytes(b[:4], "big")
            body, sum_ = b[4:4 + n], b[4 + n:4 + n + 32]
            assert hashlib.sha256(body).digest() == sum_, "a frame fails its digest"
            frames.append(body)
            b = b[4 + n + 32:]
        head = json.loads(frames[0])
        assert head["first"] == 1, head
        return frames[1:]

    def role(self, chain, site):
        return self.call(site, f"{chain}#1#f{site}", "/status")["body"].get("role")

    def leader(self, chain):
        for s in (0, 1, 2):
            if self.role(chain, s) == "leader":
                return s
        return None

    def commit(self, chain, site, cmd):
        r = self.call(site, f"{chain}#1#f{site}", "/commit", {"rid": rid(), "cmd": cmd})
        done = r["body"].get("done") or r["body"] if isinstance(r["body"], dict) else {}
        if r["status"] != 200 or "ok" not in done:
            sys.exit(f"{chain}: the commit did not commit: {r}")
        return done["ok"]

    def read(self, chain, site, q):
        return self.call(site, f"{chain}#1#f{site}", "/read", {"q": q})["body"]


def cmds(chain, after_cutoff=False):
    exp = int(time.time() * 1000) + 10 * 86_400_000
    if chain.startswith("tokens:"):
        return [{"cred": OPERATOR, "op": {"RevokeJti": {"jti": jti_on(7), "exp": exp}}}]
    if chain == "ids":
        return [{"to": "repo:5"}]
    # After the cutoff the repository changes owner on the same shard: the restore must read the first owner.
    return [{"cred": OPERATOR, "op": {"RepoOwner": {"repo": REPO, "owner": OWNER2 if after_cutoff else OWNER}}}]


def source(bed, ghex, out):
    zero = {"name": "Tri", "sites": [0, 1, 2], "home": 0, "generation": 1, "moving_from": None, "at": 0}
    me = lambda chain, s: {"site": s, "kind": "full", "slot": s, "generation": 1, "do_name": f"{chain}#1#f{s}"}
    join = lambda chain, s, rec, **x: bed.call(s, f"{chain}#1#f{s}", "/join",
                                               {"chain": chain, "me": me(chain, s), "record": rec, **x})
    r = join("release", 0, zero, genesis=ghex)
    rel = (r["body"].get("refused") or {}).get("notTheGenesisRecord") if isinstance(r["body"], dict) else None
    if rel is None:
        sys.exit(f"no genesis record from the Release member's refusal: {r}")
    for s in (0, 1, 2):
        if join("release", s, rel, genesis=ghex)["status"] != 200:
            sys.exit(f"release member {s} did not join")
    campaign(bed, "release")
    r = bed.call(0, "release#1#f0", "/commit", {"rid": rid(), "cmd": ghex})
    if r["status"] != 200 or "ok" not in (r["body"].get("done") or r["body"]):
        sys.exit(f"the genesis did not commit: {r}")
    r = join("tokens:9", 0, zero)
    rec = (r["body"].get("refused") or {}).get("notTheSourcesRecord") if isinstance(r["body"], dict) else None
    if rec is None:
        sys.exit(f"no system record from tokens:9's refusal: {r}")
    for chain in CHAINS:
        for s in (0, 1, 2):
            r = join(chain, s, rec)
            if r["status"] != 200:
                sys.exit(f"{chain} site {s} did not join: {r}")
        campaign(bed, chain)
        for _ in range(2):
            for c in cmds(chain):
                bed.commit(chain, 0, c)
    time.sleep(3)  # the followers apply the last commit on the leader's next heartbeat
    cutoff = int(time.time() * 1000)
    time.sleep(0.05)
    for chain in CHAINS:
        for c in cmds(chain, after_cutoff=True):
            bed.commit(chain, 0, c)
    time.sleep(3)
    src = {"cutoff": cutoff, "chains": {}}
    for chain in CHAINS:
        rows = bed.rows(chain, 1)
        src["chains"][chain] = [hashlib.sha256(r).hexdigest() for r in rows]
        page = b"".join(len(r).to_bytes(4, "big") + r + hashlib.sha256(r).digest() for r in rows)
        key = f"{out}/vault/entries/{chain}/{1:020}-{len(rows):020}"
        os.makedirs(os.path.dirname(key), exist_ok=True)
        open(key, "wb").write(page)
        src["chains"][chain + "/fold"] = bed.read(chain, 0, {"repoOwner": REPO} if chain.startswith("names:") else {})
        print(f"source {chain}: {len(rows)} rows")
    os.makedirs(f"{out}/vault/state", exist_ok=True)
    json.dump({"feed": {"last": None, "cursors": {}}, "backfill": {}, "copies": [], "gc": {}, "deleted": {},
               "missed": 0, "undecoded": 0}, open(f"{out}/vault/state/vault", "w"))
    json.dump(src, open(f"{out}/source.json", "w"))


def campaign(bed, chain):
    for _ in range(50):
        bed.call(0, f"{chain}#1#f0", "/campaign", {})
        if bed.role(chain, 0) == "leader":
            return
        time.sleep(0.2)
    sys.exit(f"{chain}: site 0 never led")


def check(bed, out, report):
    src = json.load(open(f"{out}/source.json"))
    plan = json.load(open(f"{out}/plan.json"))
    rep = json.load(open(report))
    ok = True

    def judge(cond, what):
        nonlocal ok
        print(("ok   " if cond else "FAIL ") + what)
        ok &= bool(cond)

    for chain in CHAINS:
        index = plan["chains"][chain]["index"]
        judge(rep[chain]["status"] == 200 and rep[chain]["answer"]["index"] == index,
              f"{chain}: restore answered 200 at the plan's index {index} ({rep[chain]['status']})")
        judge(index < len(src["chains"][chain]), f"{chain}: the row after the cutoff is not restored "
                                                 f"({index} of {len(src['chains'][chain])})")
        # The restore's answer named its leader. An idle leader's object may since have been evicted and restored as a
        # follower (`no-boot-resume`); one `/campaign`, as a lookup's `suspect` sends, resumes it.
        lead = bed.leader(chain)
        if lead is None:
            bed.call(0, f"{chain}#1#f0", "/campaign", {})
            lead = bed.leader(chain)
        judge(lead is not None, f"{chain}: a restored voter leads (site {lead})")
        if lead is None:
            continue
        q = {"repoOwner": REPO} if chain.startswith("names:") else {}
        fold = bed.read(chain, lead, q)
        want = src["chains"][chain + "/fold"]
        if chain == "ids":
            # The source's fold read after its post-cutoff lease: one block fewer here.
            judge(fold["value"]["nextBlock"] == want["value"]["nextBlock"] - 1,
                  f"ids: next block {fold['value']['nextBlock']}, the source's at the cutoff")
        elif chain.startswith("names:"):
            judge(fold["value"]["repoOwner"] == OWNER, f"{chain}: the RepoOwner row reads {fold['value']['repoOwner']}, the owner at the cutoff")
        bed.commit(chain, lead, cmds(chain)[0])
        time.sleep(2)
        follower = next(s for s in (0, 1, 2) if s != lead)
        rows = bed.rows(chain, follower)
        sums = [hashlib.sha256(r).hexdigest() for r in rows]
        judge(sums[:index] == src["chains"][chain][:index], f"{chain}: rows 1 to {index} are the source's, byte for byte")
        judge(len(rows) > index, f"{chain}: a write after the restore committed (index {len(rows)})")
    # The edge's own checks, before any member stores: a manifest that is not the customer's, rows not the manifest's.
    url = f"{bed.base}/api/graftyard/v1/release/restore"
    post = lambda body: post_status(url, body)
    chain = CHAINS[0]
    rows = bed.rows(chain, bed.leader(chain) == 0 and 1 or 0)[:plan["chains"][chain]["index"]]
    hexrows = [r.hex() for r in rows]
    judge(post({"chain": chain, "manifest": "00" * 100, "rows": hexrows}) == 422, "a manifest the key did not sign: 422")
    judge(post({"chain": chain, "manifest": rep["manifest"], "rows": hexrows[:-1]}) == 422,
          "rows short of the manifest's index: 422")
    sys.exit(0 if ok else 1)


def post_status(url, body):
    req = urllib.request.Request(url, method="POST", data=json.dumps(body).encode(),
                                 headers={"content-type": "application/json", "user-agent": "graftyard-restorebed"})
    try:
        return urllib.request.urlopen(req, timeout=120).status
    except urllib.error.HTTPError as e:
        return e.code


if __name__ == "__main__":
    import urllib.parse  # noqa: F401
    step, port = sys.argv[1], sys.argv[2]
    bed = Bed(port)
    if step == "source":
        source(bed, sys.argv[3], sys.argv[4])
    elif step == "check":
        check(bed, sys.argv[3], sys.argv[4])
    else:
        sys.exit(f"unknown step {step}")
