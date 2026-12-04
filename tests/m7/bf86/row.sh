#!/bin/bash
# BF-86's tenant-caps row on graft-m2b (tests/m7/bf86/caps-plan.md), on the lead's GO of 2026-12-04 with a $1 stop: a
# site day from main (the sites' 733bf271 build has no RateCounter `/hold` and `/release`), an edge day from main with
# PUSH_CAPS, the run, and the edge rolled back to its version from before the row. The sites stay on main. One step per
# call, each logged to tests/m7/raw/bf86-<tag>/<step>.log, scrubbed.
#
#   bash tests/m7/bf86/row.sh <tag> <step>
#
# Steps, in order:
#   state    the edge's and sites' versions, migration tags and plain-text vars, and m2b's day total; saves the edge's
#            version and bindings for the revert (~/.graft-bf86/), once
#   seed     bf86capa and bf86capb with a repository and a PAT each (tests/m7/bf86/seed.mjs, through the bed route)
#   probe    the Unset line's probe (tests/m7/bf86/probe.py), before the edge day and again after the revert
#   site     a site day from this tree's test-faults build (--skip-build: build it first), with every live plain-text
#            var and the shard image BF-84's site-off day carried; live_guard on the three site scripts first
#   edge     main's edge, every live var kept, PAGES and TRAFFIC kept, plus PUSH_CAPS capping bf86capa; live_guard
#            with LIVE_SETTINGS_OK=1 (F297: BF-9 left /settings stale on graft-m2b-edge)
#   run      tests/capbed/driver.py in its hosted mode: KINDS=base,onex,capped, ROUNDS=5 (ROLE=b START=<epoch s> for
#            capb's side alone, capa's clients on another machine with ROLE=a; then MERGE=1); the Throttled line reads
#            bf86capa's counter (`/_bed/push_state`, F298) for each window's bytes and the edge isolates that pushed
#   revert   `wrangler rollback` to the version `state` saved; the deployment and its bindings against the start
#   sweep    every git shard container torn down (tests/fanout/teardown.py --sweep) and the spend
#
# Deploy output stays in ~/.graft-bf86, out of the checkout. Needs CLOUDFLARE_*, CF_WORKERS_SUBDOMAIN,
# ~/.graft-m2b/{sites.json,install.toml,bed.token} and tests/m0's wrangler.
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/m7/raw/bf86-$TAG; mkdir -p "$O"
W=$HOME/.graft-bf86; mkdir -p "$W"; chmod 700 "$W"
M=$HOME/.graft-m2b
EDGE=graft-m2b-edge; EH=$EDGE.$CF_WORKERS_SUBDOMAIN.workers.dev
SITES="graft-m2b-site-a graft-m2b-site-b graft-m2b-site-c"
IMG=$(sed "s/<install-account>/$CLOUDFLARE_ACCOUNT_ID/" tests/m7/raw/bf84/image.txt)
CAP_BYTES=${CAP_BYTES:-2097152}; CAP_PUSHES=${CAP_PUSHES:-3}
STOP=${STOP:-1}
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -m 120 -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
source "$REPO/tests/fanout/live.sh"
CK=$(live_settings $EDGE 2>/dev/null | jq -r '.result.bindings[] | select(.name == "GRAFTYARD_CUSTOMER_KEY") | .text' | cut -c1-8)
scrub() { sed -E -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s#$HOME/#~/#g" \
  -e "s#$REPO/#<checkout>/#g" -e "s/${CK:-x^}[0-9a-f]*(\.\.\.)?/<customer-key>/g"; }
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
bindings() { live_settings "$1" | jq -S -c '[.result.bindings[] | {name, type} + (if .type == "plain_text" then {text} else {} end)] | sort_by(.name)'; }
tag() { api "/workers/scripts" | jq -r --arg n "$1" '.result[] | select(.id == $n) | .migration_tag // "none"'; }
cost() { PREFIX=graft-m2b python3 tests/fanout/acctcost.py "$(date -u +%Y-%m-%dT00:00:00Z)" | head -1 | jq -r '.prefix_usd // 0'; }
spend() {
  local day; day=$(cost)
  if [ -s "$W/cost.start" ]; then
    local s; s=$(cat "$W/cost.start"); local row; row=$(python3 -c "print(round($day - $s, 3))")
    echo "graft-m2b today \$$day; the row \$$row since \$$s (stop \$$STOP)"
    python3 -c "import sys; sys.exit(0 if $row < $STOP else 1)" || echo "STOP: past \$$STOP"
  else echo "graft-m2b today \$$day"; fi
}
stopped() { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; return 0; }; return 1; }
capa() { jq -r '.capa.login' "$W/seed.json"; }

