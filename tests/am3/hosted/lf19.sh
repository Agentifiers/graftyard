#!/bin/bash
# LF-19 on graft-m4a (`build/BUILD-PLAN.md`, AM3-WP6; the plan in `tests/am3/results/am3-wp6.md`, "LF-19 hosted
# plan"; the lead's GO of 2026-12-03 with a $4 stop counted from graft-m4a's day total at the start). One site day
# (insights kept, GRAFTYARD_REPO_AUDIT=1 added), one edge day (32.55, 0x12.21 and 32.52 added), the kill row's agents
# half with both key slots bound, the org capped at 2 and the agents graft-ops's `webhook_secret` (F194), the seven
# cells, and a teardown that fails loudly on any running container. One step per call, each logged to
# tests/am3/raw/lf19-<tag>/<step>.log through `scrub`.
#
#   bash tests/am3/hosted/lf19.sh <tag> <step> [args]
#
# Steps, in order:
#   state     the scripts' versions, FORMATS_ENABLED (the three formats in?), the Release view's slots and pointer, and
#             the spend against STOP (default $4) from cost.start, graft-m4a's day total read at the first `site`
#   site      a site day from SITE_TREE (test-faults, SITE_BUILD_LOG ending "build exit 0"): every live plain-text var
#             of site a kept, IMG the shard image, `--ops`, `--audit-stream`, `--run-key`, `--oidc`, `--insights`, plus
#             GRAFTYARD_REPO_AUDIT=1
#   edge      an edge day from EDGE_TREE with WEB: every live plain-text var kept, FORMATS_ENABLED plus 32.55, 18.21
#             (Authz 0x12.21) and 32.52 (REST `POST /pulls`, which cell 6's octokit opens its PR with); refused unless
#             every site's recorded build reads them (F167)
#   agents    the kill row's agents half under this tag (`lf7-day.sh`, ROW=kill TB=1): init with graftyard-agent's
#             webhook URL, register, keys, infra, slots, taskbox (the hold harness, both slots, `{"m3org": 2}`),
#             controller, front (`--slots`), controller again, ops (`webhook_secret`, `workspace_app_id`, `slots`),
#             probe, install, hook, and c1 and c2, the TaskBox build signed twice (marked) into the agents bucket
#   n         c1 made N as LM-3's kill row made its N: a ControllerRoll to c1 with the deploy token blocked, the
#             customer's Abort to c1 at step 0, unblock; the agents graft-ops deploys c1 at 100% and commits IntentDone
#   repos     lf19.mjs repos: the base, the failing-tests repository and its control
#   c1        cell 1, lf19.mjs assign
#   c2 <app>  cell 2 for `graftyard-agent` (AgentsAppKey) or `graftyard-workspace` (WorkspaceAppKey): one held task
#             pushing every 60 s; `graftyard agents rotate` staged slot B earlier (`slots`); the operator's PutApp
#             committed, then the signed Rotate to slot 1 at once; the view polled to IntentDone, the hook config read
#             through the probe every 2 s for graftyard-agent, a signed ping through the front after it, and the held
#             task's pushes after each switch; the script versions before and after
#   c3        cell 3, lf19.mjs audit on c2's held task
#   c4        cell 4, lf19.mjs tests
#   c5        cell 5, lf19.mjs caps
#   c6        cell 6, L0-07's vendor journey with Claude's manifest on graft-m4a (`lf19-vendor.mjs`), its webhook sink
#             `lf19-sink.js` deployed on the runner account
#   c7        cell 7: a ControllerRoll to c2 (N+1), waited to 100%; two held tasks, waited until their boxes run c2;
#             the deploy token blocked; the roll's pre-signed ControllerPointer to c1 posted; each box read every 2 s
#             for 2 minutes (held: Sandbox destroyed, `hold` set), and no push on either task's branch after the
#             pointer; then unblock, so the undo deploys c1 and the boxes resume there
#   free      every held task of c2, c5 and c7 released and cancelled, so the org's two slots are free again
#   teardown  every task cancelled, the row's repositories deleted, the vendor App's installation removed, the kill
#             row's teardown (every graft-agents-m4a- script, secret, token, bucket, container application), the
#             sink deleted, the shard sweep with --shardkill; fails loudly while any container runs
#   cost      graft-m4a and the runner account since cost.from
#
# Needs `source tests/am1/lf13/env-m4a.sh`, CLOUDFLARE_* and CLOUDFLARE_RUNNER_*, CF_WORKERS_SUBDOMAIN and
# CF_RUNNER_WORKERS_SUBDOMAIN, ~/.graft-m4a, G (the graftyard binary), RELVIEW, SITE_TREE, SITE_BUILD_LOG, EDGE_TREE,
# WEB and IMG.
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/am3/raw/lf19-$TAG; mkdir -p "$O"
W=$HOME/.graft-m4a; K=$W/kill; A=$W/lf19-$TAG; mkdir -p "$A" "$K"; chmod 700 "$A" "$K"
WD=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
SITES="graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c"
P=graft-agents-m4a
FRONT_URL=https://$P-front.$CF_RUNNER_WORKERS_SUBDOMAIN.workers.dev
PROBE_URL=https://$P-probe.$CF_RUNNER_WORKERS_SUBDOMAIN.workers.dev
SINK=$P-lf19sink; SINK_URL=https://$SINK.$CF_RUNNER_WORKERS_SUBDOMAIN.workers.dev
STOP=${STOP:-4}
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
RB="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_RUNNER_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
source "${REPO}/tests/fanout/live.sh"
rapi() { curl -s -H "Authorization: Bearer $CLOUDFLARE_RUNNER_API_TOKEN" "$RB$1" "${@:2}"; }
runner() { CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN "$@"; }
STORE=${CF_SECRETS_STORE_ID:-$(api /secrets_store/stores | jq -r '.result[0].id')}
export CF_SECRETS_STORE_ID=$STORE
RSTORE=$(cat "$W/runner-store")
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CLOUDFLARE_RUNNER_ACCOUNT_ID/<runner-account>/g" \
  -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s/$CF_RUNNER_WORKERS_SUBDOMAIN/<runner-sub>/g" -e "s/$STORE/<install-store>/g" \
  -e "s/$RSTORE/<runner-store>/g" -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP\b" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { ${3:-api} "${2:-}/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
