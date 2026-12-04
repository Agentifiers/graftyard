#!/bin/bash
# F160's hosted row on graft-m4a (`tests/am3/results/f160-row.md`): the plain baseline, one edge day adding exactly
# 32.38, 18.11 and 32.17 to the live formats, the App lines and the repository-create smoke (`f160.mjs`), a teardown
# that fails loudly on any running shard container, and the cost. No site day: the sites already run a8631a1e, which
# reads 32.38. One step per call, each logged to tests/am3/raw/f160-<tag>/<step>.log; the day logs under
# tests/m4/raw/wp3/f160/<tag>/.
#
#   bash tests/am3/hosted/f160-row.sh <tag> <step>
#
# Steps, in order:
#   state     every script's deployment, the edge's FORMATS_ENABLED (count, and which of 32.38, 18.11 and 32.17 it has),
#             and the row's spend against the $1.50 stop (STOP printed past it)
#   repo      `f160.mjs repo`: m3org/f160-<tag> with pull request A; the cost clock starts here
#   base      `f160.mjs base`: before the day, a user's and the App's requests as main answers them
#   edge      an edge day from TREE (the main the lead names), after a passing `base`: the live FORMATS_ENABLED (all of
#             it) plus exactly 32.38, 18.11 and 32.17. The binding diff may show only FORMATS_ENABLED gaining exactly
#             those three (EDGE DIFF otherwise, or if any was already on), and edgever must exit 0. WEB is the web
#             build's client directory, copied to /tmp/bf71web (the old copy kept as .prev)
#   site      (r1's fix forward, F167) a site day from TREE: every live GRAFTYARD_* flag kept, none added, vars diffed;
#             it records each site's build for `tests/m4/wp3/readers.py`, which `edge` checks before it adds a format
#   plain     `f160.mjs plain`, the byte comparison against `base`; app and smoke refuse to run without its PASS
#   app | smoke   `f160.mjs <line>`, refused past the stop
#   teardown  the repository deleted; the install's shard sweep with --shardkill, failing loudly on any running shard
#             container. 32.38, 18.11 and 32.17 stay enabled: gated product state, not row residue
#   cost      graft-m4a and the runner account since `repo`
#
# Needs `source tests/am1/lf13/env-m4a.sh`, CF_SECRETS_STORE_ID, CLOUDFLARE_* and CLOUDFLARE_RUNNER_*,
# CF_WORKERS_SUBDOMAIN, ~/.graft-m4a, TREE (a worktree at the main of the row), and WEB.
set -uo pipefail
: "${CF_SECRETS_STORE_ID:?export CF_SECRETS_STORE_ID, as M4-WP4 requires}"
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/am3/raw/f160-$TAG; mkdir -p "$O"
D=$REPO/tests/m4/raw/wp3/f160/$TAG; mkdir -p "$D"
WD=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
STOP=1.50
# The formats the edge day adds: F160's three by default; ADDFMT overrides it ("" for an edge day that adds none, as
# the combined day of F162, F163 and F165 may).
WANT=${ADDFMT-32.38,18.11,32.17}
SITES="graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$1" "${@:2}"; }
source "${REPO}/tests/fanout/live.sh"
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CLOUDFLARE_RUNNER_ACCOUNT_ID/<runner-account>/g" \
  -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s/$CF_SECRETS_STORE_ID/<install-store>/g" -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP\(-[0-9]*\)\?\.log$" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "$B/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -S '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add' | scrub; }
formats() { live_settings graft-m4a-edge | jq -r '.result.bindings[] | select(.name == "FORMATS_ENABLED") | .text'; }
has() { case ",$1," in *",$2,"*) echo 1 ;; *) echo 0 ;; esac; }
spend() {  # graft-m4a, and the runner account's graft-agents-m4a- and graft-runners, since `repo`
  [ -s "$O/cost.from" ] || { echo "row not started (no cost.from)"; return 0; }
  local from; from=$(date -u -d @"$(cat "$O/cost.from")" +%FT%TZ)
  a=$(PREFIX=graft-m4a python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  r=$(CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN PREFIX=graft-agents-m4a- \
    python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  h=$(CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN PREFIX=graft-runners \
    python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  echo "row since $from: graft-m4a \$$a, graft-agents-m4a- \$$r, graft-runners \$$h, total \$$(python3 -c "print(round($a + $r + $h, 3))") (stop \$$STOP)"
  python3 -c "import sys; sys.exit(0 if $a + $r + $h < $STOP else 1)" || echo "STOP: the row passed its \$$STOP stop"
}
past_stop() { spend | tee /dev/stderr | grep -q "^STOP"; }
line() {
  past_stop && { echo "not run: past the stop"; exit 3; }
  node tests/am3/hosted/f160.mjs "$1" "$O" "f160-$TAG"; echo "$1 exit $?"
}
passed() { grep -q "^VERDICT $1 PASS" "$O"/$1*.log 2>/dev/null; }

case $STEP in
state)
  { for n in $SITES graft-m4a-edge graft-m4a-ops; do echo "$(deployment $n)"; done
    f=$(formats)
    echo "FORMATS_ENABLED: $(echo "$f" | tr ',' '\n' | wc -l) formats; 32.38 $(has "$f" 32.38), 18.11 $(has "$f" 18.11), 32.17 $(has "$f" 32.17); 32.35 $(has "$f" 32.35), 32.36 $(has "$f" 32.36), 32.37 $(has "$f" 32.37)"
    spend
  } 2>&1 | log ;;
repo) { [ -s "$O/cost.from" ] || date -u +%s >"$O/cost.from"; line repo; } 2>&1 | log ;;
base) { line base; } 2>&1 | log ;;
site)
  # F167's fix forward: a site day from TREE (the named main), every live GRAFTYARD_* flag of site a kept and none
  # added (BF-76's method), each site's plain-text vars diffed before and after; any change is SITE DIFF.
  { live_guard $SITES   # F297: the live vars below come from the deployed version
    past_stop && { echo "not run: past the stop"; exit 3; }
    for n in $SITES; do plain $n >"$O/$n-before.json"; done
    sets='^GRAFTYARD_(HOST|ACTIVITY|AUDIT|APP_HOOKS|PR_TRIGGER|ACTIONS_CACHE|JOB_TOKENS|OIDC_HEAD_REF|OIDC_CLAIMS|PUSH_TRIGGER|SITES|INSTALL|CUSTOMER_KEY|GENESIS.*)$'
    extra=$(live_settings graft-m4a-site-a |
      jq -r --arg s "$sets" '[.result.bindings[] | select(.type == "plain_text" and (.name | test("^GRAFTYARD_")) and (.name | test($s) | not)) | "--var \(.name)=\(.text)"] | join(" ")')
    echo "kept as live: ${extra:-none}; added: none"
    grep -q "build exit 0" "${BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
    mkdir -p "$HOME/bf71" && cp "$BUILD_LOG" "$HOME/bf71/site-build.log"
    echo "sites from TREE $(git -C "${TREE:?}" rev-parse --short HEAD)"
    ROW=f160 CLAIMS=1 EXTRA="$extra" HOSTV=$WD bash "$REPO/tests/m4/wp3/bf74/row.sh" "$TAG/site" site
    for n in $SITES; do
      plain $n >"$O/$n-after.json"
      d=$(diff "$O/$n-before.json" "$O/$n-after.json" | grep '^[<>]' | grep -v GRAFTYARD_SITES)
      [ -z "$d" ] && echo "$n: plain-text vars unchanged" || { echo "SITE DIFF $n:"; echo "$d" | cut -c1-120; }
    done
  } 2>&1 | log ;;
