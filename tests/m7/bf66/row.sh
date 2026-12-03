#!/bin/bash
# BF-66 hosted on graft-m4a (`build/BUILD-PLAN.md`, M7-WP3; `decisions/DECISIONS.md`, "`rate-counter`"), the lead's GO
# of 2026-12-03: one site day from main with migration v7 (`RateCounter`), one edge day with `RATE_LIMITS=on`, the
# run (`driver.py`), and an edge day that takes `RATE_LIMITS` off again. One step per call, each logged to
# tests/m7/raw/bf66-<tag>/<step>.log, scrubbed.
#
#   bash tests/m7/bf66/row.sh <tag> <step>
#
# Steps, in order:
#   state     the scripts' versions, migration tags, crons and plain-text vars; graft-m4a's day total and the row's
#             spend against STOP (default $2, counted from `site`'s start)
#   site      a site day from SITE_TREE (its `workers/site` built with test-faults, SITE_BUILD_LOG ending "build exit 0"):
#             every live plain-text var of site a kept, the live image, `--ops`, `--audit-stream`, `--run-key` and
#             `--oidc` as they are; migration v5 -> v7 adds `RateCounter`. The crons stay cleared, as every m4a day
#             leaves them
#   edge      an edge day from EDGE_TREE with WEB: every live plain-text var kept (FORMATS_ENABLED included), plus
#             RATE=on|off (`RATE_LIMITS`). Refused unless all three sites run `site`'s versions
#   run       `driver.py`: the overshoot, the kill, the kill with its storage deleted, and the counter's latency, on
#             one anonymous key (this orb's address), through a scratch Worker `graft-m4a-ratekill` for the kills
#   sweep     every git shard container torn down (`tests/fanout/teardown.py --sweep --shardkill`) and the spend
#
# Deploy output and the vars before and after stay in ~/.graft-m4a (bf66-*), out of the checkout.
# Needs CLOUDFLARE_*, CF_WORKERS_SUBDOMAIN, ~/.graft-m4a/{sites.json,install.toml} (read back from site a's own
# vars) and tests/m0's wrangler.
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/m7/raw/bf66-$TAG; mkdir -p "$O"
W=$HOME/.graft-m4a
WD=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
SITES="graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c"
STOP=${STOP:-2}
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
STORE=$(api /secrets_store/stores | jq -r '.result[0].id')
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$STORE/<store>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" \
  -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { api "/workers/scripts/$1/settings" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
cost() { PREFIX=graft-m4a python3 tests/fanout/acctcost.py "${1:-$(date -u +%Y-%m-%dT00:00:00Z)}" | head -1 | jq -r '.prefix_usd // 0'; }
spend() {
  local day; day=$(cost)
  if [ -s "$W/bf66-cost.start" ]; then
    local s; s=$(cat "$W/bf66-cost.start")
    local row; row=$(python3 -c "print(round($day - $s, 3))")
    echo "graft-m4a today \$$day; the row \$$row since \$$s (stop \$$STOP)"
    python3 -c "import sys; sys.exit(0 if $row < $STOP else 1)" || echo "STOP: past \$$STOP"
  else
    echo "graft-m4a today \$$day"
  fi
}

case $STEP in
state)
  { for n in $SITES graft-m4a-edge; do
      echo "$(deployment $n) tag=$(api /workers/scripts | jq -r --arg n $n '.result[] | select(.id == $n) | .migration_tag')"
      echo "  crons $(api "/workers/scripts/$n/schedules" | jq -c '[.result.schedules[]?.cron]')"
      echo "  vars $(plain $n | jq -c 'del(.GRAFTYARD_SITES, .FORMATS_ENABLED) | with_entries(.value |= .[0:12])')"
    done
    echo "edge FORMATS_ENABLED: $(plain graft-m4a-edge | jq -r '.FORMATS_ENABLED | split(",") | length') formats"
    spend
  } 2>&1 | log ;;
