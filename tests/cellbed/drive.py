#!/usr/bin/env python3
"""cellbed's driver (`run.sh`): seeds one owner per cell, pages each owner's labels through the front, and checks
which cell served every page. Prints one line per check; exits 1 on any failure.

    python3 tests/cellbed/drive.py <bed dir> <repository root>
"""
import base64
import hashlib
import json
import os
import re
import secrets
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.request
import zlib

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as ser

B, ROOT = sys.argv[1], sys.argv[2]
bed = json.load(open(f"{B}/bed.json"))
seeds = {int(k): bytes.fromhex(v) for k, v in json.load(open(f"{B}/seeds.json")).items()}
PORT, HOST = bed["port"], bed["host"]
FRONT = f"http://127.0.0.1:{PORT}"
FRONT_SITE0 = f"http://127.0.0.1:{PORT + 1}"
CELL = {c["cell"]: c for c in bed["cells"]}
BED = {"x-bed-token": "cell-bed"}
OP = {"account": None, "key": None}
ok = True


def check(name, cond, detail=""):
    global ok
    print(("ok    " if cond else "FAIL  ") + name + (f": {detail}" if detail else ""))
    ok = ok and bool(cond)


RETRIES = []


def call(url, body=None, headers=None, method=None):
    """One request; a 503, which carries `retry-after`, is asked again up to 5 times a second apart, as octokit's
    retry plugin does, and each retry is counted in `RETRIES`."""
    for _ in range(5):
        r = call_once(url, body, headers, method)
        if r[0] != 503:
            return r
        RETRIES.append((url, str(r[1])[:120]))
        time.sleep(1)
    return r


def call_once(url, body=None, headers=None, method=None):
    data = None if body is None else json.dumps(body).encode()
    r = urllib.request.Request(url, data=data, headers={"user-agent": "cellbed/1", **(headers or {})},
                               method=method or ("GET" if data is None else "POST"))
    try:
        with urllib.request.urlopen(r, timeout=120) as x:
            text, status, h = x.read().decode(), x.status, dict(x.headers)
    except urllib.error.HTTPError as e:
        text, status, h = e.read().decode(), e.code, dict(e.headers)
    try:
        return status, json.loads(text), h
    except ValueError:
        return status, text, h


def shard(tag, body):
    return int.from_bytes(hashlib.sha256(tag + body).digest()[:4], "big") % 1024


account_shard = lambda a: shard(b"graftyard/names/account/", struct.pack(">q", a))
login_shard = lambda l: shard(b"graftyard/names/login/", l.lower().encode())
repo_shard = lambda r: shard(b"graftyard/names/repo/", struct.pack(">q", r))


def token():
    alpha = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
    secret = "".join(alpha[b % 62] for b in secrets.token_bytes(30))
    v = zlib.crc32(secret.encode()) & 0xFFFFFFFF
    tail = ""
    for _ in range(6):
        tail = alpha[v % 62] + tail
        v //= 62
    h = hashlib.sha256(b"graftyard/token/" + secret.encode()).digest()
    return f"ghp_{secret}{tail}", list(h), int.from_bytes(h[:4], "big") % 3072


def tri(sites):
    return {"name": "Tri", "sites": sites, "home": sites[0], "generation": 1, "moving_from": None, "at": 1}


def mk(base, chain, sites):
    s, v, _ = call(f"{base}/mk?chain={chain}&record={urllib.request.quote(json.dumps(tri(sites)))}")
    if not (s == 200 and isinstance(v, dict) and v.get("role") == "leader"):
        raise SystemExit(f"mk {chain} at {base}: {s} {v}")


def commit(base, chain, op, *allowed):
    s, v, _ = call(f"{base}/_bed/identity", {"chain": chain, "cmd": {"cred": OP, "op": op}}, BED)
    out = v.get("outcome", {}) if isinstance(v, dict) else {}
    if not out.get("ok") and not any(a in json.dumps(out) for a in allowed):
        raise SystemExit(f"{chain} {next(iter(op))} at {base}: {s} {str(v)[:400]}")
    return out


FRONT_SITES = [0, 1, 2]
owners = {
    1: {"id": 7000001, "login": "alice", "repo": "one", "sites": [8, 9, 10], "labels": [f"c1-{x}" for x in "abcde"]},
    2: {"id": 7000002, "login": "bob", "repo": "two", "sites": [16, 17, 18], "labels": [f"c2-{x}" for x in "abcde"]},
}

