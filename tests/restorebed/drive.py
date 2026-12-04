#!/usr/bin/env python3
"""restorebed's calls (`run.sh`), through the driver's `/call` and `/raw` routes. One step per run:

  drive.py source <port> <genesis hex> <dir>
      On the source install: the `Release` group from its signed genesis (as tests/sourcebed's `release` step), then
      `tokens:7`, `ids` and `names:<repo's shard>` under the genesis's record, each led from site 0 and given writes:
      two `RevokeJti` rows, two `IdsCmd` leases, and two `RepoOwner` rows, then the `RepoOwner` rows of the two vault
      repositories on the same shard (`REPOS`), and `tokens:0`'s verifying keys 1 and 2. Then the cutoff, and after it
      one more row on each: a `RevokeJti` (revocation-class), a lease, an owner change, and key 3. Finding 3's account
      (`USER`) has its `Account` and `Placement` rows on that `Names` shard, a PAT and two SSH keys on `tokens:7`, and
      its `identity:<USER>` chain listing all three; after the cutoff its `late` key is removed on `tokens:7`, then
      from the `Identity` list. Each chain's committed rows, read from a follower's `/log_rows`, go into <dir>/vault as the vault Worker stores
      them (`entries/<chain>/<from>-<to>`, framed, and an empty `state/vault`), and the cutoff, every row's SHA-256, the
      repositories and the time their rows are written into <dir>/source.json; `run.sh` writes those rows and packs
      (`workers/vault/examples/restorebed.rs`).
  drive.py gated <port> <dir> <report>
      After `restore apply --no-open` (step 5): every chain answered 200 at its index with its re-apply commands
      committed and writes still closed, and a client write on each chain's leader is refused `gated`, a held one's
      `held`. Exits 1 on any failure.
  drive.py check <port> <dir> <report>
      On the destination after `graftyard restore apply`: each chain leads, its first rows are the source's byte for
      byte up to the plan's index and none past the cutoff, the folds are the source's, and a new write commits on
      each. The edge refuses a manifest that is not hex and rows that are not the manifest's. Each pack the vault held is
      in every site bucket with its SHA-256 and a `Committed` marker naming its chain and row; the missing one is in
      none; the repository that names it answers writes `held` and is the report's only held chain, and the other
      repository takes a write. Step 4: the `jti` revoked after the cutoff is revoked again; `tokens:0` holds keys 1
      and 2 retired at the cutoff and the new key apply wrote, not the source's key 3; the late SSH key is gone from
      `tokens:7` and from `GET /user/keys` under the PAT, which lists the kept one; and the edge refuses re-apply
      commands that are not the manifest's. Step 5: every chain but the held one answered `opened`, takes the write
      after its restore, and refuses a gated write no longer; a rerun's re-apply commands joined their first rows (the
      index after them is the one `gated` saw). Exits 1 on any failure.
"""
import base64
import hashlib
import json
import os
import sys
import time
import urllib.error
import urllib.request
import zlib

A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
OPERATOR = {"account": None, "key": None}
REPO, OWNER, OWNER2 = 900123, 4242, 4343
# Two repositories on REPO's `Names` shard, restored from the vault with their packs: the second names a pack the vault
# lacks (`workers/vault/examples/restorebed.rs`).
REPOS = [900446, 900891]
CHAINS = ["tokens:7", "ids", "tokens:0"]
# What the source wrote that step 4 checks: each verifying key by kid, and the `jti` revoked after the cutoff.
KEYS, LATE = {}, {}


def names_chain(repo):
    h = hashlib.sha256(b"graftyard/names/repo/" + repo.to_bytes(8, "big", signed=True)).digest()
    return f"names:{int.from_bytes(h[:4], 'big') % 1024}"


CHAINS.append(names_chain(REPO))


def account_shard(a):
    h = hashlib.sha256(b"graftyard/names/account/" + a.to_bytes(8, "big", signed=True)).digest()
    return int.from_bytes(h[:4], "big") % 1024


def token_shard(digest):
    return int.from_bytes(digest[:4], "big") % 3072


# Finding 3's account (`crates/identity/src/identity.rs`): its `Account` and `Placement` rows on REPO's `Names` shard,
# its PAT and both SSH keys on `tokens:7`, so `identity:<USER>` is the one chain this case adds. The `late` key is
# removed after the cutoff, on `tokens:7` and then from the `Identity` list `GET /user/keys` reads.
USER = next(a for a in range(7310001, 7330001) if f"names:{account_shard(a)}" == CHAINS[-1])
IDENTITY = f"identity:{USER}"
CHAINS.append(IDENTITY)


