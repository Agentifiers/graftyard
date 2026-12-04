#!/usr/bin/env bash
# The edge's own build answers in local workerd without a wasm trap: builds workers/edge (test-faults, or the product
# build with PRODUCT=1), serves it with the test install's vars and no bindings, and sends a REST read, a git
# advertisement and a git fetch. With no members bound every one answers an HTTP status (503 or 404); a trap answers 500
# with "memory access out of bounds" in workerd's log. mt16's first edge (c3952949, `beside`) overflowed wasm's 1 MiB
# stack on every request, which no native test, clippy or the edgebed (which builds only `graftyard_git`) saw.
# Exits 1 on any 500 or trap. Run from the repository root.
set -uo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd); P=${P:-8798}; W=$root/tests/m0/node_modules/.bin/wrangler
B=$(mktemp -d)
feat=(--features test-faults); [ -n "${PRODUCT:-}" ] && feat=()
cd "$root/workers/edge" && worker-build --release --out-dir "$B/out" "${feat[@]}" >"$B/build.log" 2>&1 \
  || { tail -20 "$B/build.log"; exit 1; }
python3 - "$B" "$root" <<'PY'
import json, os, sys
b, root = sys.argv[1], sys.argv[2]
# The test install's sites and genesis, as tests/m1/integ/deploy-edge.mjs writes them, with no bindings: every member,
# bucket and Cache API call fails, which is the cold path a new isolate takes before any read answers.
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))
genesis = json.load(open(f"{root}/tests/m1/wp7/genesis.json"))["placements"]
json.dump({"name": "edgeboot", "main": f"{b}/out/index.js", "compatibility_date": "2026-10-01",
           "vars": {"PLAN": "pro", "SSH_OPTION": "off", "EDGE_CAP_BYTES": "80000000", "FORMATS_ENABLED": "32.1",
                    "PART_BYTES": "5242880", "HOST": "edgeboot.example", "GRAFTYARD_SITES": json.dumps(sites),
                    "GRAFTYARD_GENESIS": json.dumps(genesis), "LOGINS": "{}"}},
          open(f"{b}/wrangler.json", "w"))
# actions-artifacts' gzip check (below): a local R2 bucket the edge's `/_bed/gzip` stores into, and a front that reaches
# the edge over a service binding and passes its answer on as graft-front does (`workers/front/src/lib.rs`, `fetch`).
w = json.load(open(f"{b}/wrangler.json"))
w["r2_buckets"] = [{"binding": "BED_ARTIFACTS", "bucket_name": "edgeboot-artifacts"}]
json.dump(w, open(f"{b}/wrangler.json", "w"))
# BF-76's v4 check (below) on test builds: the artifact routes on, and every route's run and bucket the bed's
# (`artifacts::bed_twirp`), with a job token the run service's key signs: the public half of seed [7; 32].
if not os.environ.get("PRODUCT"):
    w["vars"].update({"GRAFTYARD_ARTIFACTS": "1", "GRAFTYARD_BED_TWIRP": "1",
                      "RUN_SERVICE_PUBLIC": "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"})
    json.dump(w, open(f"{b}/wrangler.json", "w"))
open(f"{b}/front.js", "w").write(
    "export default { async fetch(req, env) { const r = await env.EDGE.fetch(req);"
    " return new Response(r.body, { status: r.status, headers: r.headers }); } }\n")
json.dump({"name": "edgeboot-front", "main": f"{b}/front.js", "compatibility_date": "2026-10-01",
           "services": [{"binding": "EDGE", "service": "edgeboot"}]}, open(f"{b}/front.json", "w"))
open(f"{b}/.dev.vars", "w").write("BED_TOKEN=edgeboot-bed\n")
# F291's check (below): the edge with `SLO_STREAM` bound to a worker whose `send` logs the running sum of the counts
# it got, as a Basin Pipelines stream binding takes rows.
w = json.load(open(f"{b}/wrangler.json"))
w["name"] = "edgeboot-slo-edge"
w["services"] = [{"binding": "SLO_STREAM", "service": "edgeboot-slo"}]
json.dump(w, open(f"{b}/slo-edge.json", "w"))
open(f"{b}/slo.js", "w").write(
    "import { WorkerEntrypoint } from 'cloudflare:workers';\nlet sum = 0;\n"
    "export default class extends WorkerEntrypoint { async fetch() { return new Response(String(sum)); }"
    " async send(rows) { for (const r of rows) sum += r.total; console.log(`slo counts sent ${sum}`); } }\n")
