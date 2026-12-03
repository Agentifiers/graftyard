#!/usr/bin/env bash
# invitebed: M7-WP9's org invitation by email through the edge's own wasm in local workerd, at $0. It reuses
# coldwrite's bed (`tests/coldwrite`: three site scripts on the site's head build, its member stand-in and front) with
# one edge script on the head build, as signinbed does, with FORMATS_ENABLED adding Identity 0x14.5, an
# `EMAIL_REPLY_KEY` (so the edge's mail routes are on), a `GRAFTYARD_MAIL_FROM`, and a local `send_email` binding
# `EMAIL`, which writes each message it is handed to the dev log and a file. `drive.mjs` seeds and checks (see its
# header). Exits 1 on any other answer.
#   bash tests/invitebed/run.sh            # build site and edge, serve, drive, stop
#   B=<dir> bash tests/invitebed/run.sh    # reuse builds already in <dir>/{site,edge}
# Needs worker-build and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite
P=${P:-8794}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}; cp "$cw/site.mjs" "$B/"
build() { (cd "$root/workers/$1" && worker-build --release --out-dir "$B/$1" --features test-faults) >"$B/build-$1.log" 2>&1 \
  || { tail -20 "$B/build-$1.log"; exit 1; }; }
[ -f "$B/site/index.js" ] || build site
[ -f "$B/edge/index.js" ] || build edge
ln -sfn "$B/site" "$B/out"
python3 - "$cw" "$B" "$root" <<'PY' || exit 1
import secrets, sys
cw, b, root = sys.argv[1:]
def edit(text, old, new):
    assert text.count(old) == 1, f"not found once: {old!r}"
    return text.replace(old, new)
d = open(f"{cw}/driver.mjs").read()
d = edit(d, "    return env[`EDGE${n}`].fetch(req);\n",
         '    if (req.headers.get("x-cw-host")) { url.hostname = "cw.example"; '
         "return env[`EDGE${n}`].fetch(new Request(url, req)); }\n    return env[`EDGE${n}`].fetch(req);\n")
open(f"{b}/driver.mjs", "w").write(d)
r = open(f"{cw}/run.sh").read()
r = edit(r, '32.12,32.14,18.3"', '32.12,32.14,18.3,20.5"')
r = edit(r, '"LOGINS": "{}"},', '"LOGINS": "{}", "GRAFTYARD_MAIL_FROM": "notifications@cw.example"},')
r = edit(r, '        "r2_buckets": buckets,\n    }, open(f"{b}/w-edge{n}.json", "w"))',
         '        "r2_buckets": buckets, "send_email": [{"name": "EMAIL"}],\n    }, open(f"{b}/w-edge{n}.json", "w"))')
r = edit(r, 'write("BED_TOKEN=cw-bed\\n")', f'write("BED_TOKEN=cw-bed\\nEMAIL_REPLY_KEY={secrets.token_hex(32)}\\n")')
r = edit(r, 'here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)', f"here={cw}; root={root}")
r = edit(r, 'B=${B:-$(mktemp -d)}; cp "$here"/site.mjs "$here"/driver.mjs "$B/"', 'B=${B:-$(mktemp -d)}')
open(f"{b}/bed.sh", "w").write(r)
PY
rm -rf "$B/state" "$B/seed.json"
P=$P B=$B EDGES=1 KEEP=1 bash "$B/bed.sh" >"$B/bed.log" 2>&1; tail -3 "$B/bed.log"
pid=$(pgrep -f -n "wrangler dev --port $P ")
stop() { [ -n "$pid" ] && { kill -- -"$pid" 2>/dev/null || kill "$pid" 2>/dev/null; }; }
trap stop EXIT
[ -f "$B/seed.json" ] || { echo "the bed did not seed"; exit 1; }
node "$here/drive.mjs" "http://127.0.0.1:$P" "$B"; r=$?
echo "invitebed: $([ $r = 0 ] && echo PASS || echo FAIL)"
[ $r = 0 ]
