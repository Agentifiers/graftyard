#!/bin/bash
# BF-84's days on graft-m2b (tests/m7/results/bf84.md), on the lead's GO with a $5 stop. In the design's binding order
# (design/DESIGN.md, "Install operations", Site day): a site day with GRAFTYARD_GC=1 and GRAFTYARD_ROLLUP=1, then the
# edge day that enables 32.53, then a site day that adds GRAFTYARD_GC_EXPIRE=1. Each keeps every live plain-text var.
#
#   bash tests/m7/wp12/days.sh spend|image|site1|edge|site2|ops|check|untrigger|siteoff
#
# - image: the git shard image, rebuilt because containers/ changed after graft-m2b's last image.
# - site1: this tree's test-faults site build, GRAFTYARD_GC=1 and GRAFTYARD_ROLLUP=1 added.
# - edge: FORMATS_ENABLED adds 32.53; PAGES and TRAFFIC (Analytics Engine) and SLO_STREAM bound (STREAM_ID).
# - site2: the same build (--skip-build), GRAFTYARD_GC_EXPIRE=1 added.
# - ops: graft-m2b-ops with the executor file $W/bf84/ops.json (the pager, the daily jobs every few minutes).
# - siteoff: the teardown site day, GRAFTYARD_GC, GRAFTYARD_GC_EXPIRE and GRAFTYARD_ROLLUP dropped.
#
# Logs go to tests/m7/raw/bf84/, scrubbed of the account, the subdomain, the store, the customer key and home paths.
set -uo pipefail
PH=${1:?phase}
REPO=$(cd "$(dirname "$0")/../../.." && pwd)
# BF84_RAW: another run's log folder (the F289/F290 rerun writes tests/m7/raw/bf84r); the image stays BF-84's.
O=$REPO/tests/m7/raw/${BF84_RAW:-bf84}; mkdir -p "$O"
# IMAGE_TAG and IMAGE_TXT: a row that rebuilds the image (the GC-on rerun needs `/compose?base=1`, F313) names its own.
IMAGE_TAG=${IMAGE_TAG:-bf84}
IMAGE_TXT=${IMAGE_TXT:-$REPO/tests/m7/raw/bf84/image.txt}
W=$HOME/.graft-m2b
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -m 120 -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
# Every live var from the deployed version, not `/settings`, which a rollback leaves behind (F297, `tests/fanout/live.sh`).
source "$REPO/tests/fanout/live.sh"
CK=$(live_settings graft-m2b-edge 2>/dev/null | jq -r '.result.bindings[] | select(.name == "GRAFTYARD_CUSTOMER_KEY") | .text' | cut -c1-8)
STORE=$(api /secrets_store/stores | jq -r '.result[] | select(.name | startswith("graft-ops-01m6")) | .id')
scrub() { sed -E -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s#$HOME/#~/#g" \
  -e "s/${STORE:-x^}/<store>/g" -e "s/${CK:-x^}[0-9a-f]*(\.\.\.)?/<customer-key>/g"; }
N=$(ls "$O" | grep -c "^day-$PH" || true)
L="$O/day-$PH$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git -C "$REPO" rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
SITES="graft-m2b-site-a graft-m2b-site-b graft-m2b-site-c"
export PATH=$HOME/.cargo/bin:$PATH CARGO_INCREMENTAL=0
spend() { python3 "$REPO/tests/fanout/m2bcost.py" 2026-12-04T00:00:00Z "$(date -u +%FT%TZ)" | jq -c '{usd, containers_usd, do_requests}'; }

# A site day from this tree: every live plain-text var of site a but the ones deploy.mjs writes, minus $DROP, plus
# the --var arguments given.
siteday() {
  local IMG; IMG=$(sed "s/<install-account>/$CLOUDFLARE_ACCOUNT_ID/" "$IMAGE_TXT"); [ -n "$IMG" ] || { echo "no image: run the image phase"; return 1; }
  for n in $SITES; do echo "before $(deployment $n) $(plain $n | jq -c 'del(.GRAFTYARD_INSTALL, .GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)')"; done
  local keep=()
  while IFS= read -r kv; do keep+=(--var "$kv"); done < <(plain graft-m2b-site-a | jq -r --arg d "${DROP:-^$}" \
    'to_entries[] | select(.key | test("^(SITE_ID|GRAFTYARD_INSTALL|GRAFTYARD_SITES|GRAFTYARD_CUSTOMER_KEY)$") | not)
     | select(.key | test($d) | not) | "\(.key)=\(.value)"')
  keep+=("$@")
  echo "vars: ${keep[*]}"
  (cd "$REPO" && BED_TOKEN_FILE=$W/bed.token node workers/site/deploy.mjs "$W/sites.json" --test-faults --anchor "$W/install.toml" \
    --image "$IMG" ${SKIP:+--skip-build} "${keep[@]}" >"$O/site-deploy.raw" 2>&1); echo "deploy exit $?"
  grep -E "Current Version|rror" "$O/site-deploy.raw" | tail -6
  for n in $SITES; do echo "after $(deployment $n) $(plain $n | jq -c 'del(.GRAFTYARD_INSTALL, .GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)')"; done
  scrub <"$O/site-deploy.raw" >"$O/site-deploy.tmp" && mv "$O/site-deploy.tmp" "$O/site-deploy-$PH.raw"; rm -f "$O/site-deploy.raw"
}

case $PH in
spend) { spend; } 2>&1 | log ;;
image)
  { bin=$(mktemp -d); printf '#!/bin/sh\nexec sudo -n docker "$@"\n' >"$bin/docker"; chmod +x "$bin/docker"
    cd "$REPO" && sudo -n docker build -q -t "graft-m1-site-gitshard-git:$IMAGE_TAG" containers/git && \
      (cd tests/m0 && WRANGLER_DOCKER_BIN="$bin/docker" npx wrangler containers push "graft-m1-site-gitshard-git:$IMAGE_TAG"); echo "push exit $?"
    sudo -n docker inspect --format '{{join .RepoDigests "\n"}}' "graft-m1-site-gitshard-git:$IMAGE_TAG" | grep -E '^registry.cloudflare.com/' | head -1 >"$O/image.txt"
    sed "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/" "$O/image.txt"; rm -rf "$bin"
  } 2>&1 | log ;;