# The front's system groups, made on its own sites through front site 0's `/mk`.
chains = set()
for o in owners.values():
    o["token"], o["hash"], o["shard"] = token()
    chains |= {f"names:{account_shard(o['id'])}", f"names:{login_shard(o['login'])}", f"tokens:{o['shard']}"}
for c in sorted(chains):
    mk(FRONT_SITE0, c, FRONT_SITES)
for n, o in owners.items():
    cell = f"http://{CELL[n]['host']}"
    mk(cell, "ids", o["sites"])
    a = o["id"]
    commit(FRONT, f"names:{account_shard(a)}", {"PutAccount": {"id": a, "suspended": False, "sessions_not_before": 0}})
    commit(FRONT, f"names:{account_shard(a)}", {"InitPlacement": {"owner": a, "record": tri(o["sites"])}}, "RecordExists")
    commit(FRONT, f"names:{login_shard(o['login'])}", {"ClaimLogin": {"login": o["login"], "kind": "User", "account": a}})
    commit(FRONT, f"names:{account_shard(a)}", {"SetAccountLogin": {"account": a, "login": o["login"]}})
    commit(FRONT, f"tokens:{o['shard']}", {"Store": {"hash": o["hash"], "kind": "Pat", "account": a, "scopes": 1, "expires": None}})
    # The owner's `Authz` chain and its repository, through the cell's own edge: the record names the cell's sites.
    commit(cell, f"authz:{a}", {"Open": {"kind": "User", "enterprise": None}})
    made = commit(cell, f"authz:{a}", {"CreateRepo": {"name": o["repo"]}})
    repo = (((made.get("ok") or {}).get("out") or {}).get("Repo") or {}).get("repo")
    if not repo:
        raise SystemExit(f"CreateRepo in cell {n}: {made}")
    o["repo_id"] = repo
    mk(FRONT_SITE0, f"names:{repo_shard(repo)}", FRONT_SITES)
    commit(FRONT, f"names:{repo_shard(repo)}", {"RepoOwner": {"repo": repo, "owner": a}})
    print(f"seeded {o['login']}/{o['repo']} in cell {n}: repo {repo}, cell bits {repo >> 45}")
    check(f"cell {n}'s repository id carries its cell bits", repo >> 45 == n, str(repo))


def api(o, path, method="GET", body=None):
    h = {"authorization": f"token {o['token']}", "accept": "application/vnd.github+json"}
    return call(f"{FRONT}{path}", body, h, method)


def log_lines(n):
    return open(f"{B}/dev-cell{n}.log").read()


for n, o in owners.items():
    for name in o["labels"]:
        s, v, _ = api(o, f"/api/v3/repos/{o['login']}/{o['repo']}/labels", "POST", {"name": name, "color": "ededed"})
        if s != 201:
            raise SystemExit(f"label {name} in cell {n}: {s} {str(v)[:300]}")
    print(f"created {len(o['labels'])} labels on {o['login']}/{o['repo']} through the front")

# octokit.paginate: follow rel="next" until none, at per_page=2.
for n, o in owners.items():
    other = 3 - n
    before = {m: log_lines(m).count(f"/repositories/{o['repo_id']}/") for m in (1, 2)}
    url, pages, names, heads = f"/api/v3/repos/{o['login']}/{o['repo']}/labels?per_page=2", [], [], []
    while url:
        s, v, h = api(o, url)
        pages.append((url, s))
        heads.append({k.lower(): v_ for k, v_ in h.items()})
        if s != 200:
            break
        names += [x["name"] for x in v]
        nxt = re.search(r'<([^>]+)>; rel="next"', h.get("link") or h.get("Link") or "")
        url = None
        if nxt:
            m = re.match(r"https://[^/]+(/.*)", nxt.group(1))
            url = m.group(1) if m else None
    by_id = [u for u, _ in pages[1:]]
    used = [int(h.get("x-ratelimit-used", -1)) for h in heads]
    check(f"cell {n}: the front counts each routed page in one window", all(u > 0 for u in used)
          and all(b == a + 1 for a, b in zip(used, used[1:])), str(used))
    check(f"cell {n}: every page answered 200", all(s == 200 for _, s in pages), str(pages))
    check(f"cell {n}: pages after the first are /repositories/{{id}}",
          len(by_id) >= 2 and all(u.startswith(f"/api/v3/repositories/{o['repo_id']}/labels") for u in by_id), str(by_id))
    # A repository may start with default labels; every label of this cell's owner is there once, and none of the
    # other cell's.
    mine = [x for x in names if x.startswith("c")]
    check(f"cell {n}: the pages hold the owner's labels once each and none of the other's",
          sorted(mine) == sorted(o["labels"]) and len(names) == len(set(names)), str(names))
    after = {m: log_lines(m).count(f"/repositories/{o['repo_id']}/") for m in (1, 2)}
    check(f"cell {n} served each /repositories page and cell {other} none",
          after[n] - before[n] >= len(by_id) and after[other] == before[other], f"before {before}, after {after}")