site)
  { [ -s "$W/bf66-cost.start" ] || cost >"$W/bf66-cost.start"
    spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; exit 3; }
    grep -q "build exit 0" "${SITE_BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
    live=$(plain graft-m4a-site-a)
    VARS=()
    while IFS= read -r kv; do VARS+=(--var "$kv"); done < <(echo "$live" | jq -r 'to_entries[]
      | select(.key | test("^(SITE_ID|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY)$") | not) | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${VARS[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    app=$(api /containers/applications | jq -r '.result[] | select(.name == "graft-m4a-site-a-gitshard") | .id')
    IMG=$(api "/containers/applications/$app/instances?per_page=1000" | jq -r '[.result.instances[]? | .image] | sort | last')
    echo "image kept: ${IMG##*@}"
    stream=$(api /workers/scripts/graft-m4a-site-a/settings | jq -r '.result.bindings[] | select(.name == "AUDIT_STREAM") | .pipeline')
    [ -n "$stream" ] && [ "$stream" != null ] || { echo "no AUDIT_STREAM on site a"; exit 1; }
    for n in $SITES; do echo "before $(deployment $n)"; done
    (cd "${SITE_TREE:?}" && node workers/site/deploy.mjs "$W/sites.json" --anchor "$W/install.toml" --image "$IMG" --image-prev "$IMG" \
      --skip-build --ops graft-m4a-ops "${VARS[@]}" --audit-stream "$stream" --run-key "$STORE/graft-m4a-run-service-key" \
      --oidc "$STORE" >"$W/bf66-site-deploy.raw" 2>&1); rc=$?; echo "deploy exit $rc"
    grep -E "Current Version|rror" "$W/bf66-site-deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -6
    [ "$rc" = 0 ] && python3 tests/m4/wp3/readers.py record m4a "$(git -C "$SITE_TREE" rev-parse HEAD)" $SITES
    for n in $SITES; do
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[{"cron":"0 0 1 1 *"}]' >/dev/null
      sleep 2
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[]' | jq -c --arg n $n '{($n): .result.schedules}'
      echo "after $(deployment $n) tag=$(api /workers/scripts | jq -r --arg n $n '.result[] | select(.id == $n) | .migration_tag')"
      echo "  vars same as before: $( [ "$(plain $n | jq -S 'del(.SITE_ID)')" = "$(echo "$live" | jq -S 'del(.SITE_ID)')" ] && echo yes || echo NO)"
      echo "  RATE bindings: $(api /workers/scripts/$n/settings | jq -c '[.result.bindings[] | select(.name | startswith("RATE_")) | .name]')"
    done
    spend
  } 2>&1 | log ;;
edge)
  { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; exit 3; }
    [ -d "${WEB:?WEB, the web build}" ] || { echo "no web build at $WEB"; exit 1; }
    for n in $SITES; do
      t=$(api /workers/scripts | jq -r --arg n $n '.result[] | select(.id == $n) | .migration_tag')
      [ "$t" = v7 ] || { echo "not run: $n is at $t, not v7"; exit 3; }
    done
    before=$(plain graft-m4a-edge); echo "$before" | jq -S . >"$W/bf66-edge-before.json"
    KEEP=()
    while IFS= read -r kv; do KEEP+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
      | select(.key | test("^(RATE_LIMITS|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES)$") | not)
      | "\(.key)=\(.value)"')
    [ "${RATE:?RATE=on|off}" = on ] && KEEP+=(--var RATE_LIMITS=on)
    echo "kept as live: $(printf '%s ' "${KEEP[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    echo "edge from EDGE_TREE $(git -C "${EDGE_TREE:?}" rev-parse --short HEAD)"
    echo "before $(deployment graft-m4a-edge)"
    (cd "$EDGE_TREE" && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 \
      node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m4a-edge --test-faults --anchor "$W/install.toml" \
        --ops graft-m4a-ops --web "$WEB" "${KEEP[@]}" >"$W/bf66-edge-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$W/bf66-edge-deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -4
    plain graft-m4a-edge | jq -S . >"$W/bf66-edge-after.json"
    echo "plain-text diff (only RATE_LIMITS may change):"
    diff "$W/bf66-edge-before.json" "$W/bf66-edge-after.json" | grep '^[<>]' | grep -v GRAFTYARD_SITES | cut -c1-80
    echo "after $(deployment graft-m4a-edge)"
    echo "RATE bindings: $(api /workers/scripts/graft-m4a-edge/settings | jq -c '[.result.bindings[] | select(.name | startswith("RATE_")) | "\(.name) \(.script_name)"]')"
    sleep 10
    for p in /api/v3/meta /api/v3/user /api/v3/repos/m3org/j4; do
      echo "GET $p: $(curl -s -o /dev/null -D - "https://$WD$p" | grep -iE '^(HTTP|x-ratelimit-(limit|remaining))' | tr -d '\r' | tr '\n' ' ')"
    done
    spend
  } 2>&1 | log ;;
run)
  { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; exit 3; }
    python3 tests/m7/bf66/driver.py "https://$WD" "$O"; echo "driver exit $?"
    spend
  } 2>&1 | log ;;
sweep)
  { GRAFT_EDGE=https://$WD INSTALL=graft-m4a python3 tests/fanout/teardown.py --sweep --shardkill; echo "sweep exit $?"
    spend
  } 2>&1 | log ;;
*) echo "step: state site edge run sweep"; exit 2 ;;
esac