site1) { spend; siteday --var GRAFTYARD_GC=1 --var GRAFTYARD_ROLLUP=1 --var GRAFTYARD_GC_CHAINS=${GC_CHAINS:?the row repo ids}; } 2>&1 | log ;;
site2) { spend; SKIP=1 siteday --var GRAFTYARD_GC_EXPIRE=1; } 2>&1 | log ;;
siteoff) { spend; SKIP=1 DROP='^GRAFTYARD_(GC|GC_EXPIRE|GC_CHAINS|ROLLUP)$' siteday; } 2>&1 | log ;;
edge)
  { spend; before=$(plain graft-m2b-edge); echo "$before" | jq -S 'del(.GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)' >"$O/edge-before.json"
    fmt=$(echo "$before" | jq -r .FORMATS_ENABLED); new=$fmt
    echo ",$new," | grep -q ",32.53," || new=$new,32.53
    echo "FORMATS_ENABLED adds: ${new#"$fmt"}"
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(echo "$before" | jq -r --arg f "$new" '. + {FORMATS_ENABLED: $f}
      | to_entries[] | select(.key | test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY)$") | not) | "\(.key)=\(.value)"')
    echo "before $(deployment graft-m2b-edge)"
    (cd "$REPO" && node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m2b-edge --test-faults --anchor "$W/install.toml" \
      --ops graft-m2b-ops --pages graft_m2b_pages --traffic graft_m2b_traffic --slo-stream "${STREAM_ID:?the SLO stream id}" \
      "${keep[@]}" >"$O/edge-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$O/edge-deploy.raw" | tail -4
    plain graft-m2b-edge | jq -S 'del(.GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)' >"$O/edge-after.json"
    echo "plain-text diff (only FORMATS_ENABLED may change):"; diff "$O/edge-before.json" "$O/edge-after.json" | grep '^[<>]' | cut -c1-200
    echo "bindings: $(live_settings graft-m2b-edge | jq -c '[.result.bindings[] | select(.type | test("analytics|pipelines")) | {name, type}]')"
    echo "after $(deployment graft-m2b-edge)"
    (cd "$REPO" && python3 tests/fanout/edgever.py "$O/edge-deploy.raw" graft-m2b-edge); echo "edgever exit $?"
    for f in edge-deploy.raw edge-before.json edge-after.json; do scrub <"$O/$f" >"$O/$f.tmp" && mv "$O/$f.tmp" "$O/$f"; done
  } 2>&1 | log ;;
ops)
  { spend; echo "before $(deployment graft-m2b-ops)"
    jq -c '{pages, traffic, cron, exec_every_min, daily_every_min, test_faults, scripts}' "$W/bf84/ops.json"
    (cd "$REPO" && node workers/ops/deploy.mjs graft-m2b-ops "$STORE" graft-m2b-mint-wrap-key --executor "$W/bf84/ops.json" \
      >"$O/ops-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$O/ops-deploy.raw" | tail -4
    echo "after $(deployment graft-m2b-ops) $(plain graft-m2b-ops | jq -c 'del(.GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY, .GRAFTYARD_INSTALL, .CF_ACCOUNT)')"
    echo "crons: $(api /workers/scripts/graft-m2b-ops/schedules | jq -c '[.result.schedules[]?.cron]')"
    scrub <"$O/ops-deploy.raw" >"$O/ops-deploy.tmp" && mv "$O/ops-deploy.tmp" "$O/ops-deploy.raw"
  } 2>&1 | log ;;
untrigger)
  # The ops crons off at teardown: no schedule, so neither the pager nor the daily jobs run again.
  { api /workers/scripts/graft-m2b-ops/schedules -X PUT -H 'content-type: application/json' --data '[]' | jq -c '{ok: .success, schedules: .result.schedules}'
  } 2>&1 | log ;;
check)
  { spend; for n in $SITES graft-m2b-edge graft-m2b-ops; do echo "$(deployment $n) $(plain $n | jq -c '{FORMATS_ENABLED, GRAFTYARD_GC, GRAFTYARD_GC_EXPIRE, GRAFTYARD_ROLLUP, PAGES_DATASET, TRAFFIC_DATASET, OPS_DAILY_EVERY_MIN}')"; done
  } 2>&1 | log ;;
*) echo "phase: spend image site1 edge site2 ops check untrigger siteoff"; exit 2 ;;
esac
