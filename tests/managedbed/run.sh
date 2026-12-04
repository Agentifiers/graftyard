#!/usr/bin/env bash
# managedbed: managed mode's public-service rules (`MANAGED=on`, `decisions/DECISIONS.md`, "`managed-rules`";
# `design/SHARED.md`, "Public service concerns") through the edge's own wasm in local workerd, at $0. It reuses
# coldwrite's bed (`tests/coldwrite`: three site scripts on the site's head build, its member stand-in and front) with
# two edge scripts of the head build: edge 0 with `MANAGED=on` and `RATE_LIMITS=on`, edge 1 with neither, the control.
# Both bind the `RateCounter` class (`RATE_0`), and both carry FORMATS_ENABLED with Identity 0x14.5 and an
# `EMAIL_REPLY_KEY` (signup), repository create 32.13, and the forks formats, as invitebed, scopebed and f201bed do.
# The front sets `cf-connecting-ip` from `x-bed-ip`, and its `/rate` reaches a `RateCounter` by name. `drive.mjs`
# seeds and checks (see its header). Exits 1 on any other answer or a wasm trap.
#   bash tests/managedbed/run.sh            # build site and edge, serve, drive, stop
#   B=<dir> bash tests/managedbed/run.sh    # reuse builds already in <dir>/{site,edge}
# Needs worker-build and tests/m0's wrangler. Run from the repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd); cw=$root/tests/coldwrite
P=${P:-8795}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W"; exit 1; }
B=${B:-$(mktemp -d)}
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
s = open(f"{cw}/site.mjs").read()
s = edit(s, "export const { Registry, GitShard,", "export const { RateCounter, Registry, GitShard,")
open(f"{b}/site.mjs", "w").write(s)
d = open(f"{cw}/driver.mjs").read()
d = edit(d, '    if (url.pathname === "/mk") return env.SITE0.fetch(req);\n',
         '    if (url.pathname === "/mk") return env.SITE0.fetch(req);\n'
         '    if (url.pathname.startsWith("/rate/")) { const stub = env.RATE_0.get(env.RATE_0.idFromName(url.searchParams.get("key")));\n'
         '      return stub.fetch("https://rate" + url.pathname.slice(5), { method: req.method, body: req.method === "GET" ? undefined : await req.text() }); }\n'
         '    url.hostname = "cw.example";\n'
         '    const h = new Headers(req.headers); if (h.get("x-bed-ip")) h.set("cf-connecting-ip", h.get("x-bed-ip"));\n'
         '    req = new Request(url, { method: req.method, headers: h, body: req.body, duplex: "half",\n'
         '      cf: h.get("x-bed-asn") ? { ...req.cf, asn: Number(h.get("x-bed-asn")) } : req.cf });\n')
open(f"{b}/driver.mjs", "w").write(d)
r = open(f"{cw}/run.sh").read()
r = edit(r, '("BROKER", "RunnerBroker")]', '("BROKER", "RunnerBroker"), ("RATE", "RateCounter")]')
# Identity 0x14.5 (signup's mail), repository create 32.13, and the forks formats (`workers/edge/src/forks.rs`).
r = edit(r, '32.12,32.14,18.3"', '32.12,32.14,18.3,20.5,32.13,18.16,16.4,33.1,32.34"')
r = edit(r, '"PING_MS": ping_ms[me]}', '"PING_MS": ping_ms[me], "GRAFTYARD_AUDIT": "1"}')
r = edit(r, '"LOGINS": "{}"},', '"LOGINS": "{}", "GRAFTYARD_MAIL_FROM": "notifications@cw.example",\n'
         '                 **({"MANAGED": "on", "RATE_LIMITS": "on"} if n == 0 else {})},')
r = edit(r, '        "r2_buckets": buckets,\n    }, open(f"{b}/w-edge{n}.json", "w"))',
         '        "r2_buckets": buckets, "send_email": [{"name": "EMAIL"}],\n    }, open(f"{b}/w-edge{n}.json", "w"))')
r = edit(r, 'for n in range(edges)]},', 'for n in range(edges)],\n'
         '           "durable_objects": {"bindings": [{"name": "RATE_0", "class_name": "RateCounter", "script_name": "cw-site-0"}]}},')
r = edit(r, 'write("BED_TOKEN=cw-bed\\n")', f'write("BED_TOKEN=cw-bed\\nEMAIL_REPLY_KEY={secrets.token_hex(32)}\\n")')
r = edit(r, 'here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)', f"here={cw}; root={root}")
r = edit(r, 'B=${B:-$(mktemp -d)}; cp "$here"/site.mjs "$here"/driver.mjs "$B/"', 'B=${B:-$(mktemp -d)}')
r = edit(r, 'node "$here/seed.mjs" "$F" cw-bed "$B" || { tail -30 "$B/dev.log"; exit 1; }\n', "")
open(f"{b}/bed.sh", "w").write(r)
PY
rm -rf "$B/state"
P=$P B=$B EDGES=2 KEEP=1 bash "$B/bed.sh" >"$B/bed.log" 2>&1; tail -3 "$B/bed.log"
pid=$(pgrep -f -n "wrangler dev --port $P ")
stop() { [ -n "$pid" ] && { kill -- -"$pid" 2>/dev/null || kill "$pid" 2>/dev/null; }; }
trap stop EXIT
grep -q "bed up" "$B/bed.log" || { tail -30 "$B/dev.log"; echo "the bed did not start"; exit 1; }
node "$here/drive.mjs" "http://127.0.0.1:$P" "$B"; r=$?
n=$(grep -c 'out of bounds\|RuntimeError' "$B/dev.log")
echo "wasm traps: $n"; [ "$n" = 0 ] || r=1
echo "managedbed: $([ $r = 0 ] && echo PASS || echo FAIL)"
[ $r = 0 ]
