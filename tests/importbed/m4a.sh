#!/usr/bin/env bash
# BF-65 with files hosted on graft-m4a (F254 piece 5; the lead's GO, stop $2; the fork thread's handover of
# 2026-12-04, `tests/m7/results/m7-wp6-bf65.md`). One step per call, each logged to tests/m7/raw/bf65-m4a/<step>.log
# (scrubbed). The site days are `tests/am3/hosted/fork-row.sh site` (every live GRAFTYARD_* flag and the insights
# consumer kept); the edge days are its edge day's deploy line, with formats and `GRAFTYARD_MIGRATIONS` set here, since
# `bf74/row.sh edge` only adds formats.
#
#   bash tests/importbed/m4a.sh <step>
#
# Steps, in order:
#   state      every script's deployment, the edge's format count, the row's spend against the stop
#   site       site day from TREE (main with F254 pieces 1 to 4) with GRAFTYARD_PUSH_TRIGGER=1 added (the run control)
#   edge       edge day from TREE: the live FORMATS_ENABLED plus the import's formats (readers.py check first),
#              GRAFTYARD_MIGRATIONS=1; the formats before are kept in $O/formats.before
#   drive      tests/importbed/drive.mjs against the edge, out dir ~/.graft-m4a/bf65 (m7y names)
#   edge-back  edge day from TREE with $O/formats.before and no GRAFTYARD_MIGRATIONS
#   site-back  site day from TREE without GRAFTYARD_PUSH_TRIGGER: the flags m4a had before the row
#   teardown   every shard container stopped (teardown.py --sweep --shardkill); fails while one runs
#   cost       graft-m4a since `site`
#
# Needs `source tests/am1/lf13/env-m4a.sh` after ~/.env, CF_SECRETS_STORE_ID, IMGV (the live shard image), TREE,
# BUILD_LOG (the site build's log ending "build exit 0") and WEB (the web build's client directory).
set -uo pipefail
STEP=${1:?step}
REPO=$(cd "$(dirname "$0")/../.." && pwd); cd "$REPO"
O=$REPO/tests/m7/raw/bf65-m4a; mkdir -p "$O"
W=$HOME/.graft-m4a
WD=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
STOP=2.00
ADD=32.56,32.59,18.20,20.8,20.5,21.12
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$1" "${@:2}"; }
source "$REPO/tests/fanout/live.sh"
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" \
  -e "s/$CF_SECRETS_STORE_ID/<store>/g" -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP\(-[0-9]*\)\?\.log$" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; date -u +%FT%TZ; } | scrub >"$L"; cat "$L"; }