# The caller's routes and an account route by login.
for n, o in owners.items():
    s, v, _ = api(o, "/api/v3/user")
    check(f"cell {n}: /user by the caller's token is the owner", s == 200 and isinstance(v, dict) and v.get("login") == o["login"],
          f"{s} {str(v)[:120]}")
    s, v, _ = api(o, f"/api/v3/users/{owners[3 - n]['login']}")
    check(f"cell {n}'s owner reads the other cell's user by login", s == 200 and v.get("login") == owners[3 - n]["login"],
          f"{s} {str(v)[:120]}")

# The content limits on the front ("`front-content`"): a new account's 20 a minute (`NEW_CONTENT_MINUTE`) count once
# across both cells. carol, created now, has her `Identity` chain in cell 1 and write access to alice's repository in
# cell 1 and bob's in cell 2; her 22 labels in one minute, alternating cells, answer 201 to the 20th and 429 from the
# 21st, with `Retry-After`. alice (two days old) writes 22 the same way and none is refused. Each cell's edge runs with
# rate limits off, so these 429s are the front's own: neither cell's log shows a refused label.
DAY = 86_400_000
carol = {"id": 7000003, "login": "carol", "sites": [8, 9, 10]}
carol["token"], carol["hash"], carol["shard"] = token()
for ch in sorted({f"names:{account_shard(carol['id'])}", f"names:{login_shard('carol')}", f"tokens:{carol['shard']}"}
                 - chains):
    mk(FRONT_SITE0, ch, FRONT_SITES)
a = carol["id"]
commit(FRONT, f"names:{account_shard(a)}", {"PutAccount": {"id": a, "suspended": False, "sessions_not_before": 0}})
commit(FRONT, f"names:{account_shard(a)}", {"InitPlacement": {"owner": a, "record": tri(carol["sites"])}}, "RecordExists")
commit(FRONT, f"names:{login_shard('carol')}", {"ClaimLogin": {"login": "carol", "kind": "User", "account": a}})
commit(FRONT, f"names:{account_shard(a)}", {"SetAccountLogin": {"account": a, "login": "carol"}})
commit(FRONT, f"tokens:{carol['shard']}", {"Store": {"hash": carol["hash"], "kind": "Pat", "account": a, "scopes": 1,
                                                    "expires": None}})
now_ms = int(time.time() * 1000)
for who, created in ((carol, now_ms), (owners[1], now_ms - 2 * DAY)):
    commit(f"http://{CELL[1]['host']}", f"identity:{who['id']}",
           {"Create": {"login": who["login"], "kind": "User", "created": created}}, "AlreadyCreated")
for n, o in owners.items():
    commit(f"http://{CELL[n]['host']}", f"authz:{o['id']}",
           {"SetGrant": {"repo": o["repo_id"], "user": a, "permission": "Write"}})
commit(f"http://{CELL[2]['host']}", f"authz:{owners[2]['id']}",
       {"SetGrant": {"repo": owners[2]["repo_id"], "user": owners[1]["id"], "permission": "Write"}})


def fresh_window(who):
    """Waits for the caller's content-minute window to begin (`graftyard_wire::rate::window_start`, by the counter's
    name), so a burst runs in one window."""
    name = f"rate:user:{who['id']}".encode()
    off = int.from_bytes(hashlib.sha256(name).digest()[:8], "big") % 60
    now = time.time()
    time.sleep((off - now) % 60 + 0.5)