def pat_on(shard):
    """A `ghp_` PAT whose hash lands on `shard`, and the hash (`OpaqueToken`, as tests/m7/wp7/seed.mjs makes one)."""
    a = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
    while True:
        secret = "".join(a[b % 62] for b in os.urandom(30))
        h = hashlib.sha256(b"graftyard/token/" + secret.encode()).digest()
        if token_shard(h) != shard:
            continue
        v, tail = zlib.crc32(secret.encode()), ""
        for _ in range(6):
            v, r = divmod(v, 62)
            tail = a[r] + tail
        return f"ghp_{secret}{tail}", list(h)


def ssh_key_on(shard):
    """An `ssh-ed25519` key text whose fingerprint's `fingerprint_shard` is `shard`, and the fingerprint."""
    while True:
        blob = b"\x00\x00\x00\x0bssh-ed25519\x00\x00\x00\x20" + os.urandom(32)
        fp = hashlib.sha256(blob).digest()
        if token_shard(hashlib.sha256(b"graftyard/fingerprint/" + fp).digest()) == shard:
            return "ssh-ed25519 " + base64.b64encode(blob).decode(), list(fp)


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
    if chain == "tokens:0":
        kid = len(KEYS) + 1
        KEYS[kid] = list(os.urandom(32))
        return [{"cred": OPERATOR, "op": {"PutVerifyingKey": {"kid": kid, "key": KEYS[kid], "retired": None}}}]
    if chain.startswith("tokens:"):
        jti = jti_on(7)
        if not after_cutoff:
            return [{"cred": OPERATOR, "op": {"RevokeJti": {"jti": jti, "exp": exp}}}]
        LATE["jti"] = jti
        # Finding 3: the late SSH key's row goes first, then (on `IDENTITY`, a later chain) its listing.
        return [{"cred": OPERATOR, "op": {"RevokeJti": {"jti": jti, "exp": exp}}},
                {"cred": OPERATOR, "op": {"RemoveSshKey": {"fingerprint": SSH["late"][1]}}}]
    if chain == "ids":
        return [{"to": "repo:5"}]
    if chain == IDENTITY:
        if after_cutoff:
            return [{"cred": OPERATOR, "op": {"RemoveCredential": {"credential": {"SshKey": SSH["late"][1]}}}}]
        return [{"cred": OPERATOR, "op": {"CountsCursor": {"through": int(time.time() * 1000)}}}]
    # After the cutoff the repository changes owner on the same shard: the restore must read the first owner.
    return [{"cred": OPERATOR, "op": {"RepoOwner": {"repo": REPO, "owner": OWNER2 if after_cutoff else OWNER}}}]


PAT = pat_on(7)
SSH = {n: ssh_key_on(7) for n in ("keep", "late")}


