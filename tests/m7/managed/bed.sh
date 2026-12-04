#!/usr/bin/env bash
# The managed row's rehearsal in local workerd, at $0 (`tests/m7/results/m7-wp3-managed-row-plan.md`, "Before the GO"):
# cellbed's front and cells (`tests/cellbed/run.sh`, read as text and edited here, as managedbed edits coldwrite's
# bed), with cell 1 run as the hosted cell will be:
#
# - its edge with `MANAGED=on` (`RATE_LIMITS` off, as ruled for cells), `OPS` bound to the row's `graft-ops` stand-in
#   (`ops.mjs`), its first site's `RateCounter` bound as `RATE_<site>`, and the formats repository creation and forks
#   need;
# - its sites with the `RateCounter` class, and `ratebed.mjs` bound to it (cell 1's `/rate/` path), which fills a
#   key's count as `graft-cell-ratebed` will;
# - `graft-controller`'s test-faults build with `TENANT_KEYS=on` and `STATUS_TOKEN`, its own process, as
#   `graft-cell-controller`;
# - the front's stand-in zone setting `cf-connecting-ip` from `x-bed-ip`, as Cloudflare sets it from the client.
#
# Then `driver.mjs run` with `mode: "bed"`, the same checks the hosted row runs, and `driver.mjs undo`. Exits 1 on a
# failed check, an unexpected 5xx, or a wasm trap.
#   bash tests/m7/managed/bed.sh            # build site, edge, controller and the CLI, serve, drive, stop
#   B=<dir> bash tests/m7/managed/bed.sh    # reuse builds already in <dir>/{site,edge,ctl/build}
# Needs worker-build, cargo, tests/m0's wrangler and python3's `cryptography`. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../../.." && pwd)
P=${P:-8860}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}; mkdir -p "$B"
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$2" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
[ -f "$B/site/index.js" ] || build site site
[ -f "$B/edge/index.js" ] || build edge edge
[ -f "$B/ctl/build/index.js" ] || build controller ctl/build
cp "$root/workers/controller/entry.mjs" "$B/ctl/entry.mjs"
cp "$here/ops.mjs" "$here/ratebed.mjs" "$B/"
python3 - "$root" "$B" "$P" "$here" <<'PY' || exit 1
import json, sys
root, b, port, here = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
def edit(text, old, new):
    assert text.count(old) == 1, f"not found once: {old!r}"
    return text.replace(old, new)
r = open(f"{root}/tests/cellbed/run.sh").read()
r = edit(r, 'here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite',
         f"here={root}/tests/cellbed; root={root}; cw=$root/tests/coldwrite")
# The sites export `RateCounter` and bind it, as the hosted site scripts do since migration v7.
r = edit(r, 'open(sys.argv[2], "w").write(s)',
         'open(sys.argv[2], "w").write(s.replace("export const { Registry, GitShard,", "export const { RateCounter, Registry, GitShard,", 1))')
r = edit(r, '(\"SEARCH\", \"SearchShard\"), (\"INBOX\", \"Inbox\"), (\"LOGRELAY\", \"LogRelay\"), (\"BROKER\", \"RunnerBroker\")]',
         '(\"SEARCH\", \"SearchShard\"), (\"INBOX\", \"Inbox\"), (\"LOGRELAY\", \"LogRelay\"), (\"BROKER\", \"RunnerBroker\")]\n'
         'site_classes = classes + [(\"RATE\", \"RateCounter\")]')
r = edit(r, 'for n, c in classes for t in mine]},\n        "r2_buckets": [{"binding": f"BUCKET_{t}", "bucket_name": f"{acct}-packs-{t}"} for t in mine],\n        "secrets_store_secrets": ring(i),\n        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],',
         'for n, c in site_classes for t in mine]},\n        "r2_buckets": [{"binding": f"BUCKET_{t}", "bucket_name": f"{acct}-packs-{t}"} for t in mine],\n        "secrets_store_secrets": ring(i),\n        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in site_classes]}],')
# Repository creation 32.13 and the forks formats, as managedbed's edges carry.
r = edit(r, 'formats = "32.1,32.4,32.5,32.6,32.7,32.9,16.2,17.2,18.2,20.1,32.10,18.4,32.8,32.12,32.14,18.3"',
         'formats = "32.1,32.4,32.5,32.6,32.7,32.9,16.2,17.2,18.2,20.1,32.10,18.4,32.8,32.12,32.14,18.3,32.13,18.16,16.4,33.1,32.34"')
# The front's zone sets the client's address, as Cloudflare does.
r = edit(r, '" return env.EDGE.fetch(new Request(url, req)); } };\\n"',
         '" const h = new Headers(req.headers); if (h.get(\'x-bed-ip\')) h.set(\'cf-connecting-ip\', h.get(\'x-bed-ip\'));"\n'
         '    " return env.EDGE.fetch(new Request(url, { method: req.method, headers: h, body: req.body, duplex: \'half\' })); } };\\n"')
# Cell 1's entry: `/rate/` to the row's counter access.
r = edit(r, '"export default { async fetch(req, env) { return [\'/mk\', \'/call\'].includes(new URL(req.url).pathname)"',
         '"export default { async fetch(req, env) { if (env.RATEBED && new URL(req.url).pathname.startsWith(\'/rate/\'))"\n'
         '    " return env.RATEBED.fetch(req); return [\'/mk\', \'/call\'].includes(new URL(req.url).pathname)"')
