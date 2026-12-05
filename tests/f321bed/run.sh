#!/usr/bin/env bash
# f321bed: OPEN-QUESTIONS F321's regression through the edge's and the site's own wasm in local workerd, at $0. It uses
# coldwrite's bed (`tests/coldwrite`: three site scripts on the site's head build, its seed) with two edge scripts, as
# tests/f201bed does: edge 0 runs the base build (BASE, default origin/main), edge 1 the head build. The site entry
# (`site.mjs`) adds one fault: the repository's bootstrap members on sites 0 and 1 refuse their first `/join`, as
# graft-m2b's did while the repository's `Names` shard was created on first use. `drive.mjs` then reads
# `GET /repos/cw/r`: the base must stay at 503 (a lone member with no config reads as a group, so `create` never runs
# again), the head must create the group on its first read and answer 200.
#   bash tests/f321bed/run.sh              # build site, base edge and head edge, serve, seed, drive, stop
#   B=<dir> bash tests/f321bed/run.sh      # reuse builds already in <dir>/{site,edge,edgehead}
# Needs worker-build, git and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite
P=${P:-8792}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}; BASE=${BASE:-origin/main}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}; cp "$cw/site.mjs" "$B/cw-site.mjs"; cp "$here/site.mjs" "$B/site.mjs"
build() { (cd "$1/workers/$2" && worker-build --release --out-dir "$B/$3" --features test-faults) >"$B/build-$3.log" 2>&1 \
  || { tail -20 "$B/build-$3.log"; exit 1; }; }
[ -f "$B/site/index.js" ] || build "$root" site site
[ -f "$B/edgehead/index.js" ] || build "$root" edge edgehead
if [ ! -f "$B/edge/index.js" ]; then
  git -C "$root" worktree add -q --detach "$B/base-tree" "$BASE" || exit 1
  CARGO_TARGET_DIR="$B/target-base" build "$B/base-tree" edge edge
  git -C "$root" worktree remove --force "$B/base-tree"; rm -rf "$B/target-base"
fi
ln -sfn "$B/site" "$B/out"
python3 - "$cw" "$B" "$root" <<'PY' || exit 1
import sys
cw, b, root = sys.argv[1:]
def edit(text, old, new):
    assert text.count(old) == 1, f"not found once: {old!r}"
    return text.replace(old, new)
d = open(f"{cw}/driver.mjs").read()
d = edit(d, 'if (url.pathname === "/mk")', 'if (url.pathname === "/mk" || url.pathname === "/refuse")')
d = edit(d, "    return env[`EDGE${n}`].fetch(req);\n",
         '    if (url.pathname.startsWith("/api/")) { url.hostname = "cw.example"; '
         "return env[`EDGE${n}`].fetch(new Request(url, req)); }\n    return env[`EDGE${n}`].fetch(req);\n")
open(f"{b}/driver.mjs", "w").write(d)
r = open(f"{cw}/run.sh").read()
r = edit(r, '"main": f"{b}/edge/index.js"', '"main": f"{b}/edge/index.js" if n == 0 else f"{b}/edgehead/index.js"')
r = edit(r, 'here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)', f"here={cw}; root={root}")
r = edit(r, 'B=${B:-$(mktemp -d)}; cp "$here"/site.mjs "$here"/driver.mjs "$B/"', 'B=${B:-$(mktemp -d)}')
open(f"{b}/bed.sh", "w").write(r)
PY
rm -rf "$B/state" "$B/seed.json"
P=$P B=$B EDGES=2 KEEP=1 bash "$B/bed.sh" >"$B/bed.log" 2>&1; tail -3 "$B/bed.log"
pid=$(pgrep -f -n "wrangler dev --port $P ")
stop() { [ -n "$pid" ] && { kill -- -"$pid" 2>/dev/null || kill "$pid" 2>/dev/null; }; }
trap stop EXIT
[ -f "$B/seed.json" ] || { echo "the bed did not seed"; exit 1; }
node "$here/drive.mjs" "http://127.0.0.1:$P" "$B" "$B/dev.log"; r=$?
echo "f321bed: $([ $r = 0 ] && echo 'base stays at 503, head creates the group again and serves' || echo FAIL)"
[ $r = 0 ]