cost() { PREFIX=graft-m4a python3 tests/fanout/acctcost.py "${1:-$(date -u +%Y-%m-%dT00:00:00Z)}" | head -1 | jq -r '.prefix_usd // 0'; }
rcost() { runner env PREFIX=$P python3 tests/fanout/acctcost.py "$1" | head -1 | jq -r '.prefix_usd // 0'; }
spend() {
  local day; day=$(cost)
  if [ -s "$O/cost.start" ]; then
    local s from r row; s=$(cat "$O/cost.start"); from=$(date -u -d @"$(cat "$O/cost.from")" +%FT%TZ)
    r=$(rcost "$from"); row=$(python3 -c "print(round($day - $s + $r, 3))")
    echo "graft-m4a today \$$day (row start \$$s); $P- since $from \$$r; the row \$$row (stop \$$STOP)"
    python3 -c "import sys; sys.exit(0 if $row < $STOP else 1)" || echo "STOP: past \$$STOP"
  else
    echo "graft-m4a today \$$day"
  fi
}
stopped() { spend | tee /dev/stderr | grep -q "^STOP"; }
ANCHOR=$(grep -E '^(install|customer_key) ' "$W/install.toml" | sed -E 's/.*= *"([^"]*)"/\1/' | xargs)
view() { node tests/m5/bf46/view.mjs pages "$A/pages.json" >/dev/null && "$RELVIEW" $ANCHOR "${1:-0}" <"$A/pages.json"; }
post() { "$G" --config "$W/install.toml" release post "$1" --edge "$GRAFT_EDGE" 2>&1; }
# sign <spec json file> <name>: a customer-signed entry bound to the view's last digest (the keys entry with it).
sign() {
  local v; v=$(view 0)
  echo "$v" | jq -r .keys_entry | python3 -c "import sys; sys.stdout.buffer.write(bytes.fromhex(sys.stdin.read().strip()))" >"$A/keys.entry"
  "$G" --config "$W/install.toml" release entry "$1" --out "$A/$2.unsigned" --prev "$(echo "$v" | jq -r .prev)" --keys "$A/keys.entry" >/dev/null &&
    "$G" sign "$A/$2.unsigned" --out "$A/$2.signed" --key "$W/customer.key" >/dev/null
}
day() { ROW=kill TB=1 bash tests/am3/hosted/lf7-day.sh "lf19-$TAG" "$@"; }
kr() { bash tests/am3/hosted/kill-row.sh "lf19-$TAG" "$@"; }
mjs() { node tests/am3/hosted/lf19.mjs "$@"; }
ids() { read -r APP WS <"$K/app-ids"; }
# The hold harness: two pushes 15 s apart, then held while hold/<task> exists, pushing every HOLD_EVERY s (cell 2).
harness() {
  jq -nc --arg h "$WD" --arg r "m3org/lf19-$TAG,m3org/lf19f-$TAG,m3org/lf19p-$TAG" --arg e "${HOLD_EVERY:-60}" \
    '["python3", "/harness.py", $h, $r, "2", "15", "", $e]'
}
TB_SLOTS="{\"AGENT_APP_KEY\": [\"${P}-AGENTS_APP_KEY_A\", \"${P}-AGENTS_APP_KEY_B\"], \"WORKSPACE_APP_KEY\": [\"${P}-WORKSPACE_APP_KEY_A\", \"${P}-WORKSPACE_APP_KEY_B\"]}"
tb_extra() { echo "{\"slots\": $TB_SLOTS, \"org_concurrency\": {\"m3org\": 2}, \"harness\": $(harness)}"; }
# Container applications of graft-agents-m4a- and their running instances, one JSON line each.
containers() {
  rapi "/containers/applications" | jq -r --arg p "$P-" '.result[]? | select(.name | startswith($p)) | "\(.id) \(.name)"' |
    while read -r id name; do
      n=$(rapi "/containers/applications/$id/instances?per_page=1000" | jq '[.result | (if type == "object" then .instances else . end) // [] | .[] | select(.status.state? == "running" or .state? == "running")] | length')
      echo "{\"app\": \"$name\", \"running\": ${n:-0}}"
    done
}
box() { curl -s -m 30 -H "x-controller-token: $(cat "$K/ctrl.token")" "$FRONT_URL/_controller/box/$1/status"; }

