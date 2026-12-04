#!/bin/bash
# LF-18's hosted day on graft-m4a (`build/BUILD-PLAN.md`, AM4-WP3), after the fork-mode row's site day and edge day
# from a main with 7af64f75 (Authz 0x12.17 read on the sites; 18.17, 20.4 and 17.4 in the edge's FORMATS_ENABLED).
# Deploys no site, edge or ops version. graft-mcp and its CIMD host run on workers.dev, as AM2-WP1's day did on
# graft-m3f. One step per call, each logged to tests/am4/raw/lf18-<tag>/<step>.log, scrubbed.
#
#   bash tests/am4/hosted/lf18-day.sh <tag> <step>
#
# Needs `source tests/am1/lf13/env-m4a.sh`, CLOUDFLARE_*, CF_WORKERS_SUBDOMAIN and ~/.graft-m4a. Token values stay in
# 0600 files or in one node process (`lf18.mjs`); none is printed.
#
# Steps, in order:
#   state     the edge's deployment and whether FORMATS_ENABLED has 18.17, 20.4 and 17.4; graft-mcp and aux absent;
#             m3org's org_agents; the day's spend (acctcost, graft-m4a prefix)
#   apps      `graftyard apps init` into ~/.graft-m4a/lf18-<tag>/apps (four graft-m4a- secrets), claims, register;
#             graft-m4a-mcp-aux (CIMD) and graft-m4a-mcp (entry.mjs, LOADER), both on workers.dev; smoke
#   repos     lf18.mjs repos: m3org/lf18-<tag> with m3-member a writer and one pull request, m3-member/lf18u-<tag>
#   run       lf18.mjs run: steps 1 to 5, 7, 7b and 8 (`code_mode` off in its `finally`)
#   off       lf18.mjs off: `code_mode` off on m3org (step 8 again, for a run that died)
#   teardown  `code_mode` off, graft-m4a-mcp and -mcp-aux deleted, the four apps secrets deleted; spend
set -uo pipefail
cd "$(dirname "$0")/../../.."
TAG=${1:?tag}; STEP=${2:?step}
O=tests/am4/raw/lf18-$TAG; mkdir -p "$O"
W=$HOME/.graft-m4a; K=$W/lf18-$TAG; mkdir -p "$K"; chmod 700 "$K"
EDGE_NAME=graft-m4a-edge MCP_NAME=graft-m4a-mcp AUX_NAME=graft-m4a-mcp-aux
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$1" "${@:2}"; }
source "$(cd "$(dirname "$0")" && git rev-parse --show-toplevel)/tests/fanout/live.sh"
STORE=${CF_SECRETS_STORE_ID:-$(api "$B/secrets_store/stores" | jq -r '.result[0].id')}
export GRAFT_MCP=https://$MCP_NAME.$CF_WORKERS_SUBDOMAIN.workers.dev GRAFT_AUX=https://$AUX_NAME.$CF_WORKERS_SUBDOMAIN.workers.dev
export LF18_REGISTER=$K/apps LF18_ORG_REPO=m3org/lf18-$TAG LF18_USER_REPO=m3-member/lf18u-$TAG
scrub() {
  sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$STORE/<store>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" \
      -e "s#$PWD/#<checkout>/#g" -e "s#$HOME/#~/#g"
}
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "$B/workers/scripts/$1/deployments" | jq -c --arg n "$1" '{script: $n, created_on: .result.deployments[0].created_on, versions: [.result.deployments[0].versions[]? | "\(.version_id[0:8]) \(.percentage)"], error: .errors[0].message}'; }
secret_id() { api "$B/secrets_store/stores/$STORE/secrets?per_page=100" | jq -r --arg n "$1" '.result[] | select(.name == $n) | .id'; }
cost() { PREFIX=graft-m4a python3 tests/fanout/acctcost.py "${1:-$(date -u +%Y-%m-%dT00:00:00Z)}" | head -1 | jq -c '{prefix_usd}'; }
agents() { node -e '
  import("./tests/am1/hosted/lib.mjs").then(async ({ api, tokens }) => {
    const r = await api("GET", "/api/graftyard/v1/orgs/m3org/agents", tokens.admin);
    console.log(JSON.stringify({ org_agents: r.status, body: r.body }));
  });'; }

case $STEP in
state)
  { deployment $EDGE_NAME
    live_settings "$EDGE_NAME" | jq -c '.result.bindings[] | select(.name == "FORMATS_ENABLED") | .text | split(",") |
      {formats: length, "18.17": (index("18.17") != null), "20.4": (index("20.4") != null), "17.4": (index("17.4") != null)}'
    for n in $MCP_NAME $AUX_NAME; do deployment $n; done
    agents
    echo "graft-m4a today: $(cost)"
  } 2>&1 | log ;;