deployment() { api "$B/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
spend() {
  [ -s "$O/cost.from" ] || { echo "row not started"; return 0; }
  local from a; from=$(date -u -d @"$(cat "$O/cost.from")" +%FT%TZ)
  a=$(PREFIX=graft-m4a python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  echo "row since $from: graft-m4a \$$a (stop \$$STOP)"
  python3 -c "import sys; sys.exit(0 if $a < $STOP else 1)" || { echo "STOP: the row passed its \$$STOP stop"; return 1; }
}
edge_day() {  # edge_day <formats> <extra --var args...>
  live_guard graft-m4a-edge
  local before fmt=$1; shift
  before=$(live_settings graft-m4a-edge | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add')
  echo "$before" | jq -S . >"$O/$STEP.edge-before.json"
  local rsp lim art
  rsp=$(echo "$before" | jq -r .RUN_SERVICE_PUBLIC); lim=$(echo "$before" | jq -r .GRAFTYARD_CACHE_LIMIT)
  art=$(echo "$before" | jq -r '.GRAFTYARD_ARTIFACTS // empty')
  echo "before $(deployment graft-m4a-edge); edge from TREE $(git -C "${TREE:?}" rev-parse --short HEAD)"
  [ -d "${WEB:?}" ] || { echo "no web build at $WEB"; return 1; }
  rm -rf /tmp/bf71web.prev; [ -d /tmp/bf71web ] && mv /tmp/bf71web /tmp/bf71web.prev; cp -r "$WEB" /tmp/bf71web
  (cd "$TREE" && export PATH=$HOME/.cargo/bin:$PATH && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 \
    node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m4a-edge --test-faults --anchor "$W/install.toml" --ops graft-m4a-ops \
      --web /tmp/bf71web --var "FORMATS_ENABLED=$fmt" --var "RUN_SERVICE_PUBLIC=$rsp" --var "GRAFTYARD_CACHE_LIMIT=$lim" \
      ${art:+--var GRAFTYARD_ARTIFACTS=$art} --var "HOST=$WD" "$@" >"$O/$STEP.deploy.raw" 2>&1); echo "deploy exit $?"
  grep -E "Current Version|rror" "$O/$STEP.deploy.raw" | tail -4
  live_settings graft-m4a-edge | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add' | jq -S . >"$O/$STEP.edge-after.json"
  echo "binding diff (plain text):"; diff "$O/$STEP.edge-before.json" "$O/$STEP.edge-after.json" | grep '^[<>]' | grep -v GRAFTYARD_SITES | cut -c1-120
  echo "after $(deployment graft-m4a-edge), FORMATS_ENABLED $(jq -r .FORMATS_ENABLED "$O/$STEP.edge-after.json" | tr ',' '\n' | wc -l)"
  (cd "$TREE" && python3 tests/fanout/edgever.py "$O/$STEP.deploy.raw" graft-m4a-edge); echo "edgever exit $?"
}

case $STEP in
state)
  { for n in graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c graft-m4a-edge graft-m4a-ops; do echo "$(deployment $n)"; done
    echo "edge FORMATS_ENABLED: $(live_settings graft-m4a-edge | jq -r '.result.bindings[] | select(.name == "FORMATS_ENABLED") | .text' | tr ',' '\n' | wc -l), GRAFTYARD_MIGRATIONS: $(live_settings graft-m4a-edge | jq -r '[.result.bindings[] | select(.name == "GRAFTYARD_MIGRATIONS") | .text] | first // "absent"')"
    echo "site a GRAFTYARD_PUSH_TRIGGER: $(live_settings graft-m4a-site-a | jq -r '[.result.bindings[] | select(.name == "GRAFTYARD_PUSH_TRIGGER") | .text] | first // "absent"')"
    for n in graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c; do api "$B/workers/scripts/$n/schedules" | jq -c --arg n $n '{($n): [.result.schedules[]?.cron]}'; done
    spend
  } 2>&1 | log ;;
site | site-back)
  { [ -s "$O/cost.from" ] || date -u +%s >"$O/cost.from"
    spend || exit 3
    [ "$STEP" = site ] && export PUSH=1
    echo "site day from TREE $(git -C "${TREE:?}" rev-parse --short HEAD), PUSH_TRIGGER ${PUSH:-not set}"
    INSIGHTS=1 IMGV=${IMGV:?} bash tests/am3/hosted/fork-row.sh "bf65m4a-$STEP" site | tail -25
  } 2>&1 | log ;;
edge)
  { spend || exit 3
    live=$(live_settings graft-m4a-edge | jq -r '.result.bindings[] | select(.name == "FORMATS_ENABLED") | .text')
    [ -s "$O/formats.before" ] || echo "$live" >"$O/formats.before"
    python3 tests/m4/wp3/readers.py check m4a "$ADD" || { echo "not run: a site does not read a format the row adds (F167)"; exit 3; }
    fmt=$live; for f in ${ADD//,/ }; do case ",$fmt," in *",$f,"*) ;; *) fmt="$fmt,$f" ;; esac; done
    edge_day "$fmt" --var GRAFTYARD_MIGRATIONS=1
  } 2>&1 | log ;;
drive)
  { spend || exit 3
    node tests/importbed/drive.mjs "https://$WD" "$W/bed.token" "$W/bf65"; echo "drive exit $?"
  } 2>&1 | log ;;
edge-back)
  { [ -s "$O/formats.before" ] || { echo "no formats.before"; exit 3; }
    edge_day "$(cat "$O/formats.before")"
    [ "$(jq -r .FORMATS_ENABLED "$O/$STEP.edge-after.json")" = "$(cat "$O/formats.before")" ] && echo "FORMATS_ENABLED is the row's before" \
      || echo "FORMATS_ENABLED DIFFERS from the row's before"
  } 2>&1 | log ;;
teardown)
  { python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -6; echo "sweep exit ${PIPESTATUS[0]}"; } 2>&1 | log
  grep -q "sweep exit 0" "$L" || { echo "FAIL: containers left running" >&2; exit 2; } ;;
cost) spend 2>&1 | log ;;
*) sed -n '2,21p' "$0"; exit 2 ;;
esac