case $STEP in
state)
  { for n in $SITES graft-m4a-edge; do echo "$(deployment $n)"; done
    echo "edge FORMATS_ENABLED: $(plain graft-m4a-edge | jq -c '.FORMATS_ENABLED | split(",") as $f | {formats: ($f | length), missing: (["32.55", "18.21", "32.52"] - $f)}')"
    echo "site a: $(plain graft-m4a-site-a | jq -c '{GRAFTYARD_INSIGHTS, GRAFTYARD_REPO_AUDIT, GRAFTYARD_AUDIT}')"
    view 0 | jq -c '{count, current, controller_pin, agents_slots: (.slots | {AgentsAppKey, WorkspaceAppKey})}'
    echo "runner scripts $P-: $(rapi /workers/scripts | jq -c --arg p "$P-" '[.result[].id | select(startswith($p))]')"
    echo "agents containers: $(containers | jq -sc .)"
    spend
  } 2>&1 | log ;;
site)
  { [ -s "$O/cost.start" ] || { cost >"$O/cost.start"; date -u +%s >"$O/cost.from"; }
    stopped && { echo "not run: past the stop"; exit 3; }
    live_guard $SITES   # F297: the live vars below come from the deployed version
    grep -q "build exit 0" "${SITE_BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
    live=$(plain graft-m4a-site-a)
    VARS=()
    while IFS= read -r kv; do VARS+=(--var "$kv"); done < <(echo "$live" | jq -r 'to_entries[]
      | select(.key | test("^(SITE_ID|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_INSIGHTS|GRAFTYARD_EDGE_ORIGIN|GRAFTYARD_REPO_AUDIT)$") | not) | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${VARS[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    echo "added: GRAFTYARD_REPO_AUDIT=1; insights on; image ${IMG##*@}"
    stream=$(live_settings graft-m4a-site-a | jq -r '.result.bindings[] | select(.name == "AUDIT_STREAM") | .pipeline')
    [ -n "$stream" ] && [ "$stream" != null ] || { echo "no AUDIT_STREAM on site a"; exit 1; }
    for n in $SITES; do echo "before $(deployment $n)"; done
    (cd "${SITE_TREE:?}" && node workers/site/deploy.mjs "$W/sites.json" --anchor "$W/install.toml" --image "${IMG:?}" --image-prev "$IMG" \
      --skip-build --test-faults --ops graft-m4a-ops "${VARS[@]}" --var GRAFTYARD_REPO_AUDIT=1 \
      --insights "$STORE/graft-m4a-INSIGHTS_APP_KEY_A" --edge-origin "https://$WD" --audit-stream "$stream" \
      --run-key "$STORE/graft-m4a-run-service-key" --oidc "$STORE" >"$A/site-deploy.raw" 2>&1); rc=$?; echo "deploy exit $rc"
    grep -E "Current Version|rror" "$A/site-deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -6
    [ "$rc" = 0 ] && python3 tests/m4/wp3/readers.py record m4a "$(git -C "$SITE_TREE" rev-parse HEAD)" $SITES
    for n in $SITES; do
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[{"cron":"0 0 1 1 *"}]' >/dev/null
      sleep 2
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[]' | jq -c --arg n $n '{($n): .result.schedules}'
      echo "after $(deployment $n)"
      echo "  vars changed: $(diff <(echo "$live" | jq -S 'del(.SITE_ID)') <(plain $n | jq -S 'del(.SITE_ID)') | grep '^[<>]' | grep -v GRAFTYARD_SITES | cut -c1-70 | tr '\n' ' ')"
    done
  } 2>&1 | log ;;
edge)
  { stopped && { echo "not run: past the stop"; exit 3; }
    live_guard graft-m4a-edge   # F297: the live vars below come from the deployed version
    [ -d "${WEB:?WEB, the web build}" ] || { echo "no web build at $WEB"; exit 1; }
    ADD=32.55,18.21,32.52
    python3 tests/m4/wp3/readers.py check m4a $ADD || { echo "not run: a site does not read a format this day adds (F167)"; exit 3; }
    before=$(plain graft-m4a-edge); echo "$before" | jq -S . >"$A/edge-before.json"
    fmt=$(echo "$before" | jq -r .FORMATS_ENABLED)
    for f in ${ADD//,/ }; do case ",$fmt," in *",$f,"*) ;; *) fmt="$fmt,$f" ;; esac; done
    KEEP=()
    while IFS= read -r kv; do KEEP+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
      | select(.key | test("^(FORMATS_ENABLED|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES)$") | not)
      | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${KEEP[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    echo "edge from EDGE_TREE $(git -C "${EDGE_TREE:?}" rev-parse --short HEAD)"
    echo "before $(deployment graft-m4a-edge)"
    (cd "$EDGE_TREE" && export PATH=$HOME/.cargo/bin:$PATH && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 \
      node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m4a-edge --test-faults --anchor "$W/install.toml" \
        --ops graft-m4a-ops --web "$WEB" "${KEEP[@]}" --var "FORMATS_ENABLED=$fmt" >"$A/edge-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$A/edge-deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -4
    plain graft-m4a-edge | jq -S . >"$A/edge-after.json"
    echo "plain-text diff (only FORMATS_ENABLED may change):"
    diff "$A/edge-before.json" "$A/edge-after.json" | grep '^[<>]' | grep -v GRAFTYARD_SITES | sed -E 's/.*(.{60})$/…\1/'
    echo "after $(deployment graft-m4a-edge)"
    (cd "$EDGE_TREE" && python3 tests/fanout/edgever.py "$A/edge-deploy.raw" graft-m4a-edge); echo "edgever exit $?"
    spend
  } 2>&1 | log ;;
agents)
  { stopped && { echo "not run: past the stop"; exit 3; }
    export HARNESS_REPO=m3org/lf19-$TAG WEBHOOK_URL=$FRONT_URL/
    for s in init register keys infra; do day $s >/dev/null 2>&1; e=$?; echo "$s exit $e"; [ $e -eq 0 ] || exit 1; done
    ids
    # Slot B of both Apps, staged before any deploy so every script binds both slots (`graftyard agents rotate`).
    for app in graftyard-agent:$APP graftyard-workspace:$WS; do
      rm -f "$K/agents/agents-rotate-${app%%:*}.request.json"
      runner "$G" --config "$W/install.toml" agents rotate --app "${app%%:*}" --app-id "${app##*:}" \
        --account "$CLOUDFLARE_RUNNER_ACCOUNT_ID" --out "$K/agents" 2>&1 | grep -v "^ *$" | cut -c1-160; echo "rotate ${app%%:*} exit ${PIPESTATUS[0]}"
    done
    # PUTAPPS=1 (r2, after a row left both Apps' slots at 1): commit both rotate PutApps now, so each record lists the B
    # key the scripts sign with from the start. The PutApp clears graftyard-agent's webhook; `hook` below sets it again.
    if [ -n "${PUTAPPS:-}" ]; then
      for appn in graftyard-agent graftyard-workspace; do
        node -e "import('./tests/am1/hosted/lib.mjs').then(async ({must}) => { const [r] = JSON.parse(require('fs').readFileSync('$K/agents/agents-rotate-$appn.request.json')); const o = await must(r.chain, r.cmd); console.log('PutApp ($appn) on ' + r.chain + ': ' + JSON.stringify(o?.ok ? 'ok' : o)); })"
      done
    fi
    TB_EXTRA=$(tb_extra) kr taskbox >/dev/null 2>&1; echo "taskbox exit $?"
    jq -c '{slots, org_concurrency, harness}' "$K/taskbox.json"
    day controller >/dev/null 2>&1; echo "controller exit $?"
    FRONT_SLOTS=$P-AGENTS_APP_KEY_A,$P-AGENTS_APP_KEY_B day front >/dev/null 2>&1; echo "front exit $?"
    FRONTB=1 TB_EXTRA=$(tb_extra) kr taskbox >/dev/null 2>&1; echo "taskbox (front) exit $?"
    day controller >/dev/null 2>&1; echo "controller (front) exit $?"
    # step_dwell_ms 20 minutes: a ControllerRoll's 100% step holds that long, so cell 7 blocks the deploy token while
    # c2 runs at 100% and before IntentDone.
    OPS_EXTRA="{\"webhook_secret\": \"$P-AGENTS_WEBHOOK_SECRET_A\", \"workspace_app_id\": $WS, \"slots\": $TB_SLOTS, \"step_dwell_ms\": 1200000}" \
      day ops 2>&1 | tail -3; echo "ops exit ${PIPESTATUS[0]}"
    jq -c '{webhook_secret, workspace_app_id, slots}' "$K/agents-ops.json"
    for s in probe-deploy install hook; do kr $s >/dev/null 2>&1; e=$?; echo "$s exit $e"; [ $e -eq 0 ] || exit 1; done
    BUNDLES="c1 c2" day bundles 2>&1 | tail -4
    for n in controller front ops; do echo "$(deployment $P-$n "" rapi)"; done
    spend
  } 2>&1 | log ;;
repos)
  { stopped && { echo "not run: past the stop"; exit 3; }; mjs repos "$O" "$TAG"; echo "repos exit $?"; } 2>&1 | log ;;
c1)
  { stopped && { echo "not run: past the stop"; exit 3; }; mjs assign "$O" "$TAG"; echo "c1 exit $?"; spend; } 2>&1 | log ;;
c2)
  APPN=${3:?graftyard-agent or graftyard-workspace}
  { stopped && { echo "not run: past the stop"; exit 3; }
    ids; case $APPN in graftyard-agent) SEC=AgentsAppKey ;; graftyard-workspace) SEC=WorkspaceAppKey ;; *) exit 2 ;; esac
    vers() { for n in controller front ops; do rapi "/workers/scripts/$P-$n/deployments" | jq -r '.result.deployments[0].versions[0].version_id[0:8]'; done | tr '\n' ' '; }
    v0=$(vers); echo "agents script versions before: $v0"
    # The held task: one per App's rotation, on the base, pushing every 60 s while held.
    if [ ! -s "$O/c2-task" ]; then
      t=$(mjs task "$O" "$TAG" "lf19-$TAG" "rotation" | tail -1); echo "$t" >"$O/c2-task"
      id=$(echo "$t" | jq -r .id); mjs hold "$O" "$TAG" "lf19-$TAG" "$id"
      for i in $(seq 1 30); do [ "$(mjs state "$O" "$TAG" "lf19-$TAG" "$id" | tail -1)" = in_progress ] && break; sleep 10; done
    fi
    id=$(jq -r .id "$O/c2-task"); echo "held task $id: $(mjs state "$O" "$TAG" "lf19-$TAG" "$id" | tail -1)"
    p0=$(mjs pushes "$O" "$TAG" "lf19-$TAG" "$id" | grep -c " by "); echo "pushes on its branch before: $p0"
    # The operator's PutApp listing both keys, then the signed Rotate at once (F194: commit it just before).
    req=$K/agents/agents-rotate-$APPN.request.json
    ta=$(date +%s%3N)
    node -e "import('./tests/am1/hosted/lib.mjs').then(async ({must}) => { const [r] = JSON.parse(require('fs').readFileSync('$req')); const o = await must(r.chain, r.cmd); console.log('PutApp ($APPN) on ' + r.chain + ': ' + JSON.stringify(o?.ok ? 'ok' : o)); })"
    tb=$(date +%s%3N); echo "PutApp committed $ta..$tb"
    echo "{\"Intent\": {\"ttl_s\": 21600, \"intent\": {\"Rotate\": {\"secret\": \"$SEC\", \"slot\": 1}}}}" >"$A/rot-$APPN.json"
    sign "$A/rot-$APPN.json" "rot-$APPN" && post "$A/rot-$APPN.signed"
    tr=$(date +%s%3N); echo "Rotate $SEC to slot 1 posted at $tr"
    # Until IntentDone: the view every 15 s; graftyard-agent's hook config every 2 s until the secret is back.
    hookset=; done_at=
    for i in $(seq 1 120); do
      if [ "$APPN" = graftyard-agent ] && [ -z "$hookset" ]; then
        h=$(curl -s -m 20 -X POST -H "x-probe-token: $(cat "$K/probe.token")" -H 'content-type: application/json' --data '{}' "$PROBE_URL/hookget")
        echo "{\"t\": $(date +%s%3N), \"hook\": $(echo "$h" | jq -c '{status, url: .body.url, secret: .body.secret}')}" >>"$O/c2-$APPN-hook.jsonl"
        [ "$(echo "$h" | jq -r .body.secret)" = "********" ] && hookset=$(date +%s%3N) && echo "hook secret set at $hookset"
      fi
      if [ $((i % 8)) -eq 1 ]; then
        c=$(view 0 | jq -c --arg s "$SEC" '{count, current: (.current != null), next: (.current.next // null), slot: .slots[$s]}')
        echo "$(date -u +%T) $c" >>"$O/c2-$APPN-view.txt"
        if [ "$(echo "$c" | jq -r .current)" = false ] && [ "$(echo "$c" | jq -r .slot.slot)" = 1 ]; then done_at=$(date +%s%3N); break; fi
      fi
      sleep 2
    done
    tail -4 "$O/c2-$APPN-view.txt"
    view 0 | jq -c --arg s "$SEC" '[.entries[-8:][] | select(.kind | test("Intent"))]'
    echo "IntentDone seen at ${done_at:-never}; slot now $(view 0 | jq -c --arg s "$SEC" '.slots[$s]')"
    if [ "$APPN" = graftyard-agent ]; then
      echo "unsigned window (PutApp commit to hook secret set): $( [ -n "$hookset" ] && echo "$(( (hookset - tb) / 1000 )) s from the commit's answer, $(( (hookset - ta) / 1000 )) s from its send" || echo unmeasured)"
      body='{"zen":"lf19 rotation check"}'
      sig=$(printf '%s' "$body" | openssl dgst -sha256 -hmac "$(cat "$K/webhook.secret")" | sed 's/.* //')
      s=$(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'x-github-event: ping' -H "x-github-delivery: lf19-$TAG-$(date +%s)" \
        -H "x-hub-signature-256: sha256=$sig" -H 'content-type: application/json' --data "$body" "$FRONT_URL/")
      echo "signed ping through the front after the rotation: $s"
    fi
    v1=$(vers); echo "agents script versions after: $v1 ($( [ "$v0" = "$v1" ] && echo unchanged || echo CHANGED))"
    sleep 90
    p1=$(mjs pushes "$O" "$TAG" "lf19-$TAG" "$id" | grep -c " by "); echo "pushes on its branch after the switch: $p1 (before $p0)"
    echo "box: $(box "$id" | jq -c '{state: .box.task.state, generation: .box.generation, late: .box.late, hold: .box.hold}')"
    spend
  } 2>&1 | log ;;