apps)
  { A=$K/apps
    cargo run -q -p graftyard -- --config "$W/install.toml" apps init --host "${GRAFT_EDGE#https://}" --store "$STORE" \
      --secret-prefix graft-m4a- --mcp-origin "$GRAFT_MCP" --out "$A"
    out=$(node tests/am2/hosted/apps.mjs claims "$A"); echo "$out"
    mcp=$(echo "$out" | awk '$1 == "graftyard-mcp" {print $2}'); ins=$(echo "$out" | awk '$1 == "graftyard-insights" {print $2}')
    echo "graftyard-mcp $mcp graftyard-insights $ins" | tee "$K/app-ids"
    cargo run -q -p graftyard -- apps init --app-ids "$mcp,$ins" --out "$A" && node tests/am2/hosted/apps.mjs register "$A"
    sed "s/graft-m3f-mcp-aux/$AUX_NAME/" tests/am2/hosted/aux.jsonc >tests/am2/hosted/.aux-m4a.jsonc
    npx --prefix tests/m0 wrangler deploy -c tests/am2/hosted/.aux-m4a.jsonc 2>&1 | grep -E "Current Version|rror"
    rm -f tests/am2/hosted/.aux-m4a.jsonc
    node workers/mcp/deploy.mjs $MCP_NAME "$A/apps.json" --edge $EDGE_NAME --store "$STORE" --app-id "$mcp" 2>&1 |
      grep -E "Current Version|rror"
    deployment $MCP_NAME; deployment $AUX_NAME
    sleep 5
    curl -s -o /dev/null -w 'prm %{http_code}\n' "$GRAFT_MCP/.well-known/oauth-protected-resource"
    curl -s -D - -o /dev/null -X POST "$GRAFT_MCP/codemode" | grep -iE '^(HTTP|www-authenticate)'
    curl -s -o /dev/null -w 'cimd %{http_code}\n' "$GRAFT_AUX/cimd/ts-v2.json"
  } 2>&1 | log ;;
repos|run|off)
  { node tests/am4/hosted/lf18.mjs "$TAG" "$STEP"; echo "exit $?"; echo "graft-m4a today: $(cost)"; } 2>&1 | log ;;
teardown)
  { node tests/am4/hosted/lf18.mjs "$TAG" off
    agents
    for n in $MCP_NAME $AUX_NAME; do npx --prefix tests/m0 wrangler delete --name $n --force 2>&1 | tail -1; done
    for n in MCP_APP_KEY_A INSIGHTS_APP_KEY_A MCP_CLIENT_SECRET_A MCP_SEAL_KEY_A; do
      id=$(secret_id "graft-m4a-$n")
      [ -n "$id" ] && api "$B/secrets_store/stores/$STORE/secrets/$id" -X DELETE | jq -c --arg n "graft-m4a-$n" '{delete: $n, ok: .success}'
    done
    for n in $MCP_NAME $AUX_NAME; do deployment $n; done
    echo "graft-m4a today: $(cost)"
  } 2>&1 | log ;;
*) echo "step: state apps repos run off teardown"; exit 2 ;;
esac
