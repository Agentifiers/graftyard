#!/usr/bin/env bash
# L0-10's driver (`l010.mjs`) through a vault restore in local workerd, at $0 (`tests/m7/results/m7-wp7-l010-plan.md`,
# "Local proof"). Two installs, each restorebed's (its `install()`: three site scripts of the site's own build with
# test-faults and a real trust anchor, the edge's own build, restorebed's front with its S3 stand-in), and each site
# serving its `GitShard`s from a local `shard-server` through the test-faults `SHARD_URL` seam, as migbed does, so git
# pushes, the commit route's object reads and squash merges run:
#   1. The source: a genesis its customer key signed, installed through the edge (which creates `Names`, `Ids` and
#      `tokens:0`; the rest are created on first use), then `l010.mjs setup` and `push` of N commits (N=, default 300),
#      `resolve before`, the cutoff, and `l010.mjs late` (one session pushed after it). Every chain the registry holds
#      then goes into a vault bucket on disk as the vault Worker writes `entries/` pages (rows from a follower's
#      `/log_rows`, framed), with every stored pack a row names copied from site 0's bucket under `pack/`.
#   2. The destination: restorebed's destination path (`graftyard genesis --restore-from vault:bed --cutoff`, `install`,
#      `restore plan --dir`, `restore apply --dir --no-tokens`), on new shard-servers with empty disks, then
#      `l010.mjs resolve after` with LATE_ABSENT=1.
# Passes only if every expected commit resolves as expected before and after (100%), the late session's commits are on
# the source before and missing after, the plan has no stuck chain, apply restores every chain, and workerd logs no
# wasm trap. PREBUILT=<dir> takes site/ and edge/ test-faults builds from <dir>; KEEP=<dir> copies the bed there.
# Needs worker-build, cargo, go, git, openssl and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../../.." && pwd); rb=$root/tests/restorebed
P=${P:-8816}; SP=${SP:-8860}; N=${N:-300}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=$(mktemp -d); mkdir -p "$B/src" "$B/dst" "$B/run"
cp "$rb/driver.mjs" "$rb/front.mjs" "$B/"
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$1" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
if [ -n "${PREBUILT:-}" ]; then cp -r "$PREBUILT/site" "$PREBUILT/edge" "$B/"; else build site; build edge; fi
ln -s "$B/site" "$B/out"
(cd "$root/containers/git/server" && go build -o "$B/shard-server" .) || exit 1
(cd "$root" && cargo build -q -p graftyard) || exit 1
G() { local d=$1; shift; "$root/target/debug/graftyard" --config "$B/$d/install.toml" "$@"; }
export SITE_S3_URL="http://127.0.0.1:$P/_s3" SITE_S3_KEY_ID=restorebed SITE_S3_SECRET=restorebed-s3
key() { openssl genpkey -algorithm ed25519 -out "$1.pem" 2>/dev/null && openssl pkey -in "$1.pem" -pubout -out "$1.pub" 2>/dev/null; }
key "$B/release"
HOST=restorebed.example
# The site entry: restorebed's driver, plus `/registry_rows` (every row of this site's 64 registry shards, as
# `ReplaceMember` reads them) and `/object?site=&key=` (one object of a site bucket, for the vault's `pack/`).
cat >"$B/l010site.mjs" <<'JS'
import Driver from "./driver.mjs";
export * from "./driver.mjs";
export default class extends Driver {
  async fetch(req) {
    const url = new URL(req.url);
    const site = url.searchParams.get("site") ?? "0";
    if (url.pathname === "/registry_rows") {
      const out = [];
      for (let n = 0; n < 64; n++) {
        const r = await this.env[`REGISTRY_${site}`].getByName(`registry#${n}`).fetch("https://registry/all_rows");
        if (r.ok) out.push(...(await r.json()));
      }
      return Response.json(out);
    }
    if (url.pathname === "/object") {
      const o = await this.env[`BUCKET_${site}`].get(url.searchParams.get("key"));
      return o ? new Response(o.body) : new Response("no such object", { status: 404 });
    }
    return super.fetch(req);
  }
}
JS
# The front: restorebed's, with every request that is not the bed's own on the install's host, as graft-front passes
# git, GraphQL and REST on (the edge serves each only on its `HOST`).
cat >"$B/l010front.mjs" <<JS
import front from "./front.mjs";
export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (url.pathname === "/registry_rows" || url.pathname === "/object") return env.SITE.fetch(req);
    if (["/call", "/raw", "/bucket", "/_s3stats"].includes(url.pathname) || url.pathname.startsWith("/_s3/")) return front.fetch(req, env);
    url.host = "$HOST";
    url.protocol = "https:";
    return front.fetch(new Request(url, req), env);
  },
};
JS
# restorebed's install(), run as tests/m7/wp7/lifeboat-dry.sh runs it, then each side's configs with its shard-servers,
# the edge's formats (migbed's, plus 32.52 for REST `POST /pulls`) and every class bound on the edge.
install() { # $1: src|dst; $2: first shard-server port
  key "$B/$1/customer"
  G "$1" init --account bed --zone restorebed.example --customer-key "$B/$1/customer.pub" >/dev/null || exit 1
  python3 - "$B" "$root" "$1" "$2" <<'PY'
import json, sys
b, root, side, sp = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
src = open(f"{root}/tests/restorebed/run.sh").read()
head = "python3 - \"$B\" \"$root\" \"$1\" <<'PY'\n"
body = src[src.index(head) + len(head):]
body = body[:body.index("\nPY\n")]
sys.argv = ["", b, root, side]
exec(compile(body, "restorebed install()", "exec"))
d = f"{b}/{side}"
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
for me in (0, 1, 2):
    p = f"{d}/site{me}.json"
    c = json.load(open(p))
    c["main"] = f"{b}/l010site.mjs"
    c["vars"]["SHARD_URL"] = f"http://127.0.0.1:{sp + me}"
    c["services"] = [{"binding": "SITE", "service": c["name"]}]
    c["queues"]["consumers"] = [{"queue": f"restorebed-q{me}", "max_batch_size": 10, "max_batch_timeout": 0}]
    json.dump(c, open(p, "w"))
e = json.load(open(f"{d}/edge.json"))
sites = json.loads(e["vars"]["GRAFTYARD_SITES"])
e["vars"]["FORMATS_ENABLED"] = ("32.1,32.4,32.5,32.6,32.7,32.9,16.2,17.2,18.2,20.1,32.10,18.4,32.8,32.12,32.14,18.3,17.6,"
                                "32.13,20.2,18.12,20.9,32.29,32.52")
e["durable_objects"]["bindings"] = [{"name": f"{n}_{t['id']}", "class_name": k, "script_name": t["script"]}
                                    for n, k in classes for t in sites]
json.dump(e, open(f"{d}/edge.json", "w"))
f = json.load(open(f"{d}/front.json"))
f["main"] = f"{b}/l010front.mjs"
json.dump(f, open(f"{d}/front.json", "w"))
PY
  printf 'BED_TOKEN=l010-bed\n' >"$B/$1/.dev.vars"; printf 'l010-bed\n' >"$B/$1/bed.token"
}
DEV=; SHARDS=()
shards() { # $1: src|dst; $2: first port
  for s in 0 1 2; do
    mkdir -p "$B/$1/git$s"
    GRAFT_DATA="$B/$1/git$s" GRAFT_LISTEN="127.0.0.1:$(($2 + s))" "$B/shard-server" >"$B/$1/shard$s.log" 2>&1 & SHARDS+=($!)
  done
}
dev() { # $1: src|dst
  local d="$B/$1"
  (cd "$d" && setsid "$W" dev --port $P -c "$d/front.json" -c "$d/edge.json" -c "$d/site0.json" -c "$d/site1.json" \
    -c "$d/site2.json" --persist-to "$d/state" >>"$B/dev.log" 2>&1) & DEV=$!
  for _ in $(seq 120); do curl -s -m 2 "http://127.0.0.1:$P/nope" >/dev/null 2>&1 && return; sleep 1; done
}
stop() {
  [ -n "$DEV" ] && { kill -- -"$DEV" 2>/dev/null; pkill -f "wrangler dev --port $P " 2>/dev/null; wait "$DEV" 2>/dev/null; DEV=; }
  [ ${#SHARDS[@]} -gt 0 ] && { kill "${SHARDS[@]}" 2>/dev/null; SHARDS=(); }
}
trap 's=$?; stop; [ -n "${KEEP:-}" ] && cp -r "$B" "$KEEP"; rm -rf "$B"; exit $s' EXIT
: >"$B/dev.log"
F="http://127.0.0.1:$P"
export L010_HOST=$HOST
ok=1
pass() { echo "ok    $*"; }
fail() { echo "FAIL  $*"; ok=0; }

echo "== the source"
install src $SP
G src genesis --out "$B/src/genesis.unsigned" --release-key "$B/release.pub" --offline-keys >/dev/null || exit 1
G src sign "$B/src/genesis.unsigned" --out "$B/src/genesis.signed" --key "$B/src/customer.pem" >/dev/null || exit 1
shards src $SP; dev src
G src release post "$B/src/genesis.signed" --edge "$F" | sed 's/^/  /' || exit 1
node "$here/l010.mjs" setup "$F" "$B/src/bed.token" "$B/run" | sed 's/^/  /'; [ "${PIPESTATUS[0]}" = 0 ] || exit 1
t0=$(date +%s)
if [ -n "${DRAIN_AT:-}" ]; then
  # The hosted switch-over: SIGTERM once DRAIN_AT commits are pushed, which drains the sessions in flight (exit 5),
  # then a resumed push to N from the driver's state.
  node "$here/l010.mjs" push "$F" "$B/run" "$N" > >(sed 's/^/  /') 2>&1 &
  lp=$!
  until [ "$(jq '.pushed // 0' "$B/run/l010.json" 2>/dev/null || echo 0)" -ge "$DRAIN_AT" ] || ! kill -0 $lp 2>/dev/null; do sleep 1; done
  kill -TERM $lp; wait $lp; rc=$?
  echo "  drain: exit $rc at $(jq .pushed "$B/run/l010.json") commits, $(jq length "$B/run/expect.json") expected"
  [ $rc = 5 ] || exit 1
fi
node "$here/l010.mjs" push "$F" "$B/run" "$N" | sed 's/^/  /'; [ "${PIPESTATUS[0]}" = 0 ] || exit 1
echo "  push: $N commits in $(( $(date +%s) - t0 )) s"
node "$here/l010.mjs" resolve "$F" "$B/run" before | sed 's/^/  /'
[ "${PIPESTATUS[0]}" = 0 ] && pass "before: every expected commit resolves as expected" || fail "before"
sleep 3; CUTOFF=$(( $(date +%s%3N) )); sleep 1
node "$here/l010.mjs" late "$F" "$B/run" | sed 's/^/  /'; [ "${PIPESTATUS[0]}" = 0 ] || exit 1
# The late commits as the source serves them, past the cutoff: each must be there before the restore.
node "$here/l010.mjs" resolve "$F" "$B/run" late | sed 's/^/  /'
[ "${PIPESTATUS[0]}" = 0 ] && pass "late: the session after the cutoff resolves on the source" || fail "late"
sleep 3
# The vault: every chain on the registry, its rows from site 1's member (a follower or learner; site 2's when site 1
# leads), paged as `/log_rows` pages them.
python3 - "$F" "$B/vault" <<'PY' || exit 1
import hashlib, json, os, sys, urllib.parse, urllib.request
F, out = sys.argv[1], sys.argv[2]
def get(route, **q):
    return urllib.request.urlopen(f"{F}{route}?{urllib.parse.urlencode(q)}", timeout=120).read()
def call(site, name, path):
    req = urllib.request.Request(f"{F}/call", method="POST",
                                 data=json.dumps({"site": site, "name": name, "path": path, "body": None}).encode())
    return json.load(urllib.request.urlopen(req, timeout=120))
def frames(b):
    while b:
        n = int.from_bytes(b[:4], "big")
        body, s = b[4:4 + n], b[4 + n:36 + n]
        assert hashlib.sha256(body).digest() == s, "a frame fails its digest"
        yield body
        b = b[36 + n:]
rows = json.loads(get("/registry_rows", site=0))
chains, packs = {}, set()
for r in rows:
    chain, gen = r["chain"], r["generation"]
    member = None
    for s in (1, 2, 0):
        if s in r["sites"] and call(s, f"{chain}#{gen}#f{s}", "/status")["body"].get("role") != "leader":
            member = s
            break
    got, frm = [], 1
    while member is not None:
        page = json.loads(get("/raw", site=member, name=f"{chain}#{gen}#f{member}", path=f"/log_rows?from={frm}"))
        fs = list(frames(bytes.fromhex(page["hex"])))
        if not fs:
            break
        head = json.loads(fs[0])
        if head.get("archive"):
            sys.exit(f"{chain}: rows below {head['first']} are archived; the bed does not read archives")
        assert head["first"] == frm, (chain, head, frm)
        got += fs[1:]
        if len(fs) == 1 or frm + len(fs) - 1 > head["commit"]:
            break
        frm += len(fs) - 1
    if not got:
        continue
    chains[chain] = len(got)
    page = b"".join(len(x).to_bytes(4, "big") + x + hashlib.sha256(x).digest() for x in got)
    k = f"{out}/entries/{chain}/{1:020}-{len(got):020}"
    os.makedirs(os.path.dirname(k), exist_ok=True)
    open(k, "wb").write(page)
os.makedirs(f"{out}/state", exist_ok=True)
json.dump({"feed": {"last": None, "cursors": {}}, "backfill": {}, "copies": [], "gc": {}, "deleted": {}, "missed": 0,
           "undecoded": 0}, open(f"{out}/state/vault", "w"))
print(f"  vault: {len(chains)} chains, {sum(chains.values())} rows; largest {sorted(chains.items(), key=lambda x: -x[1])[:3]}")
PY
# Every stored pack the plan names, from site 0's bucket into the vault's `pack/`, as the vault copies them.
"$root/target/debug/graftyard" restore plan --cutoff "$(( $(date +%s%3N) ))" --dir "$B/vault" --out "$B/all.json" >/dev/null || exit 1
python3 - "$F" "$B/all.json" "$B/vault" <<'PY' || exit 1
import json, os, sys, urllib.parse, urllib.request
F, plan, out = sys.argv[1], json.load(open(sys.argv[2])), sys.argv[3]
n = 0
for c, p in plan["chains"].items():
    for k in p["packs"]:
        key = f"pack/{k['network']}/{k['id']}.pack"
        b = urllib.request.urlopen(f"{F}/object?{urllib.parse.urlencode({'site': 0, 'key': key})}", timeout=120).read()
        os.makedirs(os.path.dirname(f"{out}/{key}"), exist_ok=True)
        open(f"{out}/{key}", "wb").write(b)
        n += 1
print(f"  vault: {n} stored packs copied")
PY
stop

echo "== the destination: a new install restored from the vault at the cutoff ($CUTOFF)"
install dst $((SP + 3))
G dst genesis --out "$B/dst/genesis.unsigned" --release-key "$B/release.pub" --offline-keys \
  --restore-from vault:bed --cutoff "$CUTOFF" >/dev/null || exit 1
G dst sign "$B/dst/genesis.unsigned" --out "$B/dst/genesis.signed" --key "$B/dst/customer.pem" >/dev/null || exit 1
G dst restore plan --cutoff "$CUTOFF" --dir "$B/vault" --out "$B/plan.json" | sed 's/^/  /'
[ "${PIPESTATUS[0]}" = 0 ] && pass "the plan to the cutoff has no stuck chain" || fail "restore plan"
shards dst $((SP + 3)); dev dst
G dst install --genesis "$B/dst/genesis.signed" --edge "$F" | sed 's/^/  /' || exit 1
G dst restore apply --genesis "$B/dst/genesis.signed" --key "$B/dst/customer.pem" --dir "$B/vault" --edge "$F" \
  --no-tokens --mint-key "$B/dst/mint-key.json" --out "$B/apply.json" 2>&1 | grep -v ': 200 index' | sed 's/^/  /'
[ "${PIPESTATUS[0]}" = 0 ] && pass "restore apply restored every chain" || fail "restore apply"
LATE_ABSENT=1 node "$here/l010.mjs" resolve "$F" "$B/run" after | sed 's/^/  /'
[ "${PIPESTATUS[0]}" = 0 ] && pass "after: every expected commit resolves as expected, the late ones are missing" || fail "after"
python3 - "$B/run/resolve-before.json" "$B/run/resolve-after.json" "$B/run/resolve-late.json" <<'PY' || ok=0
import json, sys
a, b, l = (json.load(open(p)) for p in sys.argv[1:4])
late_before = sorted(set(l["late"].values()))
same = a["got"].keys() - a["late"].keys() == b["got"].keys() - b["late"].keys() and all(
    a["got"][k] == b["got"][k] for k in a["got"] if k not in a["late"])
print(f"  before {a['resolved']} of {a['commits']}, after {b['resolved']} of {b['commits']}; kinds {a['kinds']}, "
      f"{a['merged']} squashed; late before {late_before}, after {sorted(set(b['late'].values()))}; same answers {same}")
sys.exit(0 if same and l["late"] and "missing" not in late_before else 1)
PY
n=$(grep -c 'out of bounds\|RuntimeError\|panicked' "$B/dev.log"); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
[ $ok = 1 ] && echo PASS || { echo FAIL; exit 1; }