c3)
  { stopped && { echo "not run: past the stop"; exit 3; }
    id=$(jq -r .id "$O/c2-task"); since=$(( $(cat "$O/cost.from") * 1000 ))
    mjs audit "$O" "$TAG" "$since" "$id" "$id"; echo "c3 exit $?"
  } 2>&1 | log ;;
c4)
  { stopped && { echo "not run: past the stop"; exit 3; }; mjs tests "$O" "$TAG"; echo "c4 exit $?"; spend; } 2>&1 | log ;;
c5)
  { stopped && { echo "not run: past the stop"; exit 3; }; mjs caps "$O" "$TAG"; echo "c5 exit $?"; spend; } 2>&1 | log ;;
c6)
  { stopped && { echo "not run: past the stop"; exit 3; }
    ( umask 077; [ -s "$A/m0.token" ] || python3 -c 'import os; print(os.urandom(24).hex())' >"$A/m0.token" )
    jq -n --arg n $SINK --arg m "$REPO/tests/am3/hosted/lf19-sink.js" '{name: $n, main: $m, compatibility_date: "2026-10-01",
      workers_dev: true, preview_urls: false, durable_objects: {bindings: [{name: "LOG", class_name: "HookLog"}]},
      migrations: [{tag: "v1", new_sqlite_classes: ["HookLog"]}]}' >"$A/sink.json"
    (cd "$A" && runner npx --prefix "$REPO/tests/m0" wrangler deploy -c sink.json 2>&1 | grep -E "Current Version|rror" | tail -2)
    runner npx --prefix tests/m0 wrangler secret put M0_TOKEN --name $SINK <"$A/m0.token" 2>&1 | tail -1
    node tests/am3/hosted/lf19-vendor.mjs run "$O" "lf19-$TAG" "$SINK_URL" "$A/m0.token" "${PUSHES:-100}"; echo "c6 exit $?"
    spend
  } 2>&1 | log ;;
