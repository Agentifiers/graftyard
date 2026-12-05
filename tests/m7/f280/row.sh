#!/bin/bash
# F280's residency cases hosted on graft-m2b (tests/m7/results/f280-residency-hosted-plan.md), on the lead's GO of
# 2026-12-04 with a $1 stop and 90 minutes: a site day from main at or after F317's merge (ff27ea26) with gcon2's image
# and every live plain-text var, an edge day from main adding the nine formats the cases need, the run, then the edge
# rolled back. The sites stay on main. One step per call, each logged to tests/m7/raw/f280-<tag>/<step>.log, scrubbed.
#
#   bash tests/m7/f280/row.sh <tag> state|seed|site|edge|run|revert|sweep
#
#   state    versions, migration tags and plain-text vars of the edge and the three sites, running shard containers,
#            and m2b's day total; saves the edge's version and bindings for the revert (~/.graft-f280/), once
#   seed     tests/m7/f280/seed.mjs through the bed route (the edge's test-faults build serves it)
#   site     a site day from this tree's test-faults build (build it first), every live var and gcon2's image carried;
#            live_guard on the three sites, then the build recorded for readers.py
#   edge     main's edge with every live var, PAGES, TRAFFIC and SLO_STREAM kept, FORMATS_ENABLED plus the nine
#            formats; readers.py check first; live_guard on the edge
#   run      tests/m7/f280/cases.mjs: cases 1 to 4, c1 to c3, and the bucket line
#   revert   `wrangler rollback` of the edge to the version `state` saved; its bindings against the start
#   sweep    every git shard container torn down (tests/fanout/teardown.py --sweep), the PATs revoked, the spend
#
# STATE=<dir> keeps a rerun's state apart from the first row's (~/.graft-f280); P and IDS pass to seed.mjs and
# cases.mjs (a fresh logins' prefix and account ids' base for a rerun).
# Needs CLOUDFLARE_*, CF_WORKERS_SUBDOMAIN, ~/.graft-m2b/{sites.json,install.toml,bed.token} and tests/m0's wrangler.
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/m7/raw/f280-$TAG; mkdir -p "$O"
W=${STATE:-$HOME/.graft-f280}; mkdir -p "$W"; chmod 700 "$W"
M=$HOME/.graft-m2b
EDGE=graft-m2b-edge; EH=$EDGE.$CF_WORKERS_SUBDOMAIN.workers.dev
SITES="graft-m2b-site-a graft-m2b-site-b graft-m2b-site-c"
IMG=$(sed "s/<install-account>/$CLOUDFLARE_ACCOUNT_ID/" tests/m7/raw/gcon2/image.txt)
# transfer (32.10, 18.4), forks (18.16, 16.4, 33.1, 32.34), REST pull create (32.52), residency (18.22, 32.58)
NEW=32.10,18.4,18.16,16.4,33.1,32.34,32.52,18.22,32.58
STOP=${STOP:-1}; WALL=${WALL:-5400}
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
    local el=$(( $(date +%s) - $(cat "$W/t.start") ))
    echo "graft-m2b today \$$day; the row \$$row since \$$s (stop \$$STOP); ${el} s of ${WALL} s"
    python3 -c "import sys; sys.exit(0 if $row < $STOP else 1)" || echo "STOP: past \$$STOP"
    [ "$el" -lt "$WALL" ] || echo "STOP: past ${WALL} s"
  else echo "graft-m2b today \$$day"; fi
}
stopped() { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past a stop"; return 0; }; return 1; }
running() { for a in $(api "/containers/applications" | jq -r '.result[] | select(.name | test("^graft-m2b-")) | .id'); do
  api "/containers/applications/$a/instances?per_page=1000" | jq -r '.result.instances[]? // .instances[]? | select(.status.state == "running") | .name'; done | wc -l; }

case $STEP in
state)
  { echo "$(deployment $EDGE) tag $(tag $EDGE)"
    echo "  vars $(plain $EDGE | jq -c 'del(.GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY, .LOGINS) | with_entries(.value |= .[0:60])')"
    for s in $SITES; do echo "$(deployment $s) tag $(tag $s)"; echo "  vars $(plain $s | jq -c 'del(.GRAFTYARD_SITES, .GRAFTYARD_INSTALL, .GRAFTYARD_CUSTOMER_KEY)')"; done
    echo "shard containers running: $(running)"
    [ -s "$W/t.start" ] || date +%s >"$W/t.start"
    [ -s "$W/cost.start" ] || cost >"$W/cost.start"
    [ -s "$W/edge.version" ] || live_version $EDGE >"$W/edge.version"
    [ -s "$W/edge.bindings.json" ] || bindings $EDGE >"$W/edge.bindings.json"
    echo "revert to $EDGE $(cat "$W/edge.version"), $(jq length "$W/edge.bindings.json") bindings saved"
    spend
  } 2>&1 | log ;;
seed)
  { stopped && exit 3
    node tests/m7/f280/seed.mjs "https://$EH" "$M/bed.token" "$W"; echo "seed exit $?"; } 2>&1 | log ;;