# F160_BASE (r2 after r1): an earlier row's saved state, whose `base` passed, stands in for this row's.
plain) { { passed base || { [ -n "${F160_BASE:-}" ] && grep -q '"base"' "$F160_BASE"; }; } || { echo "not run: no passing base"; exit 3; }
  line plain; } 2>&1 | log ;;
app | smoke) { passed plain || { echo "not run: no passing plain"; exit 3; }; line "$STEP"; } 2>&1 | log ;;
edge)
  { live_guard graft-m4a-edge   # F297: the live vars below come from the deployed version
    past_stop && { echo "not run: past the stop"; exit 3; }
    passed base || { echo "not run: no passing base"; exit 3; }
    [ -d "${WEB:?WEB, the web build}" ] || { echo "no web build at $WEB"; exit 1; }
    before=$(formats)
    for f in ${WANT//,/ }; do [ "$(has "$before" "$f")" = 1 ] && { echo "EDGE DIFF: $f is already on; the row expects each one it adds off"; exit 1; }; done
    echo "adding: ${WANT:-none}"; echo "edge from TREE $(git -C "${TREE:?}" rev-parse --short HEAD)"
    # F167: every site's recorded build must read each format added (bf74/row.sh's edge checks it again).
    [ -z "$WANT" ] || python3 tests/m4/wp3/readers.py check m4a "$WANT" || { echo "not run: a site does not read a format the day adds (F167)"; exit 3; }
    [ -d /tmp/bf71web ] && { rm -rf /tmp/bf71web.prev; mv /tmp/bf71web /tmp/bf71web.prev; }
    cp -r "$WEB" /tmp/bf71web
    ROW=f160 ADDFMT="$WANT" HOSTV=$WD bash "$REPO/tests/m4/wp3/bf74/row.sh" "$TAG" edge
    after=$(formats)
    python3 - "$before" "$after" "$WANT" "$D/edge-before.json" "$D/edge-after.json" <<'PY'
import json, sys
before, after, add, fb, fa = sys.argv[1:]
b, a = set(before.split(",")), set(after.split(","))
want = set(filter(None, add.split(",")))
ok = a - b == want and not b - a
print(f"FORMATS_ENABLED {len(b)} -> {len(a)}: added {sorted(a - b)}, removed {sorted(b - a)}")
try:
    vb, va = json.load(open(fb)), json.load(open(fa))
    moved = sorted(k for k in set(vb) | set(va) if vb.get(k) != va.get(k) and k not in ("FORMATS_ENABLED", "GRAFTYARD_SITES"))
except FileNotFoundError:
    moved = ["(no before/after var dump: the diff is unproven)"]
print(f"other plain-text vars changed: {moved or 'none'}")
print("edge diff ok" if ok and not moved else "EDGE DIFF")
PY
  } 2>&1 | log ;;
teardown)
  { node tests/am3/hosted/f160.mjs delete "$O" "f160-$TAG"; echo "delete exit $?"
    python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -4; echo "sweep exit ${PIPESTATUS[0]}"
  } 2>&1 | log
  for f in "$D"/*.json "$D"/*.raw "$D"/*/*.raw "$D"/*/*.log; do [ -f "$f" ] && { scrub <"$f" >"$f.s" && mv "$f.s" "$f"; }; done
  if grep -q "SWEEP FAILED\|delete exit [^0]\|sweep exit [^0]" "$L"; then echo "FAIL: teardown failed or containers left running" >&2; exit 2; fi ;;
cost) spend 2>&1 | log ;;
*) echo "step: state repo base site edge plain app smoke teardown cost"; exit 2 ;;
esac