json.dump({"name": "edgeboot-slo", "main": f"{b}/slo.js", "compatibility_date": "2026-10-01"},
          open(f"{b}/slo.json", "w"))
PY
"$W" dev --port $P -c "$B/wrangler.json" >"$B/dev.log" 2>&1 & DEV=$!
trap 'kill $DEV 2>/dev/null; wait $DEV 2>/dev/null; rm -rf "$B"' EXIT
for _ in $(seq 90); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
ok=1
# The bed token and `x-graft-link` (test-faults) give each git request a cold isolate's link guess, so it takes
# `beside`'s path: the guessed resolve and the gate's rows read beside the front. The product build has neither, and
# takes a cold resolve with no guess.
hdr=(-H 'git-protocol: version=2')
[ -z "${PRODUCT:-}" ] && hdr+=(-H "x-bed-token: edgeboot-bed" -H "x-graft-link: 7,3")
# The Actions OIDC issuer's discovery document answers with no token, and its JWKS answers 503 with no site bound,
# never the run service's 401 (actions-oidc).
c=$(curl -s -m 30 -o "$B/body" -w '%{http_code}' "http://127.0.0.1:$P/_services/token/.well-known/openid-configuration")
echo "GET openid-configuration: $c $(head -c 100 "$B/body")"
{ [ "$c" = 200 ] && grep -q '"jwks_uri":"https://edgeboot.example/_services/token/.well-known/jwks"' "$B/body"; } || { echo "  FAIL: discovery"; ok=0; }
c=$(curl -s -m 30 -o "$B/body" -w '%{http_code}' "http://127.0.0.1:$P/_services/token/.well-known/jwks")
echo "GET jwks: $c"; [ "$c" = 503 ] || { echo "  FAIL: jwks with no site is not 503"; ok=0; }
# AM3-WP4: the session page (on the install's host) and `/log` reach their own routes, which answer 503 while
# FormatsEnable has not enabled 32.12, never a 500, a trap, or git's fallback.
for p in "/o/r/_graftyard/sessions/0e6a1b2c-0000-4000-8000-000000000001" \
  "/api/graftyard/v1/repos/o/r/tasks/0e6a1b2c-0000-4000-8000-000000000001/log"; do
  c=$(curl -s -m 30 -o "$B/body" -w '%{http_code}' -H 'host: edgeboot.example' -H 'accept: application/json' \
    "http://127.0.0.1:$P$p")
  echo "GET $p: $c $(head -c 120 "$B/body" | tr -d '\n')"
  { [ "$c" = 503 ] && grep -q 'need[s]* record format 32.12' "$B/body"; } || { echo "  FAIL: want the route's 32.12 503"; ok=0; }
done
reqs=("/api/v3/repos/o/r" "/api/v3/repos/o/r/pulls?state=all&per_page=5" "/api/v3/repos/o/r/issues/1" \
  "/api/v3/repos/o/r/issues/1/comments" "/api/v3/repos/o/r/issues/comments?sort=updated" \
  "/api/v3/repos/o/r/issues/events" "/api/v3/repos/o/r/issues/1/timeline" "/api/graftyard/v1/release/entries?after=0" "/o/r.git/info/refs?service=git-upload-pack" \
  "/o/r.git/git-upload-pack" "PATCH /api/v3/repos/o/r/issues/1" "PATCH /api/v3/repos/o/r/issues/comments/1" "DELETE /api/v3/repos/o/r/issues/comments/1" \
  "PUT /api/v3/repos/o/r/issues/1/lock" "DELETE /api/v3/repos/o/r/issues/1/lock" "/api/v3/repos/o/r/issues/1/assignees/o" \
  "/api/v3/repos/o/r/labels/bug" "PATCH /api/v3/repos/o/r/labels/bug" "DELETE /api/v3/repos/o/r/labels/bug" \
  "/api/v3/repos/o/r/assignees/o" "POST /api/v3/repos/o/r/forks" "/api/v3/repos/o/r/forks" \
  "/api/v3/repos/o/r/milestones" "/api/v3/repos/o/r/milestones/1" \
  "/api/v3/repos/o/r/milestones/1/labels" "POST /api/v3/repos/o/r/milestones" "PATCH /api/v3/repos/o/r/milestones/1" \
  "DELETE /api/v3/repos/o/r/milestones/1" \
  "/api/graftyard/v1/admin/accounts/o" "POST /api/graftyard/v1/admin/repos/o/r/undelete" \
  "POST /api/graftyard/v1/admin/repos/o/r/unlock" "/api/graftyard/v1/admin/repos/o/r/audit" \
  "POST /api/graftyard/v1/repos/o/r/insights")
