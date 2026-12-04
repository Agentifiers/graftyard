#!/usr/bin/env bash
# connbed: F315 in local workerd, at $0 (`decisions/OPEN-QUESTIONS.md`, F315). One site script of the site's own build
# (test-faults) serves its `GitShard` from `hold.py`, a stand-in container port that holds every call and counts the
# ones whose connection is still open, through the test-faults `SHARD_URL` seam (`tests/capbed/README.md`).
# `front.mjs` sends N calls to one shard object and gives each up after GIVEUP ms (1,500), as the edge's hedge or a
# gone client does. Pass:
# with `abort=1` (the edge's `shard_call`) every held container call closes within 2 s; without it (a stub fetch
# left running) the bed only reports what stays open. With OLD=<dir> it serves that build instead, with no
# `enable_request_signal`, for the before reading.
#   bash tests/connbed/run.sh                 # build, serve, drive, stop
#   B=<dir> bash tests/connbed/run.sh         # reuse the build in <dir>/site
# Needs worker-build, python3 and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8860}; HP=${HP:-8861}; N=${N:-20}; GIVEUP=${GIVEUP:-1500}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0)"; exit 1; }
B=${B:-$(mktemp -d)}
site=${OLD:-$B/site}
if [ -z "${OLD:-}" ] && [ ! -f "$B/site/index.js" ]; then
  (cd "$root/workers/site" && worker-build --release --out-dir "$B/site" --features test-faults) >"$B/site.log" 2>&1 \
    || { tail -20 "$B/site.log"; exit 1; }
fi
flags='["enable_request_signal"]'
[ -n "${OLD:-}" ] && flags='[]'
python3 - "$B" "$root" "$HP" "$site" "$flags" <<'PY'
import json, sys
b, root, hp, site, flags = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], json.loads(sys.argv[5])
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
for s in sites:
    s["script"] = f"cn-site-{s['id']}"
    s["bucket"] = f"cn-packs-{s['id']}"
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker"),
           ("RATE", "RateCounter")]
json.dump({
    "name": "cn-site-0", "main": f"{site}/index.js", "compatibility_date": "2026-10-01", "compatibility_flags": flags,
    "vars": {"SITE_ID": "0", "GRAFTYARD_SITES": json.dumps(sites), "SHARD_URL": f"http://127.0.0.1:{hp}"},
    "durable_objects": {"bindings": [{"name": f"{n}_0", "class_name": c} for n, c in classes]},
    "r2_buckets": [{"binding": "BUCKET_0", "bucket_name": "cn-packs-0"}],
    "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
}, open(f"{b}/w-site.json", "w"))
json.dump({"name": "cn-front", "main": f"{root}/tests/connbed/front.mjs", "compatibility_date": "2026-10-01",
           "durable_objects": {"bindings": [{"name": "SHARD_0", "class_name": "GitShard", "script_name": "cn-site-0"}]}},
          open(f"{b}/w-front.json", "w"))
PY
setsid python3 "$here/hold.py" "$HP" 30 >"$B/hold.log" 2>&1 < /dev/null &
HOLD=$!
cd "$B" && { setsid "$W" dev --port "$P" -c "$B/w-front.json" -c "$B/w-site.json" --persist-to "$B/state" \
  >"$B/dev.log" 2>&1 < /dev/null & DEV=$!; cd - >/dev/null; }
trap 's=$?; kill -- -$DEV 2>/dev/null; kill $HOLD 2>/dev/null; exit $s' EXIT
for _ in $(seq 120); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
grep -q "Ready on" "$B/dev.log" || { tail -30 "$B/dev.log"; exit 1; }
count() { curl -s "127.0.0.1:$HP/count"; }
open_now() { count | python3 -c 'import json,sys; print(json.load(sys.stdin)["open"])'; }
ok=0
for abort in 0 1; do
  before=$(open_now)
  curl -s -m 30 "127.0.0.1:$P/?n=$N&giveup=$GIVEUP&abort=$abort" >/dev/null
  sleep 2
  after=$(open_now)
  left=$((after - before))
  echo "abort=$abort: $N calls given up at $GIVEUP ms, $left of them still open at the container 2 s later ($(count))"
  if [ "$abort" = 1 ] && [ -z "${OLD:-}" ] && [ "$left" -ne 0 ]; then echo "FAIL: an aborted call kept its container connection"; ok=1; fi
  # The stand-in ends held calls after 30 s: wait for every one before the next round.
  for _ in $(seq 40); do [ "$(open_now)" = 0 ] && break; sleep 1; done
done
if grep -qE "memory access out of bounds|RuntimeError: unreachable" "$B/dev.log"; then echo "FAIL: wasm trap in workerd's log"; ok=1; fi
exit $ok
