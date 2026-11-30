#!/bin/bash
# BF-71's site day and edge day on graft-m4a (the lead's GO, 2026-11-25). Both keep everything BF-70 r2's days set
# (tests/m4/wp3/oidc/days.sh) and add only what BF-71 needs: the site day ships F125's member half and oidc-base-ref,
# the edge day adds GRAFTYARD_ARTIFACTS=1 and keeps the live FORMATS_ENABLED, RUN_SERVICE_PUBLIC and
# GRAFTYARD_CACHE_LIMIT.
#
#   bash tests/m4/wp3/bf71/days.sh <worktree at main> site|edge|check
#
# ROW=bf75 (BF-75 and BF-77's edge day) writes its logs under tests/m4/raw/wp3/bf75 instead; the phases are the same.
#
# `site` needs `worker-build --release --features test-faults` in the worktree's workers/site first (log in
# $HOME/bf71/site-build.log ending "build exit 0"); `edge` needs a web build in /tmp/bf71web.
set -uo pipefail
TREE=${1:?worktree}; PH=${2:?site|edge|check}
REPO=$(cd "$(dirname "$0")/../../../.." && pwd)
O=$REPO/tests/m4/raw/wp3/${ROW:-bf71}; mkdir -p "$O"
W=$HOME/.graft-m4a
STORE=${CF_SECRETS_STORE_ID:?}
IMG=registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/graft-m1-site-gitshard-git@sha256:e55ab2ad178a4d2b639bf53a3c4ca08694024e344343b2e251821368b1d21d41
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CF_SECRETS_STORE_ID/<store>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s#$HOME/#~/#g"; }
log() { { date -u +%FT%TZ; git -C "$TREE" rev-parse --short HEAD; cat; } | scrub >"$O/day-$PH.log"; cat "$O/day-$PH.log"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
vars() { api "/workers/scripts/$1/settings" | jq -c '[.result.bindings[] | select(.type == "plain_text" and (.name | test("^(GRAFTYARD_(JOB|ACTIONS|PR|APP|ACTIVITY|AUDIT|HOST|CACHE|ARTIFACTS)|FORMATS_ENABLED|RUN_SERVICE)"))) | "\(.name)=\(.text)"] | sort'; }
SITES="graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c"

case $PH in
site)
  { grep -q "build exit 0" "$HOME/bf71/site-build.log" || { echo "the site build did not finish"; exit 1; }
    for n in $SITES; do echo "before $(deployment $n)"; done
    (cd "$TREE" && node workers/site/deploy.mjs "$W/sites.json" --anchor "$W/install.toml" --image "$IMG" --image-prev "$IMG" \
      --vars "$W/site-vars.json" --skip-build --ops graft-m4a-ops \
      --var GRAFTYARD_HOST=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev --var GRAFTYARD_ACTIVITY=1 --var GRAFTYARD_AUDIT=1 \
      --var GRAFTYARD_APP_HOOKS=1 --var GRAFTYARD_PR_TRIGGER=1 --var GRAFTYARD_ACTIONS_CACHE=1 --var GRAFTYARD_JOB_TOKENS=1 \
      --audit-stream 2a0357004afd44d9a74cf410dd2c715a --run-key $STORE/graft-m4a-run-service-key --oidc $STORE \
      >"$O/site-deploy.raw" 2>&1); rc=$?; echo "deploy exit $rc"
    grep -E "Current Version|rror" "$O/site-deploy.raw" | tail -6
    # F167: the commit every site now runs, which an edge day's format check reads (`tests/m4/wp3/readers.py`).
    [ "$rc" = 0 ] && python3 "$REPO/tests/m4/wp3/readers.py" record m4a "$(git -C "$TREE" rev-parse HEAD)" $SITES
    for n in $SITES; do
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[{"cron":"0 0 1 1 *"}]' >/dev/null
      sleep 2
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[]' | jq -c --arg n $n '{($n): .result.schedules}'
      echo "after $(deployment $n) $(vars $n)"
    done
  } 2>&1 | log ;;
edge)
  { [ -d /tmp/bf71web ] || { echo "no web build in /tmp/bf71web"; exit 1; }
    before=$(api "/workers/scripts/graft-m4a-edge/settings" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add')
    echo "$before" | jq -S . >"$O/edge-before.json"
    fmt=$(echo "$before" | jq -r .FORMATS_ENABLED); rsp=$(echo "$before" | jq -r .RUN_SERVICE_PUBLIC)
    lim=$(echo "$before" | jq -r .GRAFTYARD_CACHE_LIMIT)
    # Every other live plain-text var a later day added (an OIDC or agents flag), kept as it is; the ones the deploy
    # writes itself (sites, anchor, host, ops, caps) are left to it.
    KEEP=()
    while IFS= read -r kv; do KEEP+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
      | select(.key | test("^(FORMATS_ENABLED|RUN_SERVICE_PUBLIC|GRAFTYARD_CACHE_LIMIT|GRAFTYARD_ARTIFACTS|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|HOST|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES)$") | not)
      | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${KEEP[@]}" | grep -o -- '--var [A-Z_]*' | cut -c7- | tr '\n' ' ')"
    echo "before $(deployment graft-m4a-edge)"
    (cd "$TREE" && export PATH=$HOME/.cargo/bin:$PATH && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 \
      node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m4a-edge --test-faults --anchor "$W/install.toml" --ops graft-m4a-ops \
        --web /tmp/bf71web --var "FORMATS_ENABLED=$fmt" --var "RUN_SERVICE_PUBLIC=$rsp" --var "GRAFTYARD_CACHE_LIMIT=$lim" \
        "${KEEP[@]}" --var GRAFTYARD_ARTIFACTS=1 >"$O/edge-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$O/edge-deploy.raw" | tail -4
    api "/workers/scripts/graft-m4a-edge/settings" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add' | jq -S . >"$O/edge-after.json"
    echo "binding diff (plain text; only GRAFTYARD_ARTIFACTS may change, and only from absent to 1):"; diff "$O/edge-before.json" "$O/edge-after.json" | grep '^[<>]' | grep -v GRAFTYARD_SITES | cut -c1-80
    echo "after $(deployment graft-m4a-edge)"
    (cd "$TREE" && python3 tests/fanout/edgever.py "$O/edge-deploy.raw" graft-m4a-edge); echo "edgever exit $?"
  } 2>&1 | log ;;
check)
  { for n in $SITES graft-m4a-edge graft-m4a-ops; do echo "$(deployment $n) $(vars $n)"; done
    for n in $SITES graft-m4a-ops; do api "/workers/scripts/$n/schedules" | jq -c --arg n $n '{($n): [.result.schedules[]?.cron]}'; done
  } 2>&1 | log ;;
*) echo "phase: site edge check"; exit 2 ;;
esac
