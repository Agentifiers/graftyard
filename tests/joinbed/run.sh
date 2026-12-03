#!/usr/bin/env bash
# joinbed: F215's join, through the site's own wasm in local workerd, at $0. One `wrangler dev` runs the three site
# scripts of the site's head build (`site.mjs`: each member's `/ping` held PING_MS and logged), placed as coldwrite's
# are. It posts one `/join` to site 0's bootstrap member of a new chain, as `graftyard_lookup::create` does, and fails
# unless the member measured both peers at once: RTT_SAMPLES pings to each, the two peers' pings overlapping in time,
# and the join taking less than one and a half single-peer measurements (one after the other takes two).
#   bash tests/joinbed/run.sh            # build the site, serve, join, stop
#   B=<dir> bash tests/joinbed/run.sh    # reuse a build already in <dir>/site
# Needs worker-build and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8795}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}; PING_MS=${PING_MS:-60}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}; cp "$here/site.mjs" "$B/joinbed-site.mjs"
if [ ! -f "$B/site/index.js" ]; then
  (cd "$root/workers/site" && worker-build --release --out-dir "$B/site" --features test-faults) >"$B/build-site.log" 2>&1 \
    || { tail -20 "$B/build-site.log"; exit 1; }
fi
ln -sfn "$B/site" "$B/out"
python3 - "$B" "$root" "$PING_MS" <<'PY'
import json, sys
b, root, ping_ms = sys.argv[1:]
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
for s in sites:
    s["script"] = f"jb-site-{s['id']}"
    s["bucket"] = f"jb-packs-{s['id']}"
genesis = json.load(open(f"{root}/tests/m1/wp7/genesis.json"))["placements"]
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
buckets = [{"binding": f"BUCKET_{t['id']}", "bucket_name": t["bucket"]} for t in sites]
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/joinbed-site.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(sites), "GRAFTYARD_GENESIS": json.dumps(genesis),
                 "PING_MS": ping_ms},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t['id']}", "class_name": c, **({} if t["id"] == me else {"script_name": t["script"]})}
            for n, c in classes for t in sites]},
        "r2_buckets": buckets,
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }, open(f"{b}/jb-site{me}.json", "w"))
PY
rm -rf "$B/state"
cd "$B" && { setsid "$W" dev --port $P -c jb-site0.json -c jb-site1.json -c jb-site2.json --persist-to "$B/state" \
  >"$B/dev.log" 2>&1 & DEV=$!; cd - >/dev/null; }
trap 'kill -- -$DEV 2>/dev/null; wait $DEV 2>/dev/null' EXIT
for _ in $(seq 120); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
grep -q "Ready on" "$B/dev.log" || { tail -30 "$B/dev.log"; exit 1; }
node - "http://127.0.0.1:$P" "$B/dev.log" "$PING_MS" <<'JS'
const [F, LOG, PING_MS] = process.argv.slice(2);
const { readFileSync } = await import("node:fs");
const SAMPLES = 20; // workers/site/src/member.rs, RTT_SAMPLES
const record = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const chain = `names:${1000 + (Date.now() % 20)}`;
const r = await (await fetch(`${F}/join1?chain=${chain}&record=${encodeURIComponent(JSON.stringify(record))}&site=0`)).json();
await new Promise((ok) => setTimeout(ok, 500));
const pings = readFileSync(LOG, "utf8").split("\n").map((l) => /jbping (\d+) (\d+) (\S+)/.exec(l)).filter(Boolean)
  .map((m) => ({ at: Number(m[1]), site: Number(m[2]), name: m[3] })).filter((p) => p.name.startsWith(`${chain}#`));
const per = [1, 2].map((s) => pings.filter((p) => p.site === s).map((p) => p.at));
const span = per.map((a) => [Math.min(...a), Math.max(...a)]);
const overlap = Math.min(span[0][1], span[1][1]) - Math.max(span[0][0], span[1][0]);
const one = SAMPLES * Number(PING_MS);
let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };
check(r.status === 200 && Array.isArray(r.body) && r.body.length === 2, `join answered ${r.status} with ${r.body?.length} RTT rows`);
check(per[0].length === SAMPLES && per[1].length === SAMPLES, `pings: ${per[0].length} to site 1, ${per[1].length} to site 2`);
check(overlap > 0, `the two peers' pings overlap by ${overlap} ms (site 1 ${span[0][0] - r.t0}..${span[0][1] - r.t0} ms, site 2 ${span[1][0] - r.t0}..${span[1][1] - r.t0} ms)`);
check(r.ms < 1.5 * one, `join took ${r.ms} ms; one peer's ${SAMPLES} pings take at least ${one} ms, both in series at least ${2 * one}`);
process.exit(bad ? 1 : 0);
JS
r=$?
echo "joinbed: $([ $r = 0 ] && echo PASS || echo FAIL)"
[ $r = 0 ]