# With no member bound, each lookup here waits out LOOKUP_FOR (20 s) before its 503, so the requests go out together and
# are checked in order after: one after another they took about 10 minutes of the CI job. Together they queue on the
# isolate's shared read wait (`rcwait`) and some answer after 30 s, so curl allows 90 s: a hang is still 000.
pids=()
for i in "${!reqs[@]}"; do
  p=${reqs[$i]}
  m=GET; case "${p##*/}" in git-upload-pack|comments) m=POST;; esac
  # A request written "METHOD path" names its method: F141's issue PATCH, through its 32.33 gate, and F137's comment
  # edit and delete, the lock, through 32.35's (both off here: 404, never a trap); AM3-WP2a's forks, through the
  # repository's read gate (no member bound: 503, never a trap). M7-WP13's site-admin routes ask a token (401), as
  # AM4-WP2's insights write does.
  case "$p" in *" "*) m=${p%% *}; p=${p#* };; esac
  curl -s -m 90 -X $m -D "$B/h$i" -o "$B/body$i" -w '%{http_code}' "${hdr[@]}" "http://127.0.0.1:$P$p" >"$B/code$i" & pids+=($!)
done
wait "${pids[@]}"
for i in "${!reqs[@]}"; do
  p=${reqs[$i]}; m=GET; case "${p##*/}" in git-upload-pack|comments) m=POST;; esac
  case "$p" in *" "*) m=${p%% *}; p=${p#* };; esac
  c=$(cat "$B/code$i"); st=$(grep -i '^server-timing' "$B/h$i" | tr -d '\r')
  echo "$m $p: $c $(head -c 100 "$B/body$i" | tr -d '\n') | ${st:0:220}"
  { [ "$c" = 500 ] || [ "$c" = 000 ]; } && ok=0
  # A git request on test-faults must have taken the guess and started the rows beside the front.
  if [ -z "${PRODUCT:-}" ] && [ "${p#/o/r.git}" != "$p" ]; then
    grep -q 'resolve_guess;dur=2' <<<"$st" && grep -q 'beside_rows;dur=' <<<"$st" \
      || { echo "  FAIL: no cold-guess path (resolve_guess 2 and beside_rows)"; ok=0; }
  fi
done
# M7-WP13's `rest:enterprise-admin`, on the install's host so the API serves it: 404 as before while Identity 0x14.9 is
# not enabled (this install enables 32.1 only), never a 500 or a trap.
for r in "PUT /users/o/suspended" "DELETE /users/o/suspended" "POST /admin/users" "PATCH /admin/users/o" \
  "DELETE /admin/users/o" "POST /admin/users/o/authorizations" "DELETE /admin/users/o/authorizations" \
  "POST /admin/organizations" "PATCH /admin/organizations/o"; do
  m=${r%% *}; p=${r#* }
  c=$(curl -s -m 30 -X $m -o "$B/body" -w '%{http_code}' -H 'host: edgeboot.example' -H 'accept: application/json' \
    "http://127.0.0.1:$P/api/v3$p")
  echo "$m /api/v3$p: $c $(head -c 100 "$B/body" | tr -d '\n')"
  [ "$c" = 404 ] || { echo "  FAIL: want 404 before 0x14.9"; ok=0; }
done
# M7-WP6 piece 2b's `rest:migrations`, and its archive download: 404 as before while `GRAFTYARD_MIGRATIONS` is unset,
# never a 500 or a trap.
for r in "GET /api/v3/orgs/o/migrations" "POST /api/v3/orgs/o/migrations" "GET /api/v3/orgs/o/migrations/1" \
  "GET /api/v3/orgs/o/migrations/1/archive" "DELETE /api/v3/orgs/o/migrations/1/archive" \
  "DELETE /api/v3/orgs/o/migrations/1/repos/r/lock" "GET /api/v3/orgs/o/migrations/1/repositories" \
  "GET /api/v3/user/migrations" "POST /api/v3/user/migrations" "GET /api/v3/user/migrations/1/archive" \
  "GET /api/v3/user/migrations/1/repositories" "GET /_services/migration/100/1/00000000000000000000000000000000"; do
  m=${r%% *}; p=${r#* }
  c=$(curl -s -m 30 -X $m -o "$B/body" -w '%{http_code}' -H 'host: edgeboot.example' -H 'accept: application/json' \
    "http://127.0.0.1:$P$p")
  echo "$m $p: $c $(head -c 100 "$B/body" | tr -d '\n')"
  [ "$c" = 404 ] || { echo "  FAIL: want 404 while GRAFTYARD_MIGRATIONS is unset"; ok=0; }
done
# BF-85's retention hook: a product edge refuses `x-graft-test-retain-ms` with 400 before any read, so a driver pointed
# at it never deletes for 90 days by mistake; a test-faults edge takes it with the bed token and goes on (401 here, no
# token for the delete itself).
c=$(curl -s -m 30 -X DELETE -o "$B/body" -w '%{http_code}' -H 'x-bed-token: edgeboot-bed' \
  -H 'x-graft-test-retain-ms: 86400000' "http://127.0.0.1:$P/api/graftyard/v1/admin/accounts/o")
echo "DELETE /api/graftyard/v1/admin/accounts/o with x-graft-test-retain-ms: $c $(head -c 100 "$B/body" | tr -d '\n')"
if [ -n "${PRODUCT:-}" ]; then
  { [ "$c" = 400 ] && grep -q 'test-faults header' "$B/body"; } || { echo "  FAIL: a product edge must refuse it"; ok=0; }
else
  [ "$c" = 401 ] || { echo "  FAIL: a test-faults edge takes it and asks a token"; ok=0; }
fi
# LM-3: the controller-count route stores nothing without a graftyard-agent App JWT: no token, or one that names no
# App, is 401 before any read (`release::errors`, `ident::graftyard_agent`).
for auth in "" "Bearer not.a.jwt"; do
  for m in POST GET; do
    c=$(curl -s -m 30 -X $m -o /dev/null -w '%{http_code}' ${auth:+-H "authorization: $auth"} \
      -H 'content-type: application/json' --data-binary '{"counts":{"versions":{},"threw":0,"unversioned":{"answers":0,"fivexx":0}}}' \
      "http://127.0.0.1:$P/api/graftyard/v1/release/errors?since=0")
    echo "$m /api/graftyard/v1/release/errors (${auth:-no token}): $c"
    [ "$c" = 401 ] || { echo "  FAIL: want 401"; ok=0; }
  done
done
# actions-artifacts: a stored gzip body leaves the edge byte for byte with its Content-Length, through a front's
# service binding, as a gzipped artifact file must reach `download-artifact`, which gunzips it once. With workerd's
# default `encodeBody` the edge's answer was gzipped again: 307,964 B stored, 308,077 B chunked (`decisions/DECISIONS.md`,
# "`actions-artifacts`"). Test builds only: the route is `/_bed/gzip`.
if [ -z "${PRODUCT:-}" ]; then
  FP=$((P + 1))
  "$W" dev --port $FP -c "$B/front.json" -c "$B/wrangler.json" >"$B/front.log" 2>&1 & FRONT=$!
  trap 'kill $DEV $FRONT 2>/dev/null; wait $DEV $FRONT 2>/dev/null; rm -rf "$B"' EXIT
  for _ in $(seq 90); do grep -q "Ready on" "$B/front.log" && break; sleep 1; done
  head -c 300000 /dev/urandom | base64 >"$B/plain" && gzip -c "$B/plain" >"$B/stored.gz"
  want=$(stat -c %s "$B/stored.gz")
  c=$(curl -s -m 30 -o /dev/null -w '%{http_code}' -X PUT -H 'x-bed-token: edgeboot-bed' -H 'content-encoding: gzip' \
    --data-binary @"$B/stored.gz" "http://127.0.0.1:$FP/_bed/gzip")
  c2=$(curl -s -m 30 -D "$B/gh" -o "$B/got.gz" -w '%{http_code}' -H 'x-bed-token: edgeboot-bed' \
    -H 'accept-encoding: gzip' "http://127.0.0.1:$FP/_bed/gzip")
  len=$(grep -i '^content-length:' "$B/gh" | tr -dc 0-9)
  got=$(stat -c %s "$B/got.gz")
  echo "gzip through the front: put $c, get $c2, stored $want B, answered $got B, content-length ${len:-none}"
  { [ "$c" = 204 ] && [ "$c2" = 200 ] && cmp -s "$B/got.gz" "$B/stored.gz" && [ "$len" = "$want" ]; } \
    || { echo "  FAIL: the stored gzip did not leave the edge as stored"; ok=0; }
  # F131's REST half on the edge's own wasm: two finalized artifacts (one file gzipped as the client stores it, one
  # plain beside an empty file), each zip read back by Python's zipfile against the files' SHA-256, a one-day
  # retention, and a delete that removes one artifact's objects and row and no other's.
  head -c 250000 /dev/urandom >"$B/bin" && : >"$B/empty"
  B="$B" FP="$FP" python3 - <<'PY' || ok=0
import gzip, hashlib, io, json, os, urllib.request, zipfile
b, port = os.environ["B"], os.environ["FP"]
base = f"http://127.0.0.1:{port}/_bed/artifacts"
def call(method, q="", body=None, h=None):
    r = urllib.request.Request(f"{base}{q}", data=body, method=method, headers={"x-bed-token": "edgeboot-bed", **(h or {})})
    with urllib.request.urlopen(r, timeout=60) as a:
        return a.read()
plain, binary, empty = (open(f"{b}/{n}", "rb").read() for n in ("plain", "bin", "empty"))
z = gzip.compress(plain)
a1 = json.loads(call("PUT", "?path=one/dir/text.txt&days=1", z, {"content-encoding": "gzip", "x-file-length": str(len(plain))}))["id"]
a2 = json.loads(call("PUT", "?path=two/bin.dat", binary, {"x-file-length": str(len(binary))}))["id"]
call("PUT", "?path=two/sub/empty", empty, {"x-file-length": "0"})
rows = {r["name"]: r for r in json.loads(call("GET"))}
fail = []
day = rows["one"]["expires"] - rows["one"]["created"]
if day != 86400000 or rows["two"]["expires"] - rows["two"]["created"] != 90 * 86400000:
    fail.append(f"retention: one {day} ms, two {rows['two']['expires'] - rows['two']['created']} ms")
sha = lambda x: hashlib.sha256(x).hexdigest()
for aid, want in ((a1, {"dir/text.txt": plain}), (a2, {"bin.dat": binary, "sub/empty": empty})):
    zf = zipfile.ZipFile(io.BytesIO(call("GET", f"?zip={aid}")))
    if zf.testzip() is not None:
        fail.append(f"zip {aid}: bad CRC")
    got = {i.filename: sha(zf.read(i)) for i in zf.infolist()}
    if got != {k: sha(v) for k, v in want.items()}:
        fail.append(f"zip {aid}: {sorted(got)}")
    print(f"zip {aid}: {sorted(got)} {[i.compress_type for i in zf.infolist()]}")
call("DELETE", f"?id={a1}")
keys = json.loads(call("GET", "?keys=1"))
left = sorted({r["name"] for r in json.loads(call("GET"))})
if any("/one" in k or k.endswith(f"/a/{a1}") for k in keys) or left != ["two"] or not any("/two/" in k for k in keys):
    fail.append(f"delete: left {left}, keys {keys}")
print(f"rest artifacts: {len(keys)} objects after the delete, rows {left}")
print("  FAIL: " + "; ".join(fail) if fail else "rest artifacts ok")
raise SystemExit(1 if fail else 0)
PY
  # BF-76 head 3: the real upload-artifact v4.6.2 and download-artifact v4.3.0 bundles, with the forks' one change
  # (tests/m4/wp3/bf76/build-forks.sh), against the edge's own Twirp, block, and zip routes through the front: three
  # 8 MiB-or-less blocks staged by concurrent Put Blocks and one Put Block List, the finalize's row, a second create of
  # the name refused (v4 artifacts are immutable), the list, the signed URL's zip, and every file SHA-256 identical.
  # BF76_BUNDLES names a directory caching the two upstream bundles (up.js, down.js).
  bash "$root/tests/m4/wp3/bf76/v4bed.sh" "$B" "$FP" || { echo "  FAIL: v4 artifacts"; ok=0; }
  n=$(grep -c 'out of bounds\|RuntimeError' "$B/front.log"); [ "$n" = 0 ] || ok=0
fi
sleep 1
n=$(grep -c 'out of bounds\|RuntimeError' "$B/dev.log")
echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
# F276 (`graftyard_lookup::abort`, `decisions/DECISIONS.md`, "`abort-at-entry`"), test builds only: a JS error thrown
# through Wasm terminates the instance. The edge's abort handler logs once and marks the shim's `criticalError`, so the
# next request is served by a new instance; a workers-rs whose shim stops reinitializing at the next entry answers it
# "Module terminated" (500), and one whose handler reinitializes inside a call logs no "instance terminated" line.
if [ -z "${PRODUCT:-}" ]; then
  c=$(curl -s -m 30 -o /dev/null -w '%{http_code}' -H 'x-bed-token: edgeboot-bed' "http://127.0.0.1:$P/_bed/terminate")
  codes=""
  for _ in 1 2 3; do
    codes+=" $(curl -s -m 30 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$P/_services/token/.well-known/openid-configuration")"
  done
  sleep 1
  term=$(grep -c 'instance terminated: the next entry' "$B/dev.log"); reinit=$(grep -c 'Reinitializing Wasm application' "$B/dev.log")
  echo "terminate: $c, then$codes; handler lines $term, reinits $reinit, Module terminated $(grep -c 'Module terminated' "$B/dev.log")"
  { [ "$codes" = " 200 200 200" ] && [ "$term" = 1 ] && [ "$reinit" = 1 ] && ! grep -q 'Module terminated' "$B/dev.log"; } \
    || { echo "  FAIL: a terminated instance must be replaced at the next entry"; ok=0; }
fi
# F291: an isolate that gets no later request still sends its last counts. 30 reads, then none: within
# `SLO_FLUSH_MS` (20 s) and the `waitUntil` that waits it out, the stream must have got all 30, once each. Before F291
# the open minute went only with the reply that opened the next, so an idle isolate sent nothing.
SP=$((P + 2))
"$W" dev --port $SP -c "$B/slo-edge.json" -c "$B/slo.json" >"$B/slo.log" 2>&1 & SLO=$!
trap 'kill $DEV ${FRONT:-} $SLO 2>/dev/null; wait $DEV ${FRONT:-} $SLO 2>/dev/null; rm -rf "$B"' EXIT
for _ in $(seq 90); do grep -q "Ready on" "$B/slo.log" && break; sleep 1; done
codes=$(for _ in $(seq 30); do
  curl -s -m 30 -o /dev/null -w '%{http_code}\n' "http://127.0.0.1:$SP/_services/token/.well-known/openid-configuration"
done | sort | uniq -c | tr -s ' \n' ' ')
sleep 25
got=$(grep -o 'slo counts sent [0-9]*' "$B/slo.log" | tail -1 | tr -dc 0-9)
echo "slo stream: 30 reads ($codes), then idle 25 s: ${got:-0} counts sent"
[ "${got:-0}" = 30 ] || { echo "  FAIL: an idle isolate must send each count once"; ok=0; }
[ "$(grep -c 'out of bounds\|RuntimeError' "$B/slo.log")" = 0 ] || { echo "  FAIL: trap with SLO_STREAM bound"; ok=0; }
[ $ok = 1 ] && echo PASS || { echo FAIL; exit 1; }