case $STEP in
state)
  { echo "$(deployment $EDGE) tag $(tag $EDGE)"
    echo "  vars $(plain $EDGE | jq -c 'del(.GRAFTYARD_SITES, .FORMATS_ENABLED, .GRAFTYARD_CUSTOMER_KEY, .LOGINS) | with_entries(.value |= .[0:40])')"
    for s in $SITES; do echo "$(deployment $s) tag $(tag $s)"; echo "  vars $(plain $s | jq -c 'del(.GRAFTYARD_SITES, .GRAFTYARD_INSTALL, .GRAFTYARD_CUSTOMER_KEY)')"; done
    [ -s "$W/cost.start" ] || cost >"$W/cost.start"
    [ -s "$W/edge.version" ] || live_version $EDGE >"$W/edge.version"
    [ -s "$W/edge.bindings.json" ] || bindings $EDGE >"$W/edge.bindings.json"
    echo "revert to $EDGE $(cat "$W/edge.version"), $(jq length "$W/edge.bindings.json") bindings saved"
    echo "sites.json is the live table: $( [ "$(jq -S -c . "$M/sites.json")" = "$(live_settings $EDGE | jq -r '.result.bindings[] | select(.name == "GRAFTYARD_SITES") | .text' | jq -S -c .)" ] && echo yes || echo NO)"
    spend
  } 2>&1 | log ;;
seed)
  { node tests/m7/bf86/seed.mjs "https://$EH" "$M/bed.token" "$W"; echo "seed exit $?"; } 2>&1 | log ;;
probe)
  { python3 tests/m7/bf86/probe.py "https://$EH" "$W/seed.json"; echo "probe exit $?"; } 2>&1 | log ;;