r = edit(r, '"services": [{"binding": "SITE", "service": f"{a}-site-{first}"}, {"binding": "EDGE", "service": f"{a}-edge"}]},',
         '"services": [{"binding": "SITE", "service": f"{a}-site-{first}"}, {"binding": "EDGE", "service": f"{a}-edge"}]\n'
         '                            + ([{"binding": "RATEBED", "service": "cell1-ratebed"}] if n == 1 else [])},')
# Cell 1's edge as the hosted cell's: MANAGED, OPS, and its counters.
r = edit(r, '    json.dump(edge_cfg(f"{a}-edge", a, cell_table[a], cell_genesis[a], {"GRAFTYARD_CELL": str(n)}, first),\n              open(f"{b}/w-{a}-edge.json", "w"))',
         '    e = edge_cfg(f"{a}-edge", a, cell_table[a], cell_genesis[a], {"GRAFTYARD_CELL": str(n), **({"MANAGED": "on"} if n == 1 else {})}, first)\n'
         '    if n == 1:\n'
         '        e["services"] = [{"binding": "OPS", "service": "cell1-ops"}]\n'
         '        e["durable_objects"]["bindings"] += [{"name": f"RATE_{t}", "class_name": "RateCounter", "script_name": f"{a}-site-{t}"} for t in accounts[a]]\n'
         '    json.dump(e, open(f"{b}/w-{a}-edge.json", "w"))')
r = edit(r, 'open(f"{b}/.dev.vars", "w").write("BED_TOKEN=cell-bed\\n")',
         'open(f"{b}/.dev.vars", "w").write("BED_TOKEN=cell-bed\\nSTATUS_TOKEN=mrow-status\\nRATEBED_TOKEN=mrow-rate\\n")\n'
         'json.dump({"name": "cell1-ops", "main": f"{b}/ops.mjs", "compatibility_date": "2026-10-01"}, open(f"{b}/w-ops.json", "w"))\n'
         'json.dump({"name": "cell1-ratebed", "main": f"{b}/ratebed.mjs", "compatibility_date": "2026-10-01",\n'
         '           "durable_objects": {"bindings": [{"name": "RATE", "class_name": "RateCounter", "script_name": "cell1-site-8"}]}},\n'
         '          open(f"{b}/w-ratebed.json", "w"))\n'
         'json.dump({"name": "cell-controller", "main": f"{b}/ctl/entry.mjs", "compatibility_date": "2026-10-01",\n'
         '           "version_metadata": {"binding": "VERSION"}, "vars": {"TENANT_KEYS": "on"},\n'
         '           "durable_objects": {"bindings": [{"name": "TASKBOX", "class_name": "TaskBox"}, {"name": "ORGSLOTS", "class_name": "OrgSlots"}]},\n'
         '           "migrations": [{"tag": "v1", "new_sqlite_classes": ["TaskBox", "OrgSlots"]}]}, open(f"{b}/w-ctl.json", "w"))')
r = edit(r, '  ids=$( [ $n = 1 ] && echo "8 9 10" || echo "16 17 18" ); cfgs=("w-cell$n-entry.json" "w-cell$n-edge.json")',
         '  ids=$( [ $n = 1 ] && echo "8 9 10" || echo "16 17 18" ); cfgs=("w-cell$n-entry.json" "w-cell$n-edge.json")\n'
         '  [ $n = 1 ] && cfgs+=(w-ops.json w-ratebed.json)')
r = edit(r, 'for l in "$B"/dev-*.log; do',
         'serve controller $((P + 30)) $((P + 130)) "$B/state-ctl" w-ctl.json\nfor l in "$B"/dev-*.log; do')
# The row's driver in place of cellbed's, with the bed's endpoints.
r = edit(r, 'python3 "$here/drive.py" "$B" "$root"; ok=$?',
         f'python3 - "$B" "$P" <<\'CFG\'\n'
         'import json, sys\n'
         'b, p = sys.argv[1], int(sys.argv[2])\n'
         'json.dump({"mode": "bed", "tag": "bed", "front": f"http://127.0.0.1:{p}", "cell": f"http://127.0.0.1:{p + 10}",\n'
         '           "controller": f"http://127.0.0.1:{p + 30}", "ratebed": f"http://127.0.0.1:{p + 10}",\n'
         '           "front_mk": f"http://127.0.0.1:{p + 1}", "cell_mk": f"http://127.0.0.1:{p + 10}", "front_sites": [0, 1, 2],\n'
         '           "cell_sites": [8, 9, 10], "front_bed": "cell-bed", "cell_bed": "cell-bed", "status_token": "mrow-status",\n'
         '           "ratebed_token": "mrow-rate", "out": f"{b}/run"}, open(f"{b}/row.json", "w"), indent=1)\n'
         'CFG\n'
         f'GRAFTYARD_BIN=$root/target/debug/graftyard node {here}/driver.mjs run "$B/row.json"; ok=$?\n'
         f'[ $ok = 0 ] && {{ GRAFTYARD_BIN=$root/target/debug/graftyard node {here}/driver.mjs undo "$B/row.json" || ok=1; }}')
open(f"{b}/cellbed.sh", "w").write(r)
PY
rm -rf "$B"/state* "$B/run"
P=$P B=$B bash "$B/cellbed.sh"