def burst(who, tag):
    """22 label creates in one content minute, alternating the two cells' repositories, each its own name."""
    fresh_window(who)
    out = []
    for k in range(22):
        o = owners[1 + k % 2]
        s, v, h = api(who, f"/api/v3/repos/{o['login']}/{o['repo']}/labels", "POST",
                      {"name": f"{tag}-{k}-{secrets.token_hex(3)}", "color": "ededed"})
        out.append((1 + k % 2, s, {x.lower(): y for x, y in h.items()}))
    return out


refused_before = {m: log_lines(m).count("labels 429") for m in (1, 2)}
got = burst(carol, "carol")
codes = [s for _, s, _ in got]
print(f"carol's 22 labels across both cells: {codes}")
check("a new account's labels across two cells: 201 to the 20th, 429 from the 21st",
      codes == [201] * 20 + [429, 429], str(codes))
check("both cells took carol's labels before the limit", {n for n, s, _ in got[:20] if s == 201} == {1, 2})
check("the 429 carries retry-after", all(int(h.get("retry-after", 0)) > 0 for _, s, h in got if s == 429),
      str([h.get("retry-after") for _, s, h in got if s == 429]))
check("no cell refused a label itself: every 429 is the front's",
      all(log_lines(m).count("labels 429") == refused_before[m] for m in (1, 2)),
      str({m: log_lines(m).count("labels 429") for m in (1, 2)}))
got = burst(owners[1], "alice")
codes = [s for _, s, _ in got]
check("a two-day-old account's 22 labels across two cells all answer 201", codes == [201] * 22, str(codes))

# The front serves its own routes: `/meta` reaches no cell.
c1, c2 = log_lines(1).count("/api/v3/meta"), log_lines(2).count("/api/v3/meta")
s, v, _ = call(f"{FRONT}/api/v3/meta")
check("the front serves /meta itself", s == 200 and log_lines(1).count("/api/v3/meta") == c1
      and log_lines(2).count("/api/v3/meta") == c2, str(s))
# An unknown owner and a repository id of no known cell answer from the front, not a cell.
s, _, _ = call(f"{FRONT}/api/v3/repos/nobody/x")
check("an unknown owner is the front's 404", s == 404, str(s))


# A cell's edge takes only the front's signed call: signed here, as an independent check of the message
# (`crates/release/src/ring.rs`, `cell_message`).
def signed(seed, n, path, client="192.0.2.1", authority=HOST, sign_host=None, sign_client=None, at=None):
    host = CELL[n]["host"]
    sk = Ed25519PrivateKey.from_private_bytes(seed)
    key = sk.public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
    at = at if at is not None else int(time.time() * 1000)
    parts = [key, (sign_host or host).encode(), at.to_bytes(8, "big"), b"GET", authority.encode(), path.encode(),
             (sign_client if sign_client is not None else client).encode()]
    msg = b"graftyard/cell/request/v1" + b"".join(len(p).to_bytes(4, "big") + p for p in parts)
    h = {"x-graftyard-ring-key": key.hex(), "x-graftyard-ring-at": str(at),
         "x-graftyard-ring-sig": base64.urlsafe_b64encode(sk.sign(msg)).rstrip(b"=").decode(),
         "x-graftyard-cell-authority": authority, "x-graftyard-cell-client": client,
         "authorization": f"token {owners[n]['token']}"}
    return call(f"http://{host}{path}", None, h)


o = owners[1]
path = f"/api/v3/repositories/{o['repo_id']}/labels?per_page=100"
s, v, _ = signed(seeds[0], 1, path)
check("a call signed with the front's key is served as the client's", s == 200 and len(v) >= 5, f"{s} {str(v)[:80]}")
s, _, _ = signed(os.urandom(32), 1, path)
check("a key the cell does not list is refused", s == 401, str(s))
s, _, _ = signed(seeds[0], 1, path, sign_host=CELL[2]["host"])
check("a call signed for the other cell is refused", s == 401, str(s))
s, _, _ = signed(seeds[0], 1, path, client="198.51.100.9", sign_client="192.0.2.1")
check("a client address the front did not sign is refused", s == 401, str(s))
s, _, _ = signed(seeds[0], 1, path, at=int(time.time() * 1000) - 31_000)
check("a time outside the skew is refused", s == 401, str(s))
s, _, _ = signed(seeds[0], 1, path, authority="elsewhere.example")
check("a signed call for another host is refused", s == 401, str(s))
s, _, _ = call(f"http://{CELL[1]['host']}{path}", None, {"x-graftyard-cell-authority": HOST,
                                                          "authorization": f"token {o['token']}"})