c7)
  { stopped && { echo "not run: past the stop"; exit 3; }
    c1=$(jq -r .release "$K/rel-c1.json"); c2=$(jq -r .release "$K/rel-c2.json"); echo "N c1 $c1, N+1 c2 $c2"
    node tests/m5/bf46/view.mjs pages "$K/pages.json" >/dev/null
    # RESUME=1 picks up a roll already posted (its last Intent) instead of posting another.
    [ -n "${RESUME:-}" ] || "$G" --config "$W/install.toml" release roll "$c2" --entries "$K/pages.json" --key "$W/customer.key" \
      --ttl-s 21600 --edge "$GRAFT_EDGE" 2>&1 | tail -2
    ROLL=$(view 0 | jq -r '[.entries[] | select(.kind == "Intent")][-1].entry' | sed 's/.* id //'); echo "roll $ROLL"
    # c2's controller version, then wait for the agents graft-ops to deploy it at 100% (FIRST_DAY 5 minutes at 1%).
    # The 1% step commits only after the agents graft-ops's next cron and holds FIRST_DAY (5 min): up to 30 minutes.
    for i in $(seq 1 90); do
      d=$(rapi "/workers/scripts/$P-controller/deployments" | jq -c '[.result.deployments[0].versions[] | [.version_id, .percentage]]')
      echo "$(date -u +%T) $d" >>"$O/c7-deploys.txt"
      top=$(echo "$d" | jq -r 'max_by(.[1]) | .[0]'); pct=$(echo "$d" | jq -r 'max_by(.[1]) | .[1]')
      [ -n "${v0:-}" ] || v0=${C1_VERSION:-$(echo "$d" | jq -r 'max_by(.[1]) | .[0]')}
      [ "$pct" = 100 ] && [ "$top" != "$v0" ] && break
      sleep 20
    done
    tail -2 "$O/c7-deploys.txt"; echo "N+1 at 100%: ${top:0:8}"
    if [ -z "${RESUME:-}" ] || [ ! -s "$O/c7-tasks" ]; then
      : >"$O/c7-tasks"
      for l in A B; do
        t=$(mjs task "$O" "$TAG" "lf19-$TAG" "pointer $l" | tail -1); echo "$t" >>"$O/c7-tasks"
        mjs hold "$O" "$TAG" "lf19-$TAG" "$(echo "$t" | jq -r .id)"
      done
    fi
    for id in $(jq -r .id "$O/c7-tasks"); do
      for i in $(seq 1 30); do b=$(box "$id"); [ "$(echo "$b" | jq -r .version)" = "$top" ] && [ "$(echo "$b" | jq -r .running)" = true ] && break; sleep 10; done
      echo "task $id: $(echo "$b" | jq -c '{state: .box.task.state, version: (.version[0:8]), box_version: (.box.version // "" | .[0:8]), running}')"
    done
    day block >/dev/null 2>&1; echo "deploy token blocked at $(date -u +%T)"
    sleep 20
    v=$(view 0); echo "$v" | jq -c '{count, state: .current.state, next: .current.next}'
    echo "$v" | jq -r .keys_entry >/dev/null
    # The roll's pre-signed undo: the ControllerPointer to N (c1).
    echo "{\"Undo\": {\"intent\": \"$ROLL\", \"entry\": {\"ControllerPointer\": {\"pin\": \"$c1\"}}}}" >"$A/undo.json"
    "$G" --config "$W/install.toml" release entry "$A/undo.json" --out "$A/undo.unsigned" >/dev/null &&
      "$G" sign "$A/undo.unsigned" --out "$A/undo.signed" --key "$W/customer.key" >/dev/null
    t0=$(date +%s%3N); a=$(post "$A/undo.signed"); t1=$(date +%s%3N)
    echo "ControllerPointer pin c1: $a ($t0..$t1)"
    echo "{\"t0\": $t0, \"t1\": $t1}" >"$O/c7-pointer.json"
    view 0 | jq -c '{count, controller_pin, state: .current.state}'
    for i in $(seq 1 60); do
      for id in $(jq -r .id "$O/c7-tasks"); do
        echo "{\"t\": $(date +%s%3N), \"task\": \"$id\", \"box\": $(box "$id" | jq -c '{state: .box.task.state, hold: .box.hold, running, version: (.version // "" | .[0:8]), generation: .box.generation, late: .box.late}')}" >>"$O/c7-boxes.jsonl"
      done
      sleep 2
    done
    for id in $(jq -r .id "$O/c7-tasks"); do
      h=$(jq -r --arg id "$id" 'select(.task == $id and .box.hold != null and .box.running == false) | .t' "$O/c7-boxes.jsonl" | head -1)
      echo "task $id held $( [ -n "$h" ] && echo "$(( (h - t1) / 1000 )) s after the pointer's answer ($(( (h - t0) / 1000 )) s after its post)" || echo NEVER in 120 s)"
      after=$(mjs pushes "$O" "$TAG" "lf19-$TAG" "$id" | awk -v t=$((t1 / 1000)) '{n = $NF; if (n + 0 > t) c++} END {print c + 0}')
      echo "  pushes on its branch committed after the pointer: $after"
    done
    day unblock >/dev/null 2>&1; echo "deploy token unblocked at $(date -u +%T): the undo deploys c1, and the boxes resume there"
    for i in $(seq 1 20); do c=$(view 0 | jq -c '{count, current: (.current != null), controller_pin}'); [ "$(echo "$c" | jq -r .current)" = false ] && break; sleep 20; done
    echo "after: $c; $(deployment $P-controller "" rapi)"
    for id in $(jq -r .id "$O/c7-tasks"); do echo "task $id: $(box "$id" | jq -c '{state: .box.task.state, hold: .box.hold, running, version: (.version // "" | .[0:8])}')"; done
    spend
  } 2>&1 | log ;;