def setup(chain, rec):
    """Finding 3's rows before each chain's own: `USER`'s PAT and SSH keys on `tokens:7`, its `Account` and `Placement`
    on its `Names` shard (`rec`, the system record, so its `Identity` members join under it), and on `IDENTITY` the
    account, the PAT, and both keys listed with their text, as `POST /user/keys` commits them."""
    op = lambda o: {"cred": OPERATOR, "op": o}
    if chain == "tokens:7":
        return [op({"Store": {"hash": PAT[1], "kind": "Pat", "account": USER, "scopes": 1, "expires": None}})] + [
            op({"AddSshKey": {"fingerprint": k[1], "account": USER, "repo": None}}) for k in SSH.values()]
    if chain == CHAINS[-2]:
        return [op({"PutAccount": {"id": USER, "suspended": False, "sessions_not_before": 0}}),
                op({"InitPlacement": {"owner": USER, "record": rec}})]
    if chain == IDENTITY:
        return [op({"Create": {"login": "restorebed", "kind": "User", "created": int(time.time() * 1000)}}),
                op({"AddCredential": {"credential": {"Token": {"hash": PAT[1], "kind": "Pat"}}, "title": "bed"}})] + [
            op({"AddKey": {"fingerprint": k[1], "key": k[0], "title": n}}) for n, k in SSH.items()]
    return []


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
        for c in setup(chain, rec):
            bed.commit(chain, 0, c)
        for _ in range(2):
            for c in cmds(chain):
                bed.commit(chain, 0, c)
        if chain.startswith("names:"):
            for r in REPOS:
                bed.commit(chain, 0, {"cred": OPERATOR, "op": {"RepoOwner": {"repo": r, "owner": OWNER}}})
    time.sleep(3)  # the followers apply the last commit on the leader's next heartbeat
    repos_at = int(time.time() * 1000)
    cutoff = repos_at + 1
    time.sleep(0.05)
    for chain in CHAINS:
        for c in cmds(chain, after_cutoff=True):
            bed.commit(chain, 0, c)
    time.sleep(3)
    src = {"cutoff": cutoff, "chains": {}, "repos": REPOS, "repos_at": repos_at, "keys": KEYS, "late_jti": LATE["jti"],
           "pat": PAT[0], "ssh": {n: k[0] for n, k in SSH.items()}}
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
    # tokens:0's write after the restore puts the next kid above the source's three (the restore's own is 3).
    KEYS.update({int(k): v for k, v in src["keys"].items()})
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
    repos(bed, out, plan, rep, judge)
    reapplied(bed, src, rep, judge)
    opened(bed, out, rep, judge)
    # The edge's own checks, before any member stores: a manifest that is not the customer's, rows not the manifest's,
    # re-apply commands not the manifest's.
    url = f"{bed.base}/api/graftyard/v1/release/restore"
    post = lambda body: post_status(url, body)
    chain = CHAINS[0]
    rows = bed.rows(chain, bed.leader(chain) == 0 and 1 or 0)[:plan["chains"][chain]["index"]]
    hexrows = [r.hex() for r in rows]
    again = rep["reapply"][chain]
    body = {"chain": chain, "manifest": rep["manifest"], "rows": hexrows, "reapply": again}
    judge(post({**body, "manifest": "00" * 100}) == 422, "a manifest the key did not sign: 422")
    judge(post({**body, "rows": hexrows[:-1]}) == 422, "rows short of the manifest's index: 422")
    # `restore-pages`: under a manifest that pages the chain, a page that does not end at a row it signed, one with no
    # head, and one past the chain's index are refused before any voter sees them.
    if rep["pages"].get(chain):
        ends = rep["pages"][chain]
        head = [hexrows[i - 1] for i in ([1] if ends["config"] == 1 else [1, ends["config"]])]
        paged = {**body, "head": head}
        loose = next(i for i in range(2, len(hexrows)) if i not in ends["ends"])
        judge(post({**paged, "from": loose, "rows": hexrows[loose - 1:loose]}) == 422,
              f"a page ending at row {loose}, which the manifest did not sign as a page end: 422")
        judge(post({**body, "from": 2, "rows": hexrows[1:]}) == 422, "a page with no head: 422")
        judge(post({**paged, "from": len(hexrows) + 2, "rows": hexrows[-1:]}) == 422,
              "a page claimed past the chain's index: 422")
    pages(plan, rep, judge)
    judge(post({**body, "reapply": again[:-1]}) == 422, "re-apply commands short of the manifest's: 422")
    judge(post({**body, "reapply": again + again}) == 422, "a re-apply command the manifest did not sign: 422")
    sys.exit(0 if ok else 1)


def pages(plan, rep, judge):
    """`restore-pages`: the chains over the page size went in pages whose ends the manifest signed, and the rerun after
    `--no-open` sent each only its first page and its last, the voters holding the rest."""
    size = int(os.environ.get("PAGE_BYTES", "300"))
    for chain, a in rep.items():
        if not isinstance(a, dict) or "status" not in a:
            continue
        want, n = rep["pages"].get(chain), a["answer"].get("pages")
        if want is None:
            judge(n is None, f"{chain}: posted whole")
        else:
            judge(n == 2, f"{chain}: {len(want['ends']) + 1} pages; the rerun sent the first and the last ({n} calls)")
    judge(len(rep["pages"]) >= 5, f"{len(rep['pages'])} chains went in pages of at most {size} row bytes")