check("cell headers with no signature are refused", s == 401, str(s))

# The cell's pointers (`design/DESIGN.md`, Shape, "Managed cells": the front reads each cell's `Release` pointers over
# the same signed call). Cell 1's `Release` group starts from its signed genesis, whose `Keys.ring` lists the front's
# keys; a customer-signed `Keys` names an executor key this run holds, which uploads release R (its edge version V);
# an `EdgeRoll` to R carries a pre-signed `EdgePointer` undo to R, and the undo commits, so the cell's `Pointers.edge`
# is V. Until the undo, the front's calls to cell 1 carry no override; within POINTER_TTL after it, every call carries
# `cell1-edge="V"`. Cell 2's entry names no anchor, so its calls never do.
CELL1 = f"http://{CELL[1]['host']}"
C1 = f"{B}/cell1"
GHEX = open(f"{C1}/genesis.signed", "rb").read().hex()
A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"


def ulid():
    v = int(time.time() * 1000) << 80 | int.from_bytes(os.urandom(10), "big")
    return "".join(A[(v >> (5 * i)) & 31] for i in range(25, -1, -1))


def member(path, body=None, slot=0):
    site = [8, 9, 10][slot]
    s_, v, _ = call(f"{CELL1}/call", {"site": site, "name": f"release#1#f{slot}", "path": path, "body": body})
    return v


def G(*args):
    r = subprocess.run([f"{ROOT}/target/debug/graftyard", "--config", f"{C1}/install.toml", *args],
                       capture_output=True, text=True)
    if r.returncode != 0:
        raise SystemExit(f"graftyard {args[0]}: {r.stderr or r.stdout}")
    return r.stdout


def commit_entry(spec, name, key, prev, *extra):
    json.dump(spec, open(f"{C1}/{name}.json", "w"))
    G("release", "entry", f"{C1}/{name}.json", "--out", f"{C1}/{name}.unsigned", *(["--prev", prev] if prev else []),
      *extra)
    out = G("sign", f"{C1}/{name}.unsigned", "--out", f"{C1}/{name}.signed", "--key", key)
    digest = re.search(r"digest ([0-9a-f]{64})", out).group(1)
    v = member("/commit", {"rid": ulid(), "cmd": open(f"{C1}/{name}.signed", "rb").read().hex()})
    done = v.get("body", {}).get("done") or v.get("body", {})
    if "ok" not in done:
        raise SystemExit(f"{name}: {str(v)[:400]}")
    return digest


ZERO = {"name": "Tri", "sites": [8, 9, 10], "home": 8, "generation": 1, "moving_from": None, "at": 0}
r = member("/join", {"chain": "release", "me": {"site": 8, "kind": "full", "slot": 0, "generation": 1,
                                                  "do_name": "release#1#f0"}, "record": ZERO, "genesis": GHEX})
rec = ((r.get("body") or {}).get("refused") or {}).get("notTheGenesisRecord") if isinstance(r.get("body"), dict) else None
if rec is None:
    raise SystemExit(f"no Release record from cell 1's refusal: {r}")
for slot in range(3):
    me = {"site": [8, 9, 10][slot], "kind": "full", "slot": slot, "generation": 1, "do_name": f"release#1#f{slot}"}
    r = member("/join", {"chain": "release", "me": me, "record": rec, "genesis": GHEX}, slot)
    if r.get("status") != 200:
        raise SystemExit(f"cell 1's Release member {slot} did not join: {r}")
for _ in range(50):
    member("/campaign", {})
    if (member("/status").get("body") or {}).get("role") == "leader":
        break
    time.sleep(0.2)
r = member("/commit", {"rid": ulid(), "cmd": GHEX})
if "ok" not in (r.get("body", {}).get("done") or r.get("body", {})):
    raise SystemExit(f"cell 1's genesis did not commit: {str(r)[:400]}")
prev = hashlib.sha256(bytes.fromhex(GHEX)).hexdigest()
print("cell 1's Release group committed its genesis")

