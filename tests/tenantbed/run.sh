#!/usr/bin/env bash
# tenantbed: managed mode's per-tenant App keys (`decisions/DECISIONS.md`, "`tenant-app-keys`"; M7-WP3) through the
# edge's and the controller's own wasm in local workerd, at $0. It reuses coldwrite's bed (`tests/coldwrite`: three
# site scripts on the site's head build, its member stand-in and front) with two edge scripts of the head build, edge 0
# with `MANAGED=on` (and `RATE_LIMITS=on`, as a managed edge runs) and edge 1 with neither, the control; a stand-in
# `graft-ops` (`OPS`) that answers `/mint` with a fake token, since the bed checks who may mint, not the token; and
# `graft-controller`'s test-faults build with `TENANT_KEYS=on`, whose `OrgSlots` draws and holds each tenant's keys.
# The front sends `/_controller/*` to the controller. `drive.mjs` seeds and checks (see its header), and runs
# `graftyard agents tenant` against the controller. Exits 1 on any other answer or a wasm trap.
#   bash tests/tenantbed/run.sh            # build site, edge, controller and the CLI, serve, drive, stop
#   B=<dir> bash tests/tenantbed/run.sh    # reuse builds already in <dir>/{site,edge,ctl}
# Needs worker-build, cargo and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite
P=${P:-8794}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$2" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
[ -f "$B/site/index.js" ] || build site site
[ -f "$B/edge/index.js" ] || build edge edge
[ -f "$B/ctl/build/index.js" ] || build controller ctl/build
cp "$root/workers/controller/entry.mjs" "$B/ctl/entry.mjs"
(cd "$root" && cargo build -q -p graftyard) || exit 1
ln -sfn "$B/site" "$B/out"
cat >"$B/ops.mjs" <<'EOF'
// The bed's `graft-ops`: `/mint` answers a fake token for the grant it was sent, as the real one answers a signed one.
export default {
  async fetch(req) {
    if (new URL(req.url).pathname !== "/mint") return new Response("{}", { status: 404 });
    const g = await req.json();
    return Response.json({ token: `ghs_bed_${g.installation}_${Date.now()}`, expires_at: Date.now() + 3600000, jti: "bed" });
  },
};
EOF
python3 - "$cw" "$B" "$root" <<'PY' || exit 1
import json, sys
cw, b, root = sys.argv[1:]
def edit(text, old, new):
    assert text.count(old) == 1, f"not found once: {old!r}"
    return text.replace(old, new)
s = open(f"{cw}/site.mjs").read()
s = edit(s, "export const { Registry, GitShard,", "export const { RateCounter, Registry, GitShard,")
open(f"{b}/site.mjs", "w").write(s)
d = open(f"{cw}/driver.mjs").read()
d = edit(d, '    if (url.pathname === "/mk") return env.SITE0.fetch(req);\n',
         '    if (url.pathname === "/mk") return env.SITE0.fetch(req);\n'
         '    if (url.pathname.startsWith("/_controller/")) return env.CTL.fetch(req);\n'
         '    url.hostname = "cw.example";\n'
         '    req = new Request(url, req);\n')
open(f"{b}/driver.mjs", "w").write(d)
json.dump({"name": "tb-ops", "main": f"{b}/ops.mjs", "compatibility_date": "2026-10-01"}, open(f"{b}/w-ops.json", "w"))
json.dump({"name": "tb-controller", "main": f"{b}/ctl/entry.mjs", "compatibility_date": "2026-10-01",
           "version_metadata": {"binding": "VERSION"}, "vars": {"TENANT_KEYS": "on"},
           "durable_objects": {"bindings": [{"name": "TASKBOX", "class_name": "TaskBox"},
                                            {"name": "ORGSLOTS", "class_name": "OrgSlots"}]},
           "migrations": [{"tag": "v1", "new_sqlite_classes": ["TaskBox", "OrgSlots"]}]},
          open(f"{b}/w-ctl.json", "w"))
r = open(f"{cw}/run.sh").read()
r = edit(r, '("BROKER", "RunnerBroker")]', '("BROKER", "RunnerBroker"), ("RATE", "RateCounter")]')
r = edit(r, '+ [{"binding": f"EDGE{n}", "service": f"cw-edge-{n}"} for n in range(edges)]},',
         '+ [{"binding": f"EDGE{n}", "service": f"cw-edge-{n}"} for n in range(edges)]\n'
         '                       + [{"binding": "CTL", "service": "tb-controller"}]},')
r = edit(r, '"LOGINS": "{}"},', '"LOGINS": "{}", **({"MANAGED": "on", "RATE_LIMITS": "on"} if n == 0 else {})},')
r = edit(r, '        "r2_buckets": buckets,\n    }, open(f"{b}/w-edge{n}.json", "w"))',
         '        "r2_buckets": buckets, "services": [{"binding": "OPS", "service": "tb-ops"}],\n'
         '    }, open(f"{b}/w-edge{n}.json", "w"))')
r = edit(r, 'write("BED_TOKEN=cw-bed\\n")', 'write("BED_TOKEN=cw-bed\\nSTATUS_TOKEN=tb-status\\n")')
r = edit(r, 'for n in $(seq 0 $((EDGES - 1))); do cfgs+=(-c "$B/w-edge$n.json"); done',
         'for n in $(seq 0 $((EDGES - 1))); do cfgs+=(-c "$B/w-edge$n.json"); done\ncfgs+=(-c "$B/w-ops.json" -c "$B/w-ctl.json")')
r = edit(r, 'here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)', f"here={cw}; root={root}")
r = edit(r, 'B=${B:-$(mktemp -d)}; cp "$here"/site.mjs "$here"/driver.mjs "$B/"', 'B=${B:-$(mktemp -d)}')
open(f"{b}/bed.sh", "w").write(r)
PY
rm -rf "$B/state" "$B/seed.json"
P=$P B=$B EDGES=2 KEEP=1 bash "$B/bed.sh" >"$B/bed.log" 2>&1; tail -3 "$B/bed.log"
pid=$(pgrep -f -n "wrangler dev --port $P ")
stop() { [ -n "$pid" ] && { kill -- -"$pid" 2>/dev/null || kill "$pid" 2>/dev/null; }; }
trap stop EXIT
[ -f "$B/seed.json" ] || { tail -30 "$B/dev.log"; echo "the bed did not seed"; exit 1; }
GRAFTYARD_BIN=$root/target/debug/graftyard node "$here/drive.mjs" "http://127.0.0.1:$P" "$B"; r=$?
n=$(grep -c 'out of bounds\|RuntimeError' "$B/dev.log")
echo "wasm traps: $n"; [ "$n" = 0 ] || r=1
echo "tenantbed: $([ $r = 0 ] && echo PASS || echo FAIL)"
[ $r = 0 ]