n)
  { stopped && { echo "not run: past the stop"; exit 3; }
    rel=$(jq -r .release "$K/rel-c1.json"); echo "c1 release $rel"
    for i in $(seq 1 30); do view 0 | jq -e --arg r "${rel:0:8}" '.uploads | index($r)' >/dev/null && break; sleep 20; done
    echo "uploads hold c1: $(view 0 | jq -c --arg r "${rel:0:8}" '.uploads | index($r) != null'), c2: $(view 0 | jq -c --arg r "$(jq -r .release "$K/rel-c2.json" | cut -c1-8)" '.uploads | index($r) != null')"
    day block >/dev/null 2>&1; echo "deploy token blocked"
    node tests/m5/bf46/view.mjs pages "$K/pages.json" >/dev/null
    "$G" --config "$W/install.toml" release roll "$rel" --entries "$K/pages.json" --key "$W/customer.key" --ttl-s 21600 \
      --edge "$GRAFT_EDGE" 2>&1 | tail -2
    ROLL=$(view 0 | jq -r '[.entries[] | select(.kind == "Intent")][-1].entry' | sed 's/.* id //')
    echo "{\"Abort\": {\"intent\": \"$ROLL\", \"target\": \"$rel\"}}" >"$A/abort.json"
    sign "$A/abort.json" abort && post "$A/abort.signed"
    day unblock >/dev/null 2>&1; echo "deploy token unblocked"
    for i in $(seq 1 30); do c=$(view 0 | jq -c '{count, current: (.current != null), controller_pin, rolled: .rolled.Controller}'); [ "$(echo "$c" | jq -r .current)" = false ] && break; sleep 20; done
    echo "after: $c"
    echo "$(deployment $P-controller "" rapi)"
  } 2>&1 | log ;;