executor = os.urandom(32)
open(f"{C1}/executor.seed", "w").write(executor.hex())
pub = lambda k: Ed25519PrivateKey.from_private_bytes(k).public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
prev = commit_entry({"Keys": {"executor": pub(executor).hex()}}, "keys1", f"{C1}/customer.pem", prev,
                    "--keys", f"{C1}/genesis.signed")
reads = ["32.1"]
files = "".join(f"{f}\n" for f in reads)
record = json.dumps({"label": "cellbed-edge", "files": [{"name": "formats.txt",
                                                         "sha256": hashlib.sha256(files.encode()).hexdigest()}]},
                    sort_keys=True).encode()
open(f"{C1}/release.json", "wb").write(record)
subprocess.run(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", f"{C1}/release.pem", "-in", f"{C1}/release.json",
                "-out", f"{C1}/release.sig"], check=True)
V = "5e1c0d1e-0000-4000-8000-00000000c311"
rid = hashlib.sha256(record).hexdigest()
prev = commit_entry({"ReleaseUploaded": {"record": f"{C1}/release.json",
                                         "record_sig": open(f"{C1}/release.sig", "rb").read().hex(),
                                         "versions": [["Edge", V]], "reads": reads}},
                    "upload", f"{C1}/executor.seed", prev)
intent = ulid()
prev = commit_entry({"Intent": {"id": intent, "intent": {"EdgeRoll": {"release": rid}},
                                "undo": [{"EdgePointer": {"pin": rid}}], "undo_key": f"{C1}/customer.pem"}},
                    "roll", f"{C1}/customer.pem", prev)


def overrides(n):
    """The override each verified front call to cell n carried, in order (`cellcall` lines, test-faults)."""
    return [m.group(2) for m in re.finditer(r"cellcall path=(\S+) override=(.*)", log_lines(n))
            if m.group(1) != "/_graftyard/cell/view"]


def page_twice(o):
    for _ in range(2):
        s_, _, _ = api(o, f"/api/v3/repositories/{o['repo_id']}/labels?per_page=2")
        if s_ != 200:
            return s_
    return 200


start = {n: len(overrides(n)) for n in (1, 2)}
time.sleep(6)
check("the front reaches cell 1 while its view holds no pin", page_twice(owners[1]) == 200)
unpinned = overrides(1)[start[1]:]
check("no call to cell 1 carries an override before the undo", unpinned and all(x == "none" for x in unpinned),
      str(unpinned))
views = [m for m in re.finditer(r"cellcall path=/_graftyard/cell/view", log_lines(1))]
check("the front read cell 1's view over the signed call", len(views) > 0, str(len(views)))
# The undo, as graft-ops or the edge would submit it: the intent's pre-signed `EdgePointer`, bound to the intent.
json.dump({"Undo": {"intent": intent, "entry": {"EdgePointer": {"pin": rid}}}}, open(f"{C1}/undo.json", "w"))
G("release", "entry", f"{C1}/undo.json", "--out", f"{C1}/undo.unsigned")
G("sign", f"{C1}/undo.unsigned", "--out", f"{C1}/undo.signed", "--key", f"{C1}/customer.pem")
r = member("/commit", {"rid": ulid(), "cmd": open(f"{C1}/undo.signed", "rb").read().hex()})
check("the undo committed on cell 1", "ok" in (r.get("body", {}).get("done") or r.get("body", {})), str(r)[:300])
t_undo = time.time()
mark = {n: len(overrides(n)) for n in (1, 2)}
want = f'cell1-edge="{V}"'
seen = None
while time.time() - t_undo < 15:
    page_twice(owners[1])
    if want in overrides(1)[mark[1]:]:
        seen = time.time() - t_undo
        break
    time.sleep(0.5)
check("a call to cell 1 carries the pin within 2 x POINTER_TTL of the undo", seen is not None and seen < 10,
      f"{seen if seen is None else round(seen, 1)} s")
mark1 = len(overrides(1))
for o in owners.values():
    page_twice(o)
after = overrides(1)[mark1:]
check("every later call to cell 1 carries it", after and all(x == want for x in after), str(after))
c2 = overrides(2)
check("no call to cell 2, which names no anchor, ever carries an override", c2 and all(x == "none" for x in c2),
      str(c2[-4:]))
print(f"503s retried: {len(RETRIES)}" + "".join(f"\n  {u}: {w}" for u, w in RETRIES))
sys.exit(0 if ok else 1)
