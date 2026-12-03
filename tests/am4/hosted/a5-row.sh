#!/bin/bash
# AM4's combined hosted row on graft-m4a (`build/BUILD-PLAN.md`, AM4-WP2 and AM4-WP4; the lead's GO of 2026-12-03):
# LF-11's MCP and A5 insights flows and LM-4's A5 and A6 on a seeded repository. One site day with the insights
# consumer on, one edge day adding 32.48, `graftyard apps init` with no agents account, graft-mcp, the kill row's agents
# half with the harness that reads `/verdicts` (OPEN-QUESTIONS A65), the lines (`a5.mjs`), and a teardown that fails
# loudly on any running container. One step per call, each logged to tests/am4/raw/a5-<tag>/<step>.log, scrubbed.
#
#   bash tests/am4/hosted/a5-row.sh <tag> <step>
#
# Steps, in order:
#   state     the scripts' versions, FORMATS_ENABLED (has 32.48?), GRAFTYARD_INSIGHTS on site a, and the spend against
#             STOP (default $4) counted from graft-m4a's day total at `site` (cost.start)
#   apps      `graftyard apps init` (--secret-prefix graft-m4a-, the install account only), claims, register; graft-mcp
#             and its CIMD host on workers.dev (lf18-day.sh's `apps`)
#   site      a site day from SITE_TREE (test-faults, SITE_BUILD_LOG ending "build exit 0"): every live plain-text var
#             of site a kept, the live image, `--ops`, `--audit-stream`, `--run-key`, `--oidc` as they are, plus
#             `--insights <store>/graft-m4a-INSIGHTS_APP_KEY_A --edge-origin https://<edge>` (M7-WP3's site step)
#   edge      an edge day from EDGE_TREE with WEB: every live plain-text var kept, FORMATS_ENABLED plus 32.48 (F124:
#             test installs enable formats by the edge's var). Refused unless all three sites run `site`'s versions
#   agents    the kill row's agents half under this tag: the harness pushes twice, 180 s apart, each push rewriting
#             pkg/auth/session.go, then holds while `hold/<task>` exists, reading `/verdicts` every 20 s
#   repo | install | a5 | y | feed | a6     `a5.mjs <line>`
#   teardown  a5.mjs teardown (hold, task, flag, repository, installation); graft-mcp and aux deleted, the four apps
#             secrets deleted; the kill row's teardown (every graft-agents-m4a- resource); the shard sweep with
#             --shardkill. INSIGHTS_OFF=1 first runs a site day without `--insights`; otherwise the consumer stays on
#             and tests/am1/results/install-m4a.md records it
#   cost      graft-m4a and the runner account since `site`
#
# Needs `source tests/am1/lf13/env-m4a.sh`, CLOUDFLARE_* and CLOUDFLARE_RUNNER_*, CF_WORKERS_SUBDOMAIN and
# CF_RUNNER_WORKERS_SUBDOMAIN, ~/.graft-m4a, G (the graftyard binary), RELVIEW, SITE_TREE, SITE_BUILD_LOG, EDGE_TREE
# and WEB.
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/am4/raw/a5-$TAG; mkdir -p "$O"
W=$HOME/.graft-m4a; K=$W/kill; A=$W/a5-$TAG; mkdir -p "$A"; chmod 700 "$A"
WD=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
SITES="graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c"
FRONT_URL=https://graft-agents-m4a-front.$CF_RUNNER_WORKERS_SUBDOMAIN.workers.dev
MCP_NAME=graft-m4a-mcp AUX_NAME=graft-m4a-mcp-aux
STOP=${STOP:-4}
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
RB="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_RUNNER_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
rapi() { curl -s -H "Authorization: Bearer $CLOUDFLARE_RUNNER_API_TOKEN" "$RB$1" "${@:2}"; }
STORE=${CF_SECRETS_STORE_ID:-$(api /secrets_store/stores | jq -r '.result[0].id')}
export CF_SECRETS_STORE_ID=$STORE
export GRAFT_MCP=https://$MCP_NAME.$CF_WORKERS_SUBDOMAIN.workers.dev GRAFT_AUX=https://$AUX_NAME.$CF_WORKERS_SUBDOMAIN.workers.dev
RSTORE=$(cat "$W/runner-store")
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CLOUDFLARE_RUNNER_ACCOUNT_ID/<runner-account>/g" \
  -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s/$CF_RUNNER_WORKERS_SUBDOMAIN/<runner-sub>/g" -e "s/$STORE/<install-store>/g" \
  -e "s/$RSTORE/<runner-store>/g" -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { api "/workers/scripts/$1/settings" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
secret_id() { api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -r --arg n "$1" '.result[] | select(.name == $n) | .id'; }
cost() { PREFIX=graft-m4a python3 tests/fanout/acctcost.py "${1:-$(date -u +%Y-%m-%dT00:00:00Z)}" | head -1 | jq -r '.prefix_usd // 0'; }
rcost() { CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN PREFIX=$1 \
  python3 tests/fanout/acctcost.py "$2" | head -1 | jq -r '.prefix_usd // 0'; }
spend() {
  local day; day=$(cost)
  if [ -s "$O/cost.start" ]; then
    local s from r; s=$(cat "$O/cost.start"); from=$(date -u -d @"$(cat "$O/cost.from")" +%FT%TZ)
    r=$(rcost graft-agents-m4a- "$from")
    local row; row=$(python3 -c "print(round($day - $s + $r, 3))")
    echo "graft-m4a today \$$day (row start \$$s); graft-agents-m4a- since $from \$$r; the row \$$row (stop \$$STOP)"
    python3 -c "import sys; sys.exit(0 if $row < $STOP else 1)" || echo "STOP: past \$$STOP"
  else
    echo "graft-m4a today \$$day"
  fi
}
stopped() { spend | tee /dev/stderr | grep -q "^STOP"; }
site_day() {  # <with insights: 1|0>
  grep -q "build exit 0" "${SITE_BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
  local live; live=$(plain graft-m4a-site-a)
  VARS=()
  while IFS= read -r kv; do VARS+=(--var "$kv"); done < <(echo "$live" | jq -r 'to_entries[]
    | select(.key | test("^(SITE_ID|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_INSIGHTS|GRAFTYARD_EDGE_ORIGIN)$") | not) | "\(.key)=\(.value)"')
  echo "kept as live: $(printf '%s ' "${VARS[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
  local app img stream
  app=$(api /containers/applications | jq -r '.result[] | select(.name == "graft-m4a-site-a-gitshard") | .id')
  # IMG names the shard image (the last site day's); without it, the newest instance's, not the digest that sorts last.
  img=${IMG:-$(api "/containers/applications/$app/instances?per_page=1000" | jq -r '[.result.instances[]? | select(.image != null)] | sort_by(.started_at // "") | last | .image')}
  [ -n "$img" ] && [ "$img" != null ] || img=$(api "/containers/applications/$app" | jq -r '.result.configuration.image')
  echo "image kept: ${img##*@}"
  stream=$(api /workers/scripts/graft-m4a-site-a/settings | jq -r '.result.bindings[] | select(.name == "AUDIT_STREAM") | .pipeline')
  [ -n "$stream" ] && [ "$stream" != null ] || { echo "no AUDIT_STREAM on site a"; exit 1; }
  local ins=()
  [ "$1" = 1 ] && ins=(--insights "$STORE/graft-m4a-INSIGHTS_APP_KEY_A" --edge-origin "https://$WD")
  echo "insights: ${1}"
  for n in $SITES; do echo "before $(deployment $n)"; done
  (cd "${SITE_TREE:?}" && node workers/site/deploy.mjs "$W/sites.json" --anchor "$W/install.toml" --image "$img" --image-prev "$img" \
    --skip-build --test-faults --ops graft-m4a-ops "${VARS[@]}" "${ins[@]}" --audit-stream "$stream" \
    --run-key "$STORE/graft-m4a-run-service-key" --oidc "$STORE" >"$A/site-deploy.raw" 2>&1); rc=$?; echo "deploy exit $rc"
  grep -E "Current Version|rror" "$A/site-deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -6
  [ "$rc" = 0 ] && python3 tests/m4/wp3/readers.py record m4a "$(git -C "$SITE_TREE" rev-parse HEAD)" $SITES
  for n in $SITES; do
    api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[{"cron":"0 0 1 1 *"}]' >/dev/null
    sleep 2
    api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[]' | jq -c --arg n $n '{($n): .result.schedules}'
    echo "after $(deployment $n)"
    echo "  vars changed: $(diff <(echo "$live" | jq -S 'del(.SITE_ID)') <(plain $n | jq -S 'del(.SITE_ID)') | grep '^[<>]' | grep -v GRAFTYARD_SITES | cut -c1-70 | tr '\n' ' ')"
    echo "  INSIGHTS_APP_KEY_A: $(api /workers/scripts/$n/settings | jq -c '[.result.bindings[] | select(.name == "INSIGHTS_APP_KEY_A") | .secret_name]')"
  done
}

case $STEP in
state)
  { for n in $SITES graft-m4a-edge; do echo "$(deployment $n)"; done
    echo "edge FORMATS_ENABLED: $(plain graft-m4a-edge | jq -c '.FORMATS_ENABLED | split(",") | {formats: length, "32.48": (index("32.48") != null)}')"
    echo "site a: $(plain graft-m4a-site-a | jq -c '{GRAFTYARD_INSIGHTS, GRAFTYARD_EDGE_ORIGIN: (.GRAFTYARD_EDGE_ORIGIN != null)}')"
    for n in $MCP_NAME $AUX_NAME; do echo "$(deployment $n)"; done
    spend
  } 2>&1 | log ;;
apps)
  { [ -s "$O/cost.start" ] || { cost >"$O/cost.start"; date -u +%s >"$O/cost.from"; }
    stopped && { echo "not run: past the stop"; exit 3; }
    # LF-11: the install account's store and prefix only; no agents account is named anywhere in this step.
    rm -rf "$A/apps"
    cargo run -q --release -p graftyard -- --config "$W/install.toml" apps init --host "$WD" --store "$STORE" \
      --secret-prefix graft-m4a- --mcp-origin "$GRAFT_MCP" --out "$A/apps"; echo "apps init exit $?"
    out=$(node tests/am2/hosted/apps.mjs claims "$A/apps"); echo "$out"
    mcp=$(echo "$out" | awk '$1 == "graftyard-mcp" {print $2}'); ins=$(echo "$out" | awk '$1 == "graftyard-insights" {print $2}')
    echo "graftyard-mcp $mcp graftyard-insights $ins" | tee "$A/app-ids"
    cargo run -q --release -p graftyard -- apps init --app-ids "$mcp,$ins" --out "$A/apps" && node tests/am2/hosted/apps.mjs register "$A/apps"
    echo "install-account secrets: $(api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -c '[.result[] | select(.name | test("^graft-m4a-(MCP|INSIGHTS)_")) | .name]')"
    echo "agents-account secrets named MCP or INSIGHTS: $(rapi "/secrets_store/stores/$RSTORE/secrets?per_page=100" | jq -c '[.result[] | select(.name | test("MCP|INSIGHTS")) | .name]')"
    sed "s/graft-m3f-mcp-aux/$AUX_NAME/" tests/am2/hosted/aux.jsonc >tests/am2/hosted/.aux-m4a.jsonc
    npx --prefix tests/m0 wrangler deploy -c tests/am2/hosted/.aux-m4a.jsonc 2>&1 | grep -E "Current Version|rror"
    rm -f tests/am2/hosted/.aux-m4a.jsonc
    node workers/mcp/deploy.mjs $MCP_NAME "$A/apps/apps.json" --edge graft-m4a-edge --store "$STORE" --app-id "$mcp" 2>&1 |
      grep -E "Current Version|rror"
    deployment $MCP_NAME; deployment $AUX_NAME
    sleep 5
    curl -s -o /dev/null -w 'prm %{http_code}\n' "$GRAFT_MCP/.well-known/oauth-protected-resource"
    curl -s -o /dev/null -w 'cimd %{http_code}\n' "$GRAFT_AUX/cimd/ts-v2.json"
  } 2>&1 | log ;;
site)
  { [ -s "$O/cost.start" ] || { cost >"$O/cost.start"; date -u +%s >"$O/cost.from"; }
    stopped && { echo "not run: past the stop"; exit 3; }
    [ -n "$(secret_id graft-m4a-INSIGHTS_APP_KEY_A)" ] || { echo "not run: no graft-m4a-INSIGHTS_APP_KEY_A (run apps first)"; exit 3; }
    site_day "${INSIGHTS:-1}"
  } 2>&1 | log ;;
edge)
  { stopped && { echo "not run: past the stop"; exit 3; }
    [ -d "${WEB:?WEB, the web build}" ] || { echo "no web build at $WEB"; exit 1; }
    python3 tests/m4/wp3/readers.py check m4a 32.48 || { echo "not run: a site does not read 32.48 (F167)"; exit 3; }
    before=$(plain graft-m4a-edge); echo "$before" | jq -S . >"$A/edge-before.json"
    fmt=$(echo "$before" | jq -r .FORMATS_ENABLED); case ",$fmt," in *",32.48,"*) ;; *) fmt="$fmt,32.48" ;; esac
    KEEP=()
    while IFS= read -r kv; do KEEP+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
      | select(.key | test("^(FORMATS_ENABLED|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES)$") | not)
      | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${KEEP[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    echo "edge from EDGE_TREE $(git -C "${EDGE_TREE:?}" rev-parse --short HEAD)"
    echo "before $(deployment graft-m4a-edge)"
    (cd "$EDGE_TREE" && export PATH=$HOME/.cargo/bin:$PATH && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 \
      node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m4a-edge --test-faults --anchor "$W/install.toml" \
        --ops graft-m4a-ops --web "$WEB" "${KEEP[@]}" --var "FORMATS_ENABLED=$fmt" >"$A/edge-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$A/edge-deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -4
    plain graft-m4a-edge | jq -S . >"$A/edge-after.json"
    echo "plain-text diff (only FORMATS_ENABLED may change, by 32.48):"
    diff "$A/edge-before.json" "$A/edge-after.json" | grep '^[<>]' | grep -v GRAFTYARD_SITES | sed -E 's/.*(.{60})$/…\1/'
    echo "after $(deployment graft-m4a-edge)"
    (cd "$EDGE_TREE" && python3 tests/fanout/edgever.py "$A/edge-deploy.raw" graft-m4a-edge); echo "edgever exit $?"
    spend
  } 2>&1 | log ;;
agents)
  { stopped && { echo "not run: past the stop"; exit 3; }
    for s in init register keys infra taskbox controller front FRONTB probe-deploy install hook; do
      if [ $s = FRONTB ]; then
        HARNESS_REPO=m3org/a5-$TAG HARNESS_PUSHES=2 HARNESS_INTERVAL=180 HARNESS_FILE=pkg/auth/session.go FRONTB=1 \
          bash tests/am3/hosted/kill-row.sh "a5-$TAG" taskbox >/dev/null 2>&1
        echo "kill-row FRONTB taskbox exit $?"; s=controller
      fi
      HARNESS_REPO=m3org/a5-$TAG HARNESS_PUSHES=2 HARNESS_INTERVAL=180 HARNESS_FILE=pkg/auth/session.go \
        bash tests/am3/hosted/kill-row.sh "a5-$TAG" $s >/dev/null 2>&1; e=$?
      echo "kill-row $s exit $e"; [ $e -eq 0 ] || break
    done
    jq -c '.harness' "$K/taskbox.json"
  } 2>&1 | log ;;
repo | install | a5 | y | feed | a6)
  { stopped && { echo "not run: past the stop"; exit 3; }
    A5_REGISTER=$A/apps/apps-register.request.json A5_APPS=$A/app-ids \
      node tests/am4/hosted/a5.mjs "$STEP" "$O" "a5-$TAG" "$K/ctrl.token" "$FRONT_URL"; echo "$STEP exit $?"
    # LF-11: the agents account (the runner account, standing in for X's controller) holds no MCP or insights secret.
    echo "agents-account secrets named MCP or INSIGHTS: $(rapi "/secrets_store/stores/$RSTORE/secrets?per_page=100" | jq -c '[.result[] | select(.name | test("MCP|INSIGHTS")) | .name]')"
    spend
  } 2>&1 | log ;;
