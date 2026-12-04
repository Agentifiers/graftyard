#!/usr/bin/env bash
# The account-separated link end to end in local workerd, at $0 (`design/DESIGN.md`, Shape, "Account-separated sites
# (option)"; `crates/release/src/ring.rs`, `crates/lookup/src/ring.rs`, `workers/site/src/ring.rs`). The site script's
# own build (workers/site, test-faults) runs as three separate workerd processes, one per account: each script binds
# only its own classes and bucket, and its `RING_KEY` from its own local Secrets Store, and every site in
# `GRAFTYARD_SITES` is `SiteLink::Https` with `ring_host` 127.0.0.1:<its port>. So a group's members reach each other
# only through each other's site Worker, signed. Site 1's own table lists itself as `Binding`, as a managed front's
# sites do, while its peers list it as `Https`: the shape of graft-m4a's sites taking a cell's ring calls (F284).
#
# `driver.mjs` reaches each process's own member. The bed joins one test-register group (`repo:900001`, as exportbed
# does), campaigns on site 0 and commits a put; then a second put, after which both followers must hold the leader's
# commit index. Then, against site 1's ring route, signed here in Python as an independent check of the message: a
# call under a listed key is answered, and one under an unlisted key, with a changed body, with a time outside the skew,
# or signed for another host is refused 401. Every internal path of the site script (`/prsync/first`,
# `/archive/promote`, `/_graftyard/ssh/active`) and any other non-ring path is 404 on the public route of site 1
# (`Binding` in its own table) and site 2 (`Https`), each method the script serves it under. Last, workerd logged ring
# calls from every site and no wasm trap.
# Exits 1 unless all hold. Needs worker-build, tests/m0's wrangler, and python3's `cryptography`. PREBUILT=<dir> takes
# the site build from <dir> (`worker-build --release --out-dir <dir> --features test-faults`). Run from the
# repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8820}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=$(mktemp -d); cp "$here/driver.mjs" "$B/"
if [ -n "${PREBUILT:-}" ]; then
  cp -r "$PREBUILT" "$B/out"
else
  (cd "$root/workers/site" && worker-build --release --out-dir "$B/out" --features test-faults) >"$B/build.log" 2>&1 \
    || { tail -20 "$B/build.log"; exit 1; }
fi
python3 - "$B" "$root" "$P" <<'PY'
import json, os, sys
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as ser
b, root, port = sys.argv[1], sys.argv[2], int(sys.argv[3])
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
seeds = {}
for s in sites:
    seed = os.urandom(32)
    pub = Ed25519PrivateKey.from_private_bytes(seed).public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
    seeds[s["id"]] = seed.hex()
    s["script"], s["bucket"], s["account"] = f"ringbed-{s['id']}", f"ringbed-{s['id']}", f"acct-{s['id']}"
    s["link"] = {"https": {"ring_host": f"127.0.0.1:{port + s['id']}", "key": list(pub)}}
json.dump(seeds, open(f"{b}/seeds.json", "w"))
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
# Site 1's own table: itself `Binding`, the others `Https`.
own = {s["id"]: sites for s in sites}
own[1] = [dict(s, link={"binding": {"member_class": "Member"}}) if s["id"] == 1 else s for s in sites]
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/driver.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(own[me])},
        # Its own classes only: no binding crosses an account.
        "durable_objects": {"bindings": [{"name": f"{n}_{me}", "class_name": c} for n, c in classes]},
        "r2_buckets": [{"binding": f"BUCKET_{me}", "bucket_name": s["bucket"]}],
        "secrets_store_secrets": [{"binding": "RING_KEY", "store_id": f"ring{me}", "secret_name": "ring"}],
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }, open(f"{b}/wrangler{me}.json", "w"))
PY
cd "$B" || exit 1
DEVS=()
trap 's=$?; for d in "${DEVS[@]}"; do kill -- -$d 2>/dev/null; done; wait 2>/dev/null; rm -rf "$B"; exit $s' EXIT
for i in 0 1 2; do
  python3 -c "import json,sys; print(json.load(open('seeds.json'))[sys.argv[1]], end='')" "$i" |
    "$W" secrets-store secret create "ring$i" --name ring --scopes workers --persist-to "$B/state$i" -c "wrangler$i.json" \
      >"$B/secret$i.log" 2>&1 || { cat "$B/secret$i.log"; exit 1; }
  setsid "$W" dev --port $((P + i)) --inspector-port $((P + 10 + i)) -c "wrangler$i.json" --persist-to "$B/state$i" \
    >"$B/dev$i.log" 2>&1 & DEVS+=($!)
done
for i in 0 1 2; do
  for _ in $(seq 120); do grep -q "Ready on" "$B/dev$i.log" && break; sleep 1; done
done
python3 - "$B" "$P" <<'PY'
import base64, hashlib, json, os, sys, time, urllib.error, urllib.request
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as ser
b, port = sys.argv[1], int(sys.argv[2])
seeds = {int(k): bytes.fromhex(v) for k, v in json.load(open(f"{b}/seeds.json")).items()}
chain = "repo:900001"
ok = True