free | teardown)
  { for f in "$O"/c2-task "$O"/caps.json "$O"/c7-tasks; do
      [ -s "$f" ] && for id in $(jq -r '.. | objects | select(has("id")) | .id' "$f"); do mjs release "$O" "$TAG" "lf19-$TAG" "$id" 2>&1 | tail -1
        node -e "import('./tests/am1/hosted/lib.mjs').then(async ({api, tokens}) => console.log('cancel $id', (await api('POST', '/api/graftyard/v1/repos/m3org/lf19-$TAG/tasks/$id/cancel', tokens.admin)).status))"; done
    done
    [ "$STEP" = free ] && exit 0
    mjs teardown "$O" "$TAG"
    [ -s "$O/c6-vendor.json" ] && node tests/am3/hosted/lf19-vendor.mjs teardown "$O" 2>&1 | tail -3
    runner npx --prefix tests/m0 wrangler delete --name $SINK --force 2>&1 | tail -1
    kr teardown 2>&1 | tail -8; echo "kill-row teardown exit ${PIPESTATUS[0]}"
    left=$(rapi "/workers/durable_objects/namespaces?per_page=100" | jq -c --arg p "$P-" '[.result[]? | select(.script // "" | startswith($p)) | .name]')
    echo "box namespaces after: $left"; [ "$left" = "[]" ] || echo "TEARDOWN FAILED: TaskBox storage and alarms remain: $left"
    for i in 1 2 3 4 5 6; do c=$(containers | jq -s '[.[] | select(.running > 0)]'); [ "$c" = "[]" ] && break; sleep 10; done
    echo "agents containers running: $c"; [ "$c" = "[]" ] || echo "TEARDOWN FAILED: agents containers still running: $c"
    GRAFT_EDGE=https://$WD INSTALL=graft-m4a python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -4; echo "sweep exit ${PIPESTATUS[0]}"
    for f in "$A"/m0.token; do [ -f "$f" ] && shred -u "$f"; done
    spend
  } 2>&1 | log
  [ "$STEP" = teardown ] && if grep -q "TEARDOWN FAILED\|SWEEP FAILED\|teardown exit [^0]\|sweep exit [^0]" "$L"; then echo "FAIL: containers left running or teardown failed" >&2; exit 2; fi ;;
cost) spend 2>&1 | log ;;
*) echo "step: state site edge agents n repos c1 c2 c3 c4 c5 c6 c7 free teardown cost"; exit 2 ;;
esac