teardown)
  { node tests/am4/hosted/a5.mjs teardown "$O" "a5-$TAG"; echo "a5 teardown exit $?"
    for n in $MCP_NAME $AUX_NAME; do npx --prefix tests/m0 wrangler delete --name $n --force 2>&1 | tail -1; done
    if [ "${INSIGHTS_OFF:-0}" = 1 ]; then site_day 0; else echo "the insights consumer stays on (install-m4a.md records it)"; fi
    for n in MCP_APP_KEY_A MCP_CLIENT_SECRET_A MCP_SEAL_KEY_A $( [ "${INSIGHTS_OFF:-0}" = 1 ] && echo INSIGHTS_APP_KEY_A ); do
      id=$(secret_id "graft-m4a-$n")
      [ -n "$id" ] && api "/secrets_store/stores/$STORE/secrets/$id" -X DELETE | jq -c --arg n "graft-m4a-$n" '{delete: $n, ok: .success}'
    done
    bash tests/am3/hosted/kill-row.sh "a5-$TAG" teardown 2>&1 | tail -8; echo "kill-row teardown exit ${PIPESTATUS[0]}"
    left=$(rapi "/workers/durable_objects/namespaces?per_page=100" | jq -c '[.result[]? | select(.script // "" | startswith("graft-agents-m4a-")) | .name]')
    echo "box namespaces after: $left"; [ "$left" = "[]" ] || echo "TEARDOWN FAILED: TaskBox storage and alarms remain: $left"
    GRAFT_EDGE=https://$WD INSTALL=graft-m4a python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -4; echo "sweep exit ${PIPESTATUS[0]}"
    for n in $MCP_NAME $AUX_NAME; do echo "$(deployment $n)"; done
    spend
  } 2>&1 | log
  if grep -q "TEARDOWN FAILED\|SWEEP FAILED\|teardown exit [^0]\|sweep exit [^0]" "$L"; then echo "FAIL: containers left running or teardown failed" >&2; exit 2; fi ;;
cost) spend 2>&1 | log ;;
*) echo "step: state apps site edge agents repo install a5 y feed a6 teardown cost"; exit 2 ;;
esac