site)
  { live_guard $SITES
    stopped && exit 3
    [ -s workers/site/build/index.js ] || { echo "no site build: run worker-build --release --features test-faults in workers/site"; exit 1; }
    for s in $SITES; do echo "before $(deployment $s) tag $(tag $s)"; done
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(plain graft-m2b-site-a | jq -r \
      'to_entries[] | select(.key | test("^(SITE_ID|GRAFTYARD_INSTALL|GRAFTYARD_SITES|GRAFTYARD_CUSTOMER_KEY)$") | not) | "\(.key)=\(.value)"')
    echo "vars: ${keep[*]}"
    echo "image: $(echo "$IMG" | sed 's/\(sha256:.\{12\}\).*/\1.../; s#registry.cloudflare.com/[^/]*/#registry/#')"
    (BED_TOKEN_FILE=$M/bed.token node workers/site/deploy.mjs "$M/sites.json" --test-faults --anchor "$M/install.toml" \
      --image "$IMG" --skip-build "${keep[@]}" >"$W/site.deploy.raw" 2>&1); rc=$?; echo "deploy exit $rc"
    grep -E "Current Version|rror" "$W/site.deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -8
    for s in $SITES; do echo "after $(deployment $s) tag $(tag $s) $(plain $s | jq -c 'del(.GRAFTYARD_INSTALL, .GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)')"; done
    [ "$rc" = 0 ] && python3 tests/m4/wp3/readers.py record m2b "$(git rev-parse HEAD)" $SITES
    sleep 10; echo "GET /api/v3/meta on m2b: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-f280/1' "https://$EH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
edge)
  { LIVE_SETTINGS_OK=1 live_guard $EDGE
    stopped && exit 3
    python3 tests/m4/wp3/readers.py check m2b "$NEW" || { echo "not deployed: a site lacks a reader"; exit 1; }
    before=$(plain $EDGE)
    echo "$before" | jq -S 'del(.GRAFTYARD_SITES)' >"$W/edge.before.json"
    fmt=$(echo "$before" | jq -r .FORMATS_ENABLED); new=$fmt
    for f in ${NEW//,/ }; do echo ",$new," | grep -q ",$f," || new=$new,$f; done
    echo "FORMATS_ENABLED adds: ${new#"$fmt"}"
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(echo "$before" | jq -r --arg f "$new" '. + {FORMATS_ENABLED: $f}
      | to_entries[] | select(.key | test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES|HOST)$") | not)
      | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${keep[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    # SLO_STREAM is left out: WP12's teardown deleted its stream (tests/m7/raw/gcon2/resources-teardown.log), and
    # wrangler refuses a binding to a missing stream (10166). BF-86's caps row did the same; the revert's rollback
    # brings the binding back as it is.
    echo "before $(deployment $EDGE)"
    (unset CARGO_TARGET_DIR; CARGO_INCREMENTAL=0 node tests/m1/integ/deploy-edge.mjs "$M/sites.json" $EDGE --test-faults \
      --anchor "$M/install.toml" --ops graft-m2b-ops --pages graft_m2b_pages --traffic graft_m2b_traffic \
      "${keep[@]}" >"$W/edge.deploy.raw" 2>&1)
    echo "deploy exit $?"
    grep -E "Current Version|rror" "$W/edge.deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -4
    plain $EDGE | jq -S 'del(.GRAFTYARD_SITES)' >"$W/edge.after.json"
    echo "plain-text diff (only FORMATS_ENABLED may change):"; diff "$W/edge.before.json" "$W/edge.after.json" | grep '^[<>]' | cut -c1-300
    echo "binding names added or dropped: $(jq -nc --argjson a "$(cat "$W/edge.bindings.json")" --argjson b "$(bindings $EDGE)" \
      '{added: ([$b[].name] - [$a[].name]), dropped: ([$a[].name] - [$b[].name])}')"
    echo "after $(deployment $EDGE)"
    sleep 10; echo "GET /api/v3/meta on m2b: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-f280/1' "https://$EH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
run)
  { stopped && exit 3
    node tests/m7/f280/cases.mjs "https://$EH" "$W" "$O"; echo "cases exit $?"
    spend
  } 2>&1 | log ;;
revert)
  { v=$(cat "$W/edge.version"); echo "rollback $EDGE to $v"
    (cd tests/m0 && npx wrangler rollback "$v" --name $EDGE --message "F280 residency row revert" -y >"$W/edge.rollback.raw" 2>&1)
    echo "rollback exit $?"
    echo "after $(deployment $EDGE)"
    echo "bindings same as before the row: $( [ "$(bindings $EDGE)" = "$(cat "$W/edge.bindings.json")" ] && echo yes || echo NO)"
    spend
  } 2>&1 | log ;;
sweep)
  { GRAFT_EDGE=https://$EH INSTALL=graft-m2b BED_TOKEN_FILE=$M/bed.token python3 tests/fanout/teardown.py --sweep; echo "sweep exit $?"
    node tests/m7/f280/seed.mjs "https://$EH" "$M/bed.token" "$W" --revoke; echo "revoke exit $?"
    spend
  } 2>&1 | log ;;
*) echo "step: state seed site edge run revert sweep"; exit 2 ;;
esac