def repos(bed, out, plan, rep, judge):
    """Step 3: the packs in the site buckets, and the repository whose pack is missing held read-only."""
    want = json.load(open(f"{out}/repos.json"))["chains"]
    held = rep["packs"]["held"]
    judge(sorted(held) == sorted(c for c, w in want.items() if w["held"]), f"the report holds {sorted(held)}")
    judge(rep["packs"]["copied"] == sum(p["inVault"] for w in want.values() for p in w["packs"]),
          f"{rep['packs']['copied']} packs copied")
    for chain, w in want.items():
        a = rep[chain]
        judge(a["status"] == 200 and a["answer"]["index"] == w["index"] == plan["chains"][chain]["index"],
              f"{chain}: restore answered 200 at index {w['index']} ({a['status']})")
        judge(a["answer"].get("held") == w["held"], f"{chain}: the edge answers held {a['answer'].get('held')}")
        for p in w["packs"]:
            for site in (0, 1, 2):
                pack = {o["key"]: o for o in bucket(bed, site, p["pack"])}.get(p["pack"])
                marker = {o["key"]: o for o in bucket(bed, site, p["marker"])}.get(p["marker"])
                if not p["inVault"]:
                    judge(pack is None and marker is None, f"{chain}: missing {p['pack']} is not in site {site}")
                    continue
                judge(pack is not None and pack["size"] == p["bytes"] and pack["sha256"] == p["sha256"],
                      f"{chain}: {p['pack']} in site {site} with its SHA-256 ({pack and pack['sha256'][:12]})")
                m = (marker or {}).get("meta", {})
                judge(m == {"chain": chain, "index": str(p["index"]), "checksum": p["sha256"], "bytes": str(p["bytes"])},
                      f"{chain}: site {site}'s Committed marker names {chain} at row {p['index']} ({m})")
        lead = bed.leader(chain)
        if lead is None:
            bed.call(0, f"{chain}#1#f0", "/campaign", {})
            lead = bed.leader(chain)
        judge(lead is not None, f"{chain}: a restored voter leads (site {lead})")
        if lead is None:
            continue
        follower = next(s for s in (0, 1, 2) if s != lead)
        rows = [hashlib.sha256(r).hexdigest() for r in bed.rows(chain, follower)]
        judge(rows[:w["index"]] == w["rows"], f"{chain}: rows 1 to {w['index']} are the vault's, byte for byte")
        cmd = {"consumerCursor": {"consumer": "Notify", "through": w["index"], "request": rid()}}
        r = bed.call(lead, f"{chain}#1#f{lead}", "/commit", {"rid": cmd["consumerCursor"]["request"], "cmd": cmd})
        body = r["body"] if isinstance(r["body"], dict) else {}
        if "admitted" in body:
            o = bed.call(lead, f"{chain}#1#f{lead}", "/outcome", {"ticket": body["admitted"], "wait_ms": 10_000})
            body = o["body"] if isinstance(o["body"], dict) else {}
        if w["held"]:
            judge("held" in (body.get("error") or {}), f"{chain}: a write is refused held ({r['status']} {body.get('error')})")
        else:
            judge("ok" in (body.get("done") or {}), f"{chain}: a write after the restore commits ({body.get('done') or body})")
        st = bed.call(lead, f"{chain}#1#f{lead}", "/status")["body"]
        judge(st.get("commit", 0) >= w["index"], f"{chain}: the leader serves at commit {st.get('commit')}")


def lead_of(bed, chain):
    lead = bed.leader(chain)
    if lead is None:
        bed.call(0, f"{chain}#1#f0", "/campaign", {})
        lead = bed.leader(chain)
    return lead


def write(bed, chain, lead, through):
    """A client write on the chain's leader: a `Notify` consumer cursor, as `repos` sends."""
    if chain == "ids":
        cmd = {"to": "repo:6"}
        r = bed.call(lead, f"{chain}#1#f{lead}", "/commit", {"rid": rid(), "cmd": cmd})
    elif chain.startswith("tokens:") or chain.startswith("names:") or chain == IDENTITY:
        r = bed.call(lead, f"{chain}#1#f{lead}", "/commit", {"rid": rid(), "cmd": cmds(chain)[0]})
    else:
        cmd = {"consumerCursor": {"consumer": "Notify", "through": through, "request": rid()}}
        r = bed.call(lead, f"{chain}#1#f{lead}", "/commit", {"rid": cmd["consumerCursor"]["request"], "cmd": cmd})
    return r["body"] if isinstance(r["body"], dict) else {}


def gated(bed, out, report):
    """Step 5 before the open statement: every chain at its index, every write refused."""
    src = json.load(open(f"{out}/source.json"))
    KEYS.update({int(k): v for k, v in src["keys"].items()})
    rep = json.load(open(report))
    ok = True

    def judge(cond, what):
        nonlocal ok
        print(("ok   " if cond else "FAIL ") + what)
        ok &= bool(cond)

    judge("open" not in rep, "no open statement was signed")
    indexes = {}
    for chain, a in rep.items():
        if not isinstance(a, dict) or "status" not in a:
            continue
        judge(a["status"] == 200 and a["answer"].get("opened") is None,
              f"{chain}: at its index {a['answer'].get('index')}, writes not opened ({a['status']})")
        lead = lead_of(bed, chain)
        if lead is None:
            judge(False, f"{chain}: no leader")
            continue
        indexes[chain] = bed.call(lead, f"{chain}#1#f{lead}", "/status")["body"].get("commit")
        e = write(bed, chain, lead, a["answer"]["index"]).get("error") or {}
        want = "held" if a["answer"].get("held") else "gated"
        judge(want in e, f"{chain}: a client write is refused {want} ({e})")
    json.dump(indexes, open(f"{out}/gated.json", "w"))
    sys.exit(0 if ok else 1)


