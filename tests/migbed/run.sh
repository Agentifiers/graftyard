#!/usr/bin/env bash
# migbed: M7-WP6 piece 2b's REST `/migrations` in local workerd, at $0 (`decisions/DECISIONS.md`, "`rest-migrations`").
# capbed's bed (three site scripts of the site's own build with test-faults, each serving its `GitShard`s from a local
# `shard-server` through the `SHARD_URL` seam) and one edge of the edge's own build with test-faults and
# `GRAFTYARD_MIGRATIONS=1`, its `BUCKET_<n>` local R2 buckets. `seed.mjs` makes org `m7x`, its admin `m7xa`, member
# `m7xm` and outside user `m7xo` with PATs, and repositories `m7x/one`, `m7x/two` and `m7xa/own` with git history.
# `driver.py` is the hosted row's driver, run here against the bed (its docstring lists the checks).
# importbed: FORMATS=<list>->edge FORMATS_ENABLED;SITE_VARS=<json>+vars;EDGE_VARS=<json>+edge vars;
# DRIVER=<cmd> <front> <bed dir>;no seed/driver;
# RUN_KEY=1 adds a local RUN_SERVICE_KEY secret to the sites
#   bash tests/migbed/run.sh                 # build, serve, seed, drive, stop
#   B=<dir> bash tests/migbed/run.sh         # reuse builds in <dir>/{site,edge}
# Needs worker-build, go, git, python3, cargo (the driver's re-import test) and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8796}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}; SP=${SP:-8850}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0)"; exit 1; }
B=${B:-$(mktemp -d)}; cp "$here"/site.mjs "$here"/front.mjs "$B/"
for w in site edge; do
  if [ ! -f "$B/$w/index.js" ]; then
    (cd "$root/workers/$w" && worker-build --release --out-dir "$B/$w" --features test-faults) >"$B/$w.log" 2>&1 \
      || { tail -20 "$B/$w.log"; exit 1; }
  fi
done
(cd "$root/containers/git/server" && go build -o "$B/shard-server" .) || exit 1

ln -sfn "$B/site" "$B/out"
pids=()
for s in 0 1 2; do
  mkdir -p "$B/data$s"
  GRAFT_DATA="$B/data$s" GRAFT_LISTEN="127.0.0.1:$((SP + s))" "$B/shard-server" >"$B/shard$s.log" 2>&1 &
  pids+=($!)
done
python3 - "$B" "$root" "$SP" <<'PY'
import json, os, sys
b, root, sp = sys.argv[1], sys.argv[2], int(sys.argv[3])
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
for s in sites:
    s["script"] = f"mb-site-{s['id']}"
    s["bucket"] = f"mb-packs-{s['id']}"
genesis = json.load(open(f"{root}/tests/m1/wp7/genesis.json"))["placements"]
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker"),
           ("RATE", "RateCounter")]
buckets = [{"binding": f"BUCKET_{t['id']}", "bucket_name": t["bucket"]} for t in sites]
formats = os.environ.get("FORMATS") or "32.1,32.4,32.5,32.6,32.7,32.9,16.2,17.2,18.2,20.1,32.10,18.4,32.8,32.12,32.14,18.3,17.6,32.13,20.2,18.12,20.9,32.29"
json.dump({"name": "mb-front", "main": f"{b}/front.mjs", "compatibility_date": "2026-10-01",
           "services": [{"binding": "SITE0", "service": "mb-site-0"}, {"binding": "EDGE", "service": "mb-edge"}]},
          open(f"{b}/w-front.json", "w"))
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/site.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(sites), "GRAFTYARD_GENESIS": json.dumps(genesis),
                 "SHARD_URL": f"http://127.0.0.1:{sp + me}", **json.loads(os.environ.get("SITE_VARS") or "{}")},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t['id']}", "class_name": c, **({} if t["id"] == me else {"script_name": t["script"]})}
            for n, c in classes for t in sites]},
        "r2_buckets": buckets,
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
        **({"secrets_store_secrets": [{"binding": "RUN_SERVICE_KEY", "store_id": "mb", "secret_name": "run"}]}
           if os.environ.get("RUN_KEY") else {}),
    }, open(f"{b}/w-site{me}.json", "w"))
v = {"PLAN": "pro", "SSH_OPTION": "off", "EDGE_CAP_BYTES": "80000000", "FORMATS_ENABLED": formats,
     "PART_BYTES": "5242880", "HOST": "mb.example", "GRAFTYARD_SITES": json.dumps(sites),
     "GRAFTYARD_GENESIS": json.dumps(genesis), "LOGINS": "{}", "GRAFTYARD_MIGRATIONS": "1",
     **json.loads(os.environ.get("EDGE_VARS") or "{}")}
json.dump({
    "name": "mb-edge", "main": f"{b}/edge/index.js", "compatibility_date": "2026-10-01", "vars": v,
    "durable_objects": {"bindings": [{"name": f"{c}_{t['id']}", "class_name": k, "script_name": t["script"]}
                                     for c, k in classes for t in sites]},
    "r2_buckets": buckets,
}, open(f"{b}/w-edge.json", "w"))
open(f"{b}/.dev.vars", "w").write("BED_TOKEN=mb-bed\n")
open(f"{b}/bed.token", "w").write("mb-bed\n")
PY
# RUN_KEY=1: a local Secrets Store secret `RUN_SERVICE_KEY` for the sites, so `ActionsTrigger` can create runs.
if [ -n "${RUN_KEY:-}" ]; then
  python3 -c 'import os; print(os.urandom(32).hex(), end="")' |
    "$W" secrets-store secret create mb --name run --scopes workers --persist-to "$B/state" -c "$B/w-site0.json" \
      >"$B/secret.log" 2>&1 || { cat "$B/secret.log"; exit 1; }
fi
cfgs=(-c "$B/w-front.json" -c "$B/w-site0.json" -c "$B/w-site1.json" -c "$B/w-site2.json" -c "$B/w-edge.json")
cd "$B" && { setsid "$W" dev --port $P "${cfgs[@]}" --persist-to "$B/state" >"$B/dev.log" 2>&1 & DEV=$!; cd - >/dev/null; }
stop() { kill -- -$DEV 2>/dev/null; wait $DEV 2>/dev/null; kill "${pids[@]}" 2>/dev/null; }
[ -z "${KEEP:-}" ] && trap 's=$?; stop; exit $s' EXIT
for _ in $(seq 120); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
grep -q "Ready on" "$B/dev.log" || { tail -30 "$B/dev.log"; exit 1; }
echo "bed up on $P in $B"
F=http://127.0.0.1:$P
if [ -n "${DRIVER:-}" ]; then
  eval "$DRIVER \"\$F\" \"\$B\""; ok=$?
else
  node "$here/seed.mjs" "$F" "$B/bed.token" "$B" --mk || { tail -30 "$B/dev.log"; exit 1; }
  [ -n "${KEEP:-}" ] && { echo "KEEP: dev pid $DEV, shard servers ${pids[*]}"; exit 0; }
  python3 "$here/driver.py" "$F" "$B"; ok=$?
fi
if grep -qE "memory access out of bounds|RuntimeError: unreachable" "$B/dev.log"; then echo "FAIL: wasm trap in workerd's log"; ok=1; fi
[ -n "${DRIVER:-}" ] && [ -n "${KEEP:-}" ] && { echo "KEEP: dev pid $DEV, shard servers ${pids[*]}"; exit $ok; }
exit $ok
