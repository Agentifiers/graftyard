#!/usr/bin/env bash
# BF-66 in local workerd, at $0 (`build/BUILD-PLAN.md`, M7-WP3; `design/SHARED.md`, "Public service concerns";
# `decisions/DECISIONS.md`, "`rate-counter`"). One site script of the site's own build (test-faults) defines the
# `RateCounter` class; 20 scripts of the edge's own build (test-faults, `RATE_LIMITS=on`), one isolate each, bind it
# as `RATE_0`. Every edge has the same install vars and no member, so `/api/v3/meta`, which reads no group, is the
# request; anonymous, it counts against the source address's key, whose limit is 60 an hour.
#
# 1. Overshoot: `driver.py` sends 400 requests from one address spread over the 20 edges at once, some edges first
#    warmed so their isolates hold unflushed counts. Pass: at most 60 + 20 * RATE_FLUSH (460) answered 200, every
#    refusal is a 403 with `x-ratelimit-remaining: 0`, and no 200's `x-ratelimit-remaining` overstates the requests
#    answered before it by more than 20 * RATE_FLUSH.
# 2. The kill: the counter is aborted with its storage kept (`/abort`), and again with its storage deleted
#    (`/abort?wipe=1`), each followed by 200 requests from a second address over the 20 edges. Pass: at most one window
#    (60) plus the overshoot bound is admitted past the first window's limit for that address.
# 3. `/rate_limit` on an edge that served none of the key's requests reports the counter's total, and does not count.
# And workerd logs no wasm trap. PREBUILT=<dir> takes site/ and edge/ test-faults builds from <dir>. Needs worker-build,
# tests/m0's wrangler, and python3. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8810}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
N=${EDGES:-20}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=$(mktemp -d)
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$1" "${@:2}") >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
if [ -n "${PREBUILT:-}" ]; then
  cp -r "$PREBUILT/site" "$PREBUILT/edge" "$B/"
else
  build site --features test-faults; build edge --features test-faults
fi
python3 - "$B" "$root" "$N" <<'PY'
import json, sys
b, root, n = sys.argv[1], sys.argv[2], int(sys.argv[3])
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:1]
sites[0]["script"] = "ratebed-site"
json.dump({"name": "ratebed-site", "main": f"{b}/site/index.js", "compatibility_date": "2026-10-01",
           "vars": {"SITE_ID": "0", "GRAFTYARD_SITES": json.dumps(sites)},
           "durable_objects": {"bindings": [{"name": "RATE_0", "class_name": "RateCounter"}]},
           "migrations": [{"tag": "v1", "new_sqlite_classes": ["RateCounter"]}]},
          open(f"{b}/site.json", "w"))
genesis = json.load(open(f"{root}/tests/m1/wp7/genesis.json"))["placements"]
for i in range(n):
    json.dump({"name": f"ratebed-edge-{i}", "main": f"{b}/edge/index.js", "compatibility_date": "2026-10-01",
               "vars": {"PLAN": "pro", "SSH_OPTION": "off", "EDGE_CAP_BYTES": "80000000", "FORMATS_ENABLED": "32.1",
                        "PART_BYTES": "5242880", "HOST": "ratebed.example", "GRAFTYARD_SITES": json.dumps(sites),
                        "GRAFTYARD_GENESIS": json.dumps(genesis), "LOGINS": "{}", "RATE_LIMITS": "on"},
               "durable_objects": {"bindings": [{"name": "RATE_0", "class_name": "RateCounter",
                                                 "script_name": "ratebed-site"}]}},
              open(f"{b}/edge{i}.json", "w"))
# A router in front: `/e/<i>/...` goes to edge i over a service binding, as many data centers' isolates would serve
# one client, and `/abort` reaches the counter.
open(f"{b}/router.js", "w").write("""
export default { async fetch(req, env) {
  const u = new URL(req.url);
  const m = u.pathname.match(/^\\/e\\/(\\d+)(\\/.*)$/);
  if (m) { const h = new Headers(req.headers); h.set('host', 'ratebed.example'); if (h.get('x-bed-ip')) h.set('cf-connecting-ip', h.get('x-bed-ip'));
    return env['E' + m[1]].fetch(new Request('https://ratebed.example' + m[2] + u.search, { method: req.method, headers: h })); }
  if (u.pathname === '/abort') { const k = u.searchParams.get('key');
    return env.RATE_0.get(env.RATE_0.idFromName(k)).fetch('https://rate/abort' + (u.searchParams.get('wipe') ? '?wipe=1' : ''), { method: 'POST' }); }
  return new Response('not found', { status: 404 });
} }
""")
json.dump({"name": "ratebed-router", "main": f"{b}/router.js", "compatibility_date": "2026-10-01",
           "services": [{"binding": f"E{i}", "service": f"ratebed-edge-{i}"} for i in range(n)],
           "durable_objects": {"bindings": [{"name": "RATE_0", "class_name": "RateCounter", "script_name": "ratebed-site"}]}},
          open(f"{b}/router.json", "w"))
PY
cfgs=(-c "$B/router.json" -c "$B/site.json"); for i in $(seq 0 $((N - 1))); do cfgs+=(-c "$B/edge$i.json"); done
setsid "$W" dev --port $P "${cfgs[@]}" --persist-to "$B/state" >"$B/dev.log" 2>&1 & DEV=$!
trap 's=$?; kill -- -$DEV 2>/dev/null; wait $DEV 2>/dev/null; rm -rf "$B"; exit $s' EXIT
for _ in $(seq 180); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
grep -q "Ready on" "$B/dev.log" || { tail -30 "$B/dev.log"; echo FAIL: no server; exit 1; }
ok=1
python3 "$here/driver.py" "http://127.0.0.1:$P" "$N" || ok=0
sleep 1
n=$(grep -c 'out of bounds\|RuntimeError' "$B/dev.log")
echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
[ $ok = 1 ] && echo PASS || { tail -40 "$B/dev.log"; echo FAIL; exit 1; }