def opened(bed, out, rep, judge):
    """Step 5 after the open statement: every chain but the held one opened, and a rerun committed no command twice."""
    judge(isinstance(rep.get("open"), str), "apply signed the open statement once every chain was at its index")
    at_gate = json.load(open(f"{out}/gated.json"))
    for chain, a in rep.items():
        if not isinstance(a, dict) or "status" not in a:
            continue
        want = False if a["answer"].get("held") else True
        judge(a["answer"].get("opened") == want, f"{chain}: opened {a['answer'].get('opened')}")
        if chain in at_gate and rep["reapply"].get(chain):
            done = a["answer"].get("reapplied") or []
            # The second run's commands joined their rows from the first: none committed past what `gated` saw.
            judge(all("ok" in d and d["ok"]["index"] <= at_gate[chain] for d in done),
                  f"{chain}: the rerun's {len(done)} re-apply commands joined their first rows (at or below "
                  f"{at_gate[chain]})")


def reapplied(bed, src, rep, judge):
    """Step 4: the revocation after the cutoff is back, and `tokens:0` signs with the new key alone."""
    cutoff = src["cutoff"]
    for chain in ("tokens:7", "tokens:0", IDENTITY):
        done = rep[chain]["answer"].get("reapplied") or []
        judge(len(done) == len(rep["reapply"].get(chain, [])) > 0 and all("ok" in d for d in done),
              f"{chain}: the edge committed its {len(done)} re-apply commands ({[list(d)[0] for d in done]})")
    lead = bed.leader("tokens:7")
    row = bed.read("tokens:7", lead, {"jti": src["late_jti"]})["value"]["jti"]
    judge(row is not None, f"tokens:7: the jti revoked after the cutoff is revoked again ({row})")
    mk = rep["mintKey"]
    judge(mk is not None and mk["kid"] == 3, f"the new signing key takes kid 3, above the restored 1 and 2 ({mk})")
    lead = bed.leader("tokens:0")
    for kid in (1, 2):
        r = bed.read("tokens:0", lead, {"verifyingKey": kid})["value"]["verifyingKey"] or {}
        judge(r.get("key") == src["keys"][str(kid)] and r.get("retired") == cutoff,
              f"tokens:0: kid {kid} is the source's key, retired at the cutoff ({r.get('retired')})")
    r = bed.read("tokens:0", lead, {"verifyingKey": 3})["value"]["verifyingKey"] or {}
    new = bytes(r.get("key") or []).hex()
    judge(mk is not None and new == mk["public"] and r.get("retired") is None and r.get("key") != src["keys"]["3"],
          f"tokens:0: kid 3 is the key apply drew, live, not the source's kid 3 from after the cutoff")
    # Finding 3: the SSH key removed after the cutoff is gone from `GET /user/keys` too, not only from `tokens:7`.
    lead = bed.leader("tokens:7")
    for name, k in src["ssh"].items():
        fp = hashlib.sha256(base64.b64decode(k.split()[1])).hexdigest()
        row = bed.read("tokens:7", lead, {"sshKey": fp})
        judge((row.get("value", {}).get("sshKey") is None) == (name == "late"),
              f"tokens:7: the {name} SSH key's row is {'gone' if name == 'late' else 'there'} ({row.get('value')})")
    status, keys = get_json(f"{bed.base}/api/v3/user/keys", src["pat"])
    listed = sorted(x.get("key") for x in keys) if status == 200 and isinstance(keys, list) else keys
    judge(listed == [src["ssh"]["keep"]],
          f"GET /user/keys lists the kept key and not the one removed after the cutoff ({status}, "
          f"{[x[:24] for x in listed] if isinstance(listed, list) else listed})")


def bucket(bed, site, prefix):
    q = urllib.parse.urlencode({"site": site, "prefix": prefix})
    return json.load(urllib.request.urlopen(f"{bed.base}/bucket?{q}", timeout=60))


def get_json(url, pat):
    req = urllib.request.Request(url, headers={"authorization": f"token {pat}", "accept": "application/vnd.github+json",
                                               "user-agent": "graftyard-restorebed"})
    try:
        r = urllib.request.urlopen(req, timeout=120)
        return r.status, json.load(r)
    except urllib.error.HTTPError as e:
        return e.code, e.read()[:300].decode(errors="replace")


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
    elif step == "gated":
        gated(bed, sys.argv[3], sys.argv[4])
    elif step == "check":
        check(bed, sys.argv[3], sys.argv[4])
    else:
        sys.exit(f"unknown step {step}")
