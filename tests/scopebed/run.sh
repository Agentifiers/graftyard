#!/usr/bin/env bash
# scopebed: BF-88 (`build/BUILD-PLAN.md`, M7-WP16), classic token scopes through the edge's own wasm in local
# workerd, at $0. It reuses coldwrite's bed (`tests/coldwrite`: three site scripts on the site's head build, its member
# stand-in and front) with one edge script on the head build, FORMATS_ENABLED adding Tokens 0x11.2 and 0x11.6, the
# repository create and delete format 32.13, SSH keys' 20.2, org Actions secrets' 18.12, the site-admin console's
# 20.9, and REST issue create's 32.29. `site.mjs` here puts each site's `GitShard` in front of one local `shard-server` (containers/git/server, built
# with go), so a push's validate gives the changed paths a workflow push is judged on. `drive.mjs` seeds an org, its
# admin, a site admin and a private repository through the edge's `/_bed/identity`, stores the BF-88 tokens, and sends
# each the row's calls (see its header). Exits 1 on any answer BF-88 does not pass.
#   bash tests/scopebed/run.sh            # build site, edge and shard-server, serve, drive, stop
#   B=<dir> bash tests/scopebed/run.sh    # reuse builds already in <dir>/{site,edge,shard-server}
# Needs worker-build, go, git and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite
P=${P:-8794}; GP=${GP:-8789}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}; cp "$here/site.mjs" "$B/"; cp "$cw/site.mjs" "$B/cw-site.mjs"
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$1" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
[ -f "$B/site/index.js" ] || build site
[ -f "$B/edge/index.js" ] || build edge
[ -x "$B/shard-server" ] || (cd "$root/containers/git/server" && go build -o "$B/shard-server" .) || exit 1
ln -sfn "$B/site" "$B/out"
python3 - "$cw" "$B" "$root" "$GP" <<'PY' || exit 1
import sys
cw, b, root, gp = sys.argv[1:]
def edit(text, old, new):
    assert text.count(old) == 1, f"not found once: {old!r}"
    return text.replace(old, new)
d = open(f"{cw}/driver.mjs").read()
d = edit(d, "    return env[`EDGE${n}`].fetch(req);\n",
         '    if (req.headers.get("x-cw-host")) { url.hostname = "cw.example"; '
         "return env[`EDGE${n}`].fetch(new Request(url, req)); }\n    return env[`EDGE${n}`].fetch(req);\n")
open(f"{b}/driver.mjs", "w").write(d)
r = open(f"{cw}/run.sh").read()
r = edit(r, '32.12,32.14,18.3"', '32.12,32.14,18.3,17.2,17.6,32.13,20.2,18.12,20.9,32.29"')
r = edit(r, '"CALL_MS": call_ms[me]}', f'"CALL_MS": call_ms[me], "SHARD_ORIGIN": "http://127.0.0.1:{gp}"}}')
r = edit(r, 'here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)', f"here={cw}; root={root}")
r = edit(r, 'B=${B:-$(mktemp -d)}; cp "$here"/site.mjs "$here"/driver.mjs "$B/"', 'B=${B:-$(mktemp -d)}')
r = edit(r, 'node "$here/seed.mjs" "$F" cw-bed "$B" || { tail -30 "$B/dev.log"; exit 1; }\n', "")
open(f"{b}/bed.sh", "w").write(r)
PY
rm -rf "$B/state" "$B/git" && mkdir -p "$B/git"
GRAFT_DATA="$B/git" GRAFT_LISTEN=127.0.0.1:$GP "$B/shard-server" >"$B/shard.log" 2>&1 & GPID=$!
P=$P B=$B EDGES=1 KEEP=1 bash "$B/bed.sh" >"$B/bed.log" 2>&1; tail -2 "$B/bed.log"
pid=$(pgrep -f -n "wrangler dev --port $P ")
stop() { kill "$GPID" 2>/dev/null; [ -n "$pid" ] && { kill -- -"$pid" 2>/dev/null || kill "$pid" 2>/dev/null; }; }
trap stop EXIT
grep -q "bed up" "$B/bed.log" || { tail -30 "$B/dev.log"; exit 1; }
node "$here/drive.mjs" "http://127.0.0.1:$P" "http://127.0.0.1:$GP"; r=$?
echo "scopebed: $([ $r = 0 ] && echo PASS || echo FAIL)"
[ $r = 0 ]