site)
  { live_guard $SITES   # F297: stops here (exit 4) unless each site's /settings agrees with its deployed version
    stopped && exit 3
    [ -s workers/site/build/index.js ] || { echo "no site build: run worker-build --release --features test-faults in workers/site"; exit 1; }
    for s in $SITES; do echo "before $(deployment $s) tag $(tag $s)"; done
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(plain graft-m2b-site-a | jq -r \
      'to_entries[] | select(.key | test("^(SITE_ID|GRAFTYARD_INSTALL|GRAFTYARD_SITES|GRAFTYARD_CUSTOMER_KEY)$") | not) | "\(.key)=\(.value)"')
    echo "vars: ${keep[*]}"
    echo "image: $(echo "$IMG" | sed 's/@.*@/@/; s/\(sha256:.\{12\}\).*/\1.../')"
    (BED_TOKEN_FILE=$M/bed.token node workers/site/deploy.mjs "$M/sites.json" --test-faults --anchor "$M/install.toml" \
      --image "$IMG" --skip-build "${keep[@]}" >"$W/site.deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$W/site.deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -8
    for s in $SITES; do echo "after $(deployment $s) tag $(tag $s) $(plain $s | jq -c 'del(.GRAFTYARD_INSTALL, .GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)')"; done
    sleep 10; echo "GET /api/v3/meta on m2b: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-bf86/1' "https://$EH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
edge)
  { LIVE_SETTINGS_OK=1 live_guard $EDGE
    stopped && exit 3
    [ -s "$W/seed.json" ] || { echo "no seed: run the seed step"; exit 1; }
    before=$(plain $EDGE)
    echo "$before" | jq -S 'del(.GRAFTYARD_SITES)' >"$W/edge.before.json"
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
      | select(.key | test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES|HOST)$") | not)
      | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${keep[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    # PAGES and TRAFFIC as they are live; SLO_STREAM's stream was deleted (BF-9's cell day left it out as well), and
    # the revert's rollback brings the binding back.
    ae=()
    while IFS=' ' read -r n d; do ae+=("--$(echo "$n" | tr 'A-Z' 'a-z')" "$d"); done < <(live_settings $EDGE \
      | jq -r '.result.bindings[] | select(.type == "analytics_engine" and (.name == "PAGES" or .name == "TRAFFIC")) | "\(.name) \(.dataset)"')
    echo "analytics engine kept: ${ae[*]}"
    caps=$(jq -cn --arg l "$(capa)" --argjson b "$CAP_BYTES" --argjson p "$CAP_PUSHES" '{($l): {bytes: $b, pushes: $p}}')
    echo "PUSH_CAPS=$caps"
    echo "before $(deployment $EDGE)"
    (unset CARGO_TARGET_DIR; CARGO_INCREMENTAL=0 node tests/m1/integ/deploy-edge.mjs "$M/sites.json" $EDGE --test-faults \
      --anchor "$M/install.toml" --ops graft-m2b-ops "${keep[@]}" "${ae[@]}" --var "PUSH_CAPS=$caps" >"$W/edge.deploy.raw" 2>&1)
    echo "deploy exit $?"
    grep -E "Current Version|rror" "$W/edge.deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -4
    plain $EDGE | jq -S 'del(.GRAFTYARD_SITES)' >"$W/edge.after.json"
    echo "plain-text diff:"; diff "$W/edge.before.json" "$W/edge.after.json" | grep '^[<>]' | cut -c1-200
    echo "binding names added or dropped: $(jq -nc --argjson a "$(cat "$W/edge.bindings.json")" --argjson b "$(bindings $EDGE)" \
      '{added: ([$b[].name] - [$a[].name]), dropped: ([$a[].name] - [$b[].name])}')"
    echo "after $(deployment $EDGE)"
    sleep 10; echo "GET /api/v3/meta on m2b: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-bf86/1' "https://$EH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
run)
  { stopped && exit 3
    HOSTED=1 BED_TOKEN_FILE=$M/bed.token KINDS=${KINDS:-base,onex,capped} ROUNDS=${ROUNDS:-5} \
      python3 tests/capbed/driver.py "https://$EH" "$W" "$CAP_BYTES" "$CAP_PUSHES"; echo "driver exit $?"
    # ROLE=b (capa's clients on a second orb, `tests/capbed/driver.py`) writes capbed-b.json, the merge capbed.json.
    for f in "$W"/capbed*.json; do cp "$f" "$O/"; done
    spend
  } 2>&1 | log ;;
revert)
  # Two machines (ROLE=b): the edge stays capped until capa's side has written its last round. Its capbed-a.json,
  # uploaded here when its driver exits, must hold every slot, each ended before now. FORCE=1 reverts regardless.
  if [ -n "${START:-}" ] && [ -z "${FORCE:-}" ]; then
    python3 - "$W/capbed-a.json" <<'PY' || { echo "not reverted: capa's side has not reported its last round (FORCE=1 to revert anyway)"; exit 5; }
import json, sys, time
d = json.load(open(sys.argv[1]))
r = d["rounds"]
ends = [p["at"] + p["ms"] / 1000 for x in r for p in x["a"]]
print(f"capa's side: {len(r)} slots, last push ended {time.time() - max(ends):.0f} s ago" if ends else "capa: no pushes")
sys.exit(0 if len(r) == 15 and ends and max(ends) < time.time() + 10 else 1)
PY
  fi
  { v=$(cat "$W/edge.version"); echo "rollback $EDGE to $v"
    (cd tests/m0 && npx wrangler rollback "$v" --name $EDGE --message "BF-86 caps row revert" -y >"$W/edge.rollback.raw" 2>&1)
    echo "rollback exit $?"
    echo "after $(deployment $EDGE)"
    echo "bindings same as before the row: $( [ "$(bindings $EDGE)" = "$(cat "$W/edge.bindings.json")" ] && echo yes || echo NO)"
    spend
  } 2>&1 | log ;;
sweep)
  { GRAFT_EDGE=https://$EH INSTALL=graft-m2b BED_TOKEN_FILE=$M/bed.token python3 tests/fanout/teardown.py --sweep; echo "sweep exit $?"
    spend
  } 2>&1 | log ;;
*) echo "step: state seed probe site edge run revert sweep"; exit 2 ;;
esac
