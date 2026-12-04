#!/usr/bin/env python3
"""F284 hosted's driver (`tests/m7/f284/row.sh run`): graft-m4a's edge is the front, `graft-cell-edge` in the vault
account is cell 1. The checks are `tests/cellbed/drive.py`'s on the hosted pair, with a `wrangler tail` of the cell's
edge standing in for cellbed's process log (its test-faults `cellcall` lines name each verified front call's path).

    driver.py run <front host> <cell host> <cell dir> <tag dir> <m4a dir>

Seeds one owner whose `Placement` row names the cell's sites: account, login, `Placement` and PAT on the front's
`Names` and `Tokens` (m4a's sites, through m4a's `/_bed/identity`), its `Authz` chain and repository in the cell
(through the cell edge's `/_bed/identity`, which reaches the front's `Names` over signed ring calls), and the
`RepoOwner` row on the front. Then five labels through the front, paged at per_page=2 by `link` headers. Exits 1 on
a failed check and 3 on a 5xx no check expects (the row's stop). Writes <tag dir>/requests.jsonl and celltail.jsonl.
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

FH, CH, C, S, W = sys.argv[2:7]
FRONT, CELL = f"https://{FH}", f"https://{CH}"
TAG = os.path.basename(S)
OP = {"account": None, "key": None}
ok, stop = True, False
log = open(f"{S}/requests.jsonl", "a")


def check(name, cond, detail=""):
    global ok
    print(("ok    " if cond else "FAIL  ") + name + (f": {detail}" if detail else ""))
    ok = ok and bool(cond)


def call(url, body=None, headers=None, method=None, expect_5xx=False):
    data = None if body is None else json.dumps(body).encode()
    r = urllib.request.Request(url, data=data, headers={"user-agent": "graftyard-f284/1", **(headers or {})},
                               method=method or ("GET" if data is None else "POST"))
    t0 = time.time()
    try:
        with urllib.request.urlopen(r, timeout=120) as x:
            text, status, h = x.read().decode(), x.status, dict(x.headers)
    except urllib.error.HTTPError as e:
        text, status, h = e.read().decode(), e.code, dict(e.headers)
    h = {k.lower(): v for k, v in h.items()}
    keep = {k: v for k, v in h.items() if k.startswith(("x-ratelimit", "retry-after", "link", "x-graft-rate-isolate"))}
    # A refusal keeps the serving edge's test-faults trace, which the front passes back from the cell (F243).
    if status >= 400:
        keep.update({k: v[:2000] for k, v in h.items() if k in ("x-graft-trace", "server-timing")})
    log.write(json.dumps({"at": round(t0, 3), "url": url.split(".workers.dev", 1)[-1], "method": r.get_method(),
                          "status": status, "headers": keep, "body": text[:300],
                          "ms": round((time.time() - t0) * 1000)}) + "\n")
    log.flush()
    if status >= 500 and not expect_5xx:
        global stop
        print(f"STOP  {r.get_method()} {url.split('.workers.dev', 1)[-1]}: {status} {text[:200]!r}")
        stop = True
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


def commit(base, bed, chain, op, *allowed):
    s, v, _ = call(f"{base}/_bed/identity", {"chain": chain, "cmd": {"cred": OP, "op": op}}, {"x-bed-token": bed})
    out = v.get("outcome", {}) if isinstance(v, dict) else {}
    if not out.get("ok") and not any(a in json.dumps(out) for a in allowed):
        raise SystemExit(f"{chain} {next(iter(op))} at {base.split('.')[0]}: {s} {str(v)[:400]}")
    return out


def tail_lines():
    out = []
    for line in open(f"{S}/celltail.jsonl", errors="replace"):
        out += re.findall(r"cellcall path=(\S+) override=([^\"\\]*)", line)
    return out


# The cell edge's live log, from before the first call.
vault_env = {**os.environ, "CLOUDFLARE_ACCOUNT_ID": os.environ["CLOUDFLARE_VAULT_ACCOUNT_ID"],
             "CLOUDFLARE_API_TOKEN": os.environ["CLOUDFLARE_VAULT_API_TOKEN"]}
tail = subprocess.Popen(["npx", "--prefix", "tests/m0", "wrangler", "tail", "graft-cell-edge", "--format", "json"],
                        stdout=open(f"{S}/celltail.jsonl", "w"), stderr=subprocess.DEVNULL, env=vault_env)
time.sleep(12)

front_bed = open(f"{W}/bed.token").read().strip()
cell_bed = open(f"{C}/bed.token").read().strip()
# The owner: an id with cell 1's bits, which m4a's `Ids` (cell 0) never leases, and a login new to m4a, both new on
# each run.
RUN = int(time.time()) % 100_000
o = {"id": (1 << 45) | 7_000_000 + RUN, "login": f"f284-{TAG}-{RUN}", "repo": "cellrepo", "labels": [f"f284-{x}" for x in "abcde"]}
o["token"], o["hash"], o["shard"] = token()
cell_sites = [3, 4, 5]
record = {"name": "Tri", "sites": cell_sites, "home": 3, "generation": 1, "moving_from": None, "at": 1}
a = o["id"]
commit(FRONT, front_bed, f"names:{account_shard(a)}", {"PutAccount": {"id": a, "suspended": False, "sessions_not_before": 0}})
commit(FRONT, front_bed, f"names:{account_shard(a)}", {"InitPlacement": {"owner": a, "record": record}}, "RecordExists")
commit(FRONT, front_bed, f"names:{login_shard(o['login'])}", {"ClaimLogin": {"login": o["login"], "kind": "User", "account": a}})
commit(FRONT, front_bed, f"names:{account_shard(a)}", {"SetAccountLogin": {"account": a, "login": o["login"]}})
commit(FRONT, front_bed, f"tokens:{o['shard']}", {"Store": {"hash": o["hash"], "kind": "Pat", "account": a, "scopes": 1, "expires": None}})
print(f"seeded {o['login']} (account {a}) on the front's Names and Tokens, Placement on sites {cell_sites}")
commit(CELL, cell_bed, f"authz:{a}", {"Open": {"kind": "User", "enterprise": None}})
made = commit(CELL, cell_bed, f"authz:{a}", {"CreateRepo": {"name": o["repo"]}})
repo = (((made.get("ok") or {}).get("out") or {}).get("Repo") or {}).get("repo")
if not repo:
    raise SystemExit(f"CreateRepo in the cell: {made}")
o["repo_id"] = repo
commit(FRONT, front_bed, f"names:{repo_shard(repo)}", {"RepoOwner": {"repo": repo, "owner": a}})
print(f"created {o['login']}/{o['repo']} in the cell: repo {repo}")
with open(os.open(f"{S}/owner.json", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
    json.dump({k: o[k] for k in ("id", "login", "repo", "repo_id", "token")}, f)
check("the cell's repository id carries cell bits 1", repo >> 45 == 1, str(repo))


def api(path, method="GET", body=None, tok=True):
    h = {"accept": "application/vnd.github+json", **({"authorization": f"token {o['token']}"} if tok else {})}
    return call(f"{FRONT}{path}", body, h, method)


t_first = time.time()
for name in o["labels"]:
    s, v, _ = api(f"/api/v3/repos/{o['login']}/{o['repo']}/labels", "POST", {"name": name, "color": "ededed"})
    check(f"label {name} created through the front", s == 201, f"{s} {str(v)[:160]}")

# octokit.paginate: follow rel="next" until none, at per_page=2.
url, pages, names, used = f"/api/v3/repos/{o['login']}/{o['repo']}/labels?per_page=2", [], [], []
while url and len(pages) < 20:
    s, v, h = api(url)
    pages.append((url, s))
    used.append(int(h.get("x-ratelimit-used", -1)))
    if s != 200:
        break
    names += [x["name"] for x in v]
    nxt = re.search(r'<([^>]+)>; rel="next"', h.get("link", ""))
    url = None
    if nxt:
        m = re.match(r"https://([^/]+)(/.*)", nxt.group(1))
        check("each link names the front's host", m and m.group(1) == FH, nxt.group(1).split(".workers.dev")[0])
        url = m.group(2) if m else None
by_id = [u for u, _ in pages[1:]]
check("every page answered 200", all(s == 200 for _, s in pages), str([s for _, s in pages]))
check("pages after the first are /repositories/{id}",
      len(by_id) >= 2 and all(u.startswith(f"/api/v3/repositories/{repo}/labels") for u in by_id), str(by_id))
mine = [x for x in names if x.startswith("f284-")]
check("the pages hold the owner's five labels once each", sorted(mine) == sorted(o["labels"])
      and len(names) == len(set(names)), str(names))
# Hosted, the front's requests land on several isolates, each answering its own view of the window until it flushes
# (`workers/edge/src/rate.rs`; BF-66 bounds the gap), so `used` rises by one only within an isolate, as cellbed's one
# process shows. One window here: every answer to the owner's token, its writes and pages and `/user`, carries the
# same limit and reset, and none counts more requests than were sent.
mine_h = [json.loads(l) for l in open(f"{S}/requests.jsonl") if json.loads(l)["at"] >= t_first]
mine_h = [r for r in mine_h if r["headers"].get("x-ratelimit-limit") == "5000"]
check("the front counts each routed page in one window",
      len(mine_h) >= len(o["labels"]) + len(pages)
      and len({(r["headers"]["x-ratelimit-limit"], r["headers"]["x-ratelimit-reset"]) for r in mine_h}) == 1
      and all(0 < int(r["headers"]["x-ratelimit-used"]) <= n + 1 for n, r in enumerate(mine_h)),
      f"used {[int(r['headers']['x-ratelimit-used']) for r in mine_h]}, reset "
      f"{sorted({r['headers']['x-ratelimit-reset'] for r in mine_h})}")

# A burst of the owner's reads through the front, six at a time: each must find the repository, whichever front and
# cell isolates take it (run h1's second pass saw one write answer the cell's 404 before any `Authz` read).
import concurrent.futures
burst = [f"/api/v3/repos/{o['login']}/{o['repo']}", f"/api/v3/repositories/{repo}",
         f"/api/v3/repos/{o['login']}/{o['repo']}/labels"] * 8
with concurrent.futures.ThreadPoolExecutor(6) as ex:
    got = list(ex.map(lambda p: (p, api(p)[0]), burst))
check("24 reads of the owner's repository through the front all answer 200", all(st == 200 for _, st in got),
      str([(p.split("/api/v3")[1][:40], st) for p, st in got if st != 200]))

s, v, _ = api("/api/v3/user")
check("/user by the owner's token, through the front", s == 200 and isinstance(v, dict) and v.get("login") == o["login"],
      f"{s} {str(v)[:120]}")

# Front-owned routes and an m4a owner stay on m4a: the cell's tail shows no call for them.
s, _, _ = call(f"{FRONT}/api/v3/meta")
check("the front serves /meta", s == 200, str(s))
s, _, _ = call(f"{FRONT}/api/v3/repos/m3org/j4")
check("an m4a owner's repository answers from m4a", s in (200, 401, 404), str(s))
s, _, _ = call(f"{FRONT}/api/v3/repos/nobody-f284/x")
check("an unknown owner is the front's 404", s == 404, str(s))


# Straight at the cell: signed here as `crates/release/src/ring.rs`'s `cell_message` signs.
def signed(seed, path, client="192.0.2.1", authority=FH, sign_client=None):
    sk = Ed25519PrivateKey.from_private_bytes(seed)
    key = sk.public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
    at = int(time.time() * 1000)
    parts = [key, CH.encode(), at.to_bytes(8, "big"), b"GET", authority.encode(), path.encode(),
             (sign_client if sign_client is not None else client).encode()]
    msg = b"graftyard/cell/request/v1" + b"".join(len(p).to_bytes(4, "big") + p for p in parts)
    h = {"x-graftyard-ring-key": key.hex(), "x-graftyard-ring-at": str(at),
         "x-graftyard-ring-sig": base64.urlsafe_b64encode(sk.sign(msg)).rstrip(b"=").decode(),
         "x-graftyard-cell-authority": authority, "x-graftyard-cell-client": client,
         "authorization": f"token {o['token']}"}
    return call(f"{CELL}{path}", None, h)


front_seed = bytes.fromhex(open(f"{C}/ring-0.seed").read().strip())
path = f"/api/v3/repositories/{repo}/labels?per_page=100"
s, v, _ = signed(front_seed, path)
check("a call signed with the front's key is served as the client's", s == 200 and len(v) >= 5, f"{s} {str(v)[:80]}")
s, _, _ = signed(os.urandom(32), path)
check("a key the cell does not list is refused", s == 401, str(s))
s, _, _ = signed(front_seed, path, client="198.51.100.9", sign_client="192.0.2.1")
check("a client address the front did not sign is refused", s == 401, str(s))
s, _, _ = signed(front_seed, path, authority="elsewhere.example")
check("a signed call for another host is refused", s == 401, str(s))
s, _, _ = call(f"{CELL}{path}", None, {"x-graftyard-cell-authority": FH, "authorization": f"token {o['token']}"})
check("cell headers with no signature are refused", s == 401, str(s))

# The ring guard (plant 377): m4a's sites answer on workers.dev only under the ring path.
sub = FH.split(".", 1)[1]
for site in ("graft-m4a-site-a", "graft-m4a-site-b", "graft-m4a-site-c"):
    s1, _, _ = call(f"https://{site}.{sub}/")
    s2, _, _ = call(f"https://{site}.{sub}/_graftyard/ring/MEMBER/x/status")
    check(f"{site}: / is 404 and an unsigned ring call 401", s1 == 404 and s2 == 401, f"{s1} {s2}")

time.sleep(15)
tail.terminate()
calls = tail_lines()
paths = [p for p, _ in calls]
print(f"cell tail: {len(calls)} verified front calls")
check("the cell saw each /repositories page", sum(p.startswith(f"/api/v3/repositories/{repo}/") for p in paths)
      >= len(by_id), str(sorted(set(paths)))[:300])
check("the cell saw no front-owned or m4a-owner call",
      not any(p in ("/api/v3/meta", "/api/v3/repos/m3org/j4", "/api/v3/repos/nobody-f284/x") for p in paths))
json.dump({"owner": {k: o[k] for k in ("id", "login", "repo", "repo_id")}, "pages": pages, "used": used},
          open(f"{S}/run.json", "w"), indent=1)
print("PASS" if ok and not stop else "FAIL")
sys.exit(3 if stop else (0 if ok else 1))