def call(i, path, body=None, headers=None, method=None):
    data = None if body is None else (body if isinstance(body, bytes) else json.dumps(body).encode())
    r = urllib.request.Request(f"http://127.0.0.1:{port + i}{path}", data=data, headers=headers or {},
                               method=method or ("GET" if data is None else "POST"))
    try:
        with urllib.request.urlopen(r, timeout=60) as x:
            t = x.read().decode(); s = x.status
    except urllib.error.HTTPError as e:
        t = e.read().decode(); s = e.code
    try:
        return s, json.loads(t)
    except ValueError:
        return s, t

def rid():
    A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    v = int(time.time() * 1000) & 0xffffffffffff
    for x in os.urandom(10):
        v = (v << 8) | x
    return "".join(A[(v >> (5 * i)) & 31] for i in range(25, -1, -1))

def check(name, cond, detail=""):
    global ok
    print(("ok    " if cond else "FAIL  ") + name + (f": {detail}" if detail else ""))
    ok = ok and cond

record = {"name": "Tri", "sites": [0, 1, 2], "home": 0, "generation": 1, "moving_from": None, "at": 1}
joins = []
for s in (0, 1, 2):
    me = {"site": s, "kind": "full", "slot": s, "generation": 1, "do_name": f"{chain}#1#f{s}"}
    joins.append(call(s, f"/own/join?chain={chain}", {"chain": chain, "me": me, "record": record})[0])
check("each account's member joined", joins == [200, 200, 200], str(joins))
role = None
for _ in range(50):
    call(0, f"/own/campaign?chain={chain}", {})
    role = call(0, f"/own/status?chain={chain}")[1].get("role")
    if role == "leader":
        break
    time.sleep(0.2)
check("site 0 leads over the ring", role == "leader", str(role))
puts = [call(0, f"/own/commit?chain={chain}", {"rid": rid(), "cmd": {"kind": "put", "key": f"k{n}", "value": "v"}})[0]
        for n in range(2)]
check("two puts committed", puts == [200, 200], str(puts))
lead = call(0, f"/own/status?chain={chain}")[1].get("commit") or 0
time.sleep(1.5)
fol = [call(s, f"/own/status?chain={chain}")[1].get("commit") or 0 for s in (1, 2)]
check("both followers hold the leader's commit", lead >= 3 and all(f >= lead for f in fol), f"leader {lead}, followers {fol}")

# Site 1's ring route, signed here: Ed25519 over the domain and the length-prefixed key, host, time, method, path and
# body SHA-256 (`crates/release/src/ring.rs`, `message`).
host = f"127.0.0.1:{port + 1}"
path = f"/_graftyard/ring/MEMBER/{chain.replace(':', '%3A')}%231%23f1/status"
def ring(seed, at=None, body=b"", sign_host=host, sign_body=None, method="GET"):
    sk = Ed25519PrivateKey.from_private_bytes(seed)
    key = sk.public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw)
    at = at if at is not None else int(time.time() * 1000)
    parts = [key, sign_host.encode(), at.to_bytes(8, "big"), method.encode(), path.encode(),
             hashlib.sha256(body if sign_body is None else sign_body).digest()]
    msg = b"graftyard/ring/request/v1" + b"".join(len(p).to_bytes(4, "big") + p for p in parts)
    sig = base64.urlsafe_b64encode(sk.sign(msg)).rstrip(b"=").decode()
    h = {"x-graftyard-ring-key": key.hex(), "x-graftyard-ring-at": str(at), "x-graftyard-ring-sig": sig}
    return call(1, path, body if method != "GET" else None, h, method)
s, v = ring(seeds[0])
check("a call under a listed key is answered", s == 200 and v.get("role") == "follower", f"{s} {str(v)[:80]}")
s, _ = ring(os.urandom(32))
check("an unlisted key is refused", s == 401, str(s))
s, _ = ring(seeds[0], method="POST", body=b"{}", sign_body=b"{ }")
check("a changed body is refused", s == 401, str(s))
s, _ = ring(seeds[0], at=int(time.time() * 1000) - 31_000)
check("a time outside the skew is refused", s == 401, str(s))
s, _ = ring(seeds[0], sign_host=f"127.0.0.1:{port + 2}")
check("a call signed for another site is refused", s == 401, str(s))
s, _ = call(1, path)
check("an unsigned call is refused", s == 401, str(s))
# The public route reaches nothing but the ring route, on a site that lists itself `Binding` (1) and one that lists itself
# `Https` (2): each internal path answers 404 from outside under the method the script serves it with, and so does any
# other path.
probes = [("POST", "/prsync/first", b"{}"), ("POST", "/archive/promote", b"{}"), ("GET", "/_graftyard/ssh/active", None),
          ("GET", "/", None), ("GET", "/anything", None), ("POST", "/_graftyard/ringx/MEMBER/x/status", b"{}")]
for site in (1, 2):
    got = [(m, p_, call(site, p_, body, None, m)[0]) for m, p_, body in probes]
    check(f"site {site}: every non-ring path is 404 on the public route", all(st == 404 for _, _, st in got), str(got))
sys.exit(0 if ok else 1)
PY
ok=$?
for i in 0 1 2; do
  n=$(grep -c "_graftyard/ring" "$B/dev$i.log"); echo "site $i: $n ring calls served"
  [ "$n" -gt 0 ] || { echo "FAIL: site $i served no ring call"; ok=1; }
done
n=$(cat "$B"/dev*.log | grep -c 'out of bounds\|RuntimeError'); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=1
[ $ok = 0 ] && echo PASS || { tail -30 "$B"/dev0.log; echo FAIL; exit 1; }
