#!/usr/bin/env bash
# capbed: BF-86's tenant-caps clause in local workerd, at $0 (`build/BUILD-PLAN.md`, M7-WP14; `decisions/DECISIONS.md`,
# "`push-caps`"): "one account pushing at 10 times its byte cap while another pushes normally". Three site scripts of
# the site's own build (test-faults) each serve their `GitShard`s from a local `shard-server` (containers/git/server)
# through the test-faults `SHARD_URL` seam, since Cloudflare Containers do not run in this orb's local workerd (README).
# Five edge scripts of the edge's own build (test-faults): 0 to 3 with `PUSH_CAPS` capping account `capa`, 4 with none.
# `seed.mjs` makes two owners, `capa` and `capb`, each with one repository and a PAT; `driver.py` pushes with real git,
# capb one 64 KiB push a second throughout, in rounds of base (capb alone), onex (capa at its cap, uncapped edge),
# capped (capa at ten times its cap through edges 0 to 3) and control (the same through edge 4, uncapped). Pass (the
# driver's docstring): capa's admitted bytes per window within the cap plus the overshoot bound, every capa refusal
# names the cap and the pusher, no capb push fails outside control, capb's push p99 capped within 20% of onex, and
# workerd logs no wasm trap. BF-86's own line, 20% of base, is the hosted row's (README).
#   bash tests/capbed/run.sh                 # build, serve, seed, drive, stop
#   B=<dir> bash tests/capbed/run.sh         # reuse builds in <dir>/{site,edge}
# Needs worker-build, go, git, python3 and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8794}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}; SP=${SP:-8840}
CAP_BYTES=${CAP_BYTES:-2097152}; CAP_PUSHES=${CAP_PUSHES:-3}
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
python3 - "$B" "$root" "$SP" "$CAP_BYTES" "$CAP_PUSHES" <<'PY'
import json, sys
b, root, sp, cap_bytes, cap_pushes = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5])
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
for s in sites:
    s["script"] = f"cb-site-{s['id']}"
    s["bucket"] = f"cb-packs-{s['id']}"
genesis = json.load(open(f"{root}/tests/m1/wp7/genesis.json"))["placements"]
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker"),
           ("RATE", "RateCounter")]
buckets = [{"binding": f"BUCKET_{t['id']}", "bucket_name": t["bucket"]} for t in sites]
formats = "32.1,32.4,32.5,32.6,32.7,32.9,16.2,17.2,18.2,20.1,32.10,18.4,32.8,32.12,32.14,18.3"
caps = json.dumps({"capa": {"bytes": cap_bytes, "pushes": cap_pushes}})
edges = 5
json.dump({"name": "cb-front", "main": f"{b}/front.mjs", "compatibility_date": "2026-10-01",
           "services": [{"binding": "SITE0", "service": "cb-site-0"}]
                       + [{"binding": f"EDGE{n}", "service": f"cb-edge-{n}"} for n in range(edges)]},
          open(f"{b}/w-front.json", "w"))
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/site.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(sites), "GRAFTYARD_GENESIS": json.dumps(genesis),
                 "SHARD_URL": f"http://127.0.0.1:{sp + me}"},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t['id']}", "class_name": c, **({} if t["id"] == me else {"script_name": t["script"]})}
            for n, c in classes for t in sites]},
        "r2_buckets": buckets,
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }, open(f"{b}/w-site{me}.json", "w"))
for n in range(edges):
    v = {"PLAN": "pro", "SSH_OPTION": "off", "EDGE_CAP_BYTES": "80000000", "FORMATS_ENABLED": formats,
         "PART_BYTES": "5242880", "HOST": "cb.example", "GRAFTYARD_SITES": json.dumps(sites),
         "GRAFTYARD_GENESIS": json.dumps(genesis), "LOGINS": "{}"}
    if n < 4:
        v["PUSH_CAPS"] = caps
    json.dump({
        "name": f"cb-edge-{n}", "main": f"{b}/edge/index.js", "compatibility_date": "2026-10-01", "vars": v,
        "durable_objects": {"bindings": [{"name": f"{c}_{t['id']}", "class_name": k, "script_name": t["script"]}
                                         for c, k in classes for t in sites]},
        "r2_buckets": buckets,
    }, open(f"{b}/w-edge{n}.json", "w"))
open(f"{b}/.dev.vars", "w").write("BED_TOKEN=cb-bed\n")
PY
cfgs=(-c "$B/w-front.json" -c "$B/w-site0.json" -c "$B/w-site1.json" -c "$B/w-site2.json")
for n in 0 1 2 3 4; do cfgs+=(-c "$B/w-edge$n.json"); done
cd "$B" && { setsid "$W" dev --port $P "${cfgs[@]}" --persist-to "$B/state" >"$B/dev.log" 2>&1 & DEV=$!; cd - >/dev/null; }
stop() { kill -- -$DEV 2>/dev/null; wait $DEV 2>/dev/null; kill "${pids[@]}" 2>/dev/null; }
[ -z "${KEEP:-}" ] && trap 's=$?; stop; exit $s' EXIT
for _ in $(seq 120); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
grep -q "Ready on" "$B/dev.log" || { tail -30 "$B/dev.log"; exit 1; }
echo "bed up on $P in $B"
F=http://127.0.0.1:$P
node "$here/seed.mjs" "$F" cb-bed "$B" || { tail -30 "$B/dev.log"; exit 1; }
[ -n "${KEEP:-}" ] && { echo "KEEP: dev pid $DEV, shard servers ${pids[*]}"; exit 0; }
ok=0
[ -z "${EARLY_ONLY:-}" ] && { python3 "$here/driver.py" "$F" "$B" "$CAP_BYTES" "$CAP_PUSHES" || ok=1; }
python3 "$here/early.py" "$F" "$B" "$CAP_PUSHES" || ok=1
CHUNKED=1 python3 "$here/early.py" "$F" "$B" "$CAP_PUSHES" || ok=1
if grep -qE "memory access out of bounds|RuntimeError: unreachable" "$B/dev.log"; then echo "FAIL: wasm trap in workerd's log"; ok=1; fi
exit $ok
