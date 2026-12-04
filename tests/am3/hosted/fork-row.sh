#!/bin/bash
# BF-79 and the fork-mode lines on graft-m4a (`tests/am3/results/fork-hosted-plan.md`): one site day, one edge day
# adding the forks formats and 32.39, the agents half in fork mode, the lines (`fork.mjs`), a teardown that fails
# loudly on any running container, and the cost. A copy of `inrepo-row.sh` with this row's tag, stop and lines. One
# step per call, each logged to tests/am3/raw/fork-<tag>/<step>.log; the days log under tests/m4/raw/wp3/fork/<tag>/.
#
#   bash tests/am3/hosted/fork-row.sh <tag> <step>
#
# Steps, in order:
#   state      the install's scripts and formats, the row's spend so far against the $3.50 stop (STOP printed past it)
#   site       a site day from TREE (test-faults build done, BUILD_LOG ending "build exit 0"), every live GRAFTYARD_*
#              flag of site a kept, nothing added: the task App's lease rule and the delivery's `workspace` on every
#              member
#   edge       an edge day from TREE: the live FORMATS_ENABLED (all of it) plus ADDFMT, only after `state` shows all
#              three sites on the site day's versions. ADDFMT defaults to the forks formats (18.16, 16.4, 33.1, 32.34),
#              32.39, and AM4-WP3's 18.17, 20.4 and 17.4, so this one edge day also serves LF-18 (lead, 2026-12-03)
#   agents     the kill row's agents half under this tag (as inrepo-row.sh)
#   repo | reader | big | forks | stopped | cross | j2forks | j2 | forksgone | siteclones | leader | lf9 | b036 | a3 |
#   a3inrepo | l012      `fork.mjs <line>`
#   alarms     F299: each timed-out pointer read since a3.t0 and when the box's next alarm came (runner account)
#   f305       F305: the edge's `workspace_base:` and `graftyard_task:` lines and its token requests since a3.t0
#   shardstop  every shard container stopped (fb2, F282's clause (1)); bslog  the base network's backstop counts
#   teardown   as inrepo-row.sh's, plus the row's forks deleted
#   cost       graft-m4a and the runner account since `site`
#
# Needs `source tests/am1/lf13/env-m4a.sh`, CLOUDFLARE_* and CLOUDFLARE_RUNNER_*, CF_WORKERS_SUBDOMAIN and
# CF_RUNNER_WORKERS_SUBDOMAIN, ~/.graft-m4a, TREE, BUILD_LOG and WEB. CF_SECRETS_STORE_ID is read from the install
# account's one Secrets Store when unset.
set -uo pipefail
if [ -z "${CF_SECRETS_STORE_ID:-}" ]; then
  CF_SECRETS_STORE_ID=$(curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
    "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID/secrets_store/stores" | jq -r '[.result[]?.id] | if length == 1 then .[0] else empty end')
  export CF_SECRETS_STORE_ID
fi
: "${CF_SECRETS_STORE_ID:?export CF_SECRETS_STORE_ID, as M4-WP4 requires (the install account has no single store)}"
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/am3/raw/fork-$TAG; mkdir -p "$O"
D=$REPO/tests/m4/raw/wp3/fork/$TAG; mkdir -p "$D"
W=$HOME/.graft-m4a; K=$W/kill
WD=graft-m4a-edge.$CF_WORKERS_SUBDOMAIN.workers.dev
FRONT_URL=https://graft-agents-m4a-front.$CF_RUNNER_WORKERS_SUBDOMAIN.workers.dev
PROBE_URL=https://graft-agents-m4a-probe.$CF_RUNNER_WORKERS_SUBDOMAIN.workers.dev
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
RB="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_RUNNER_ACCOUNT_ID"
STOP=${STOP:-3.50}
AP=graft-agents-m4a
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$1" "${@:2}"; }
source "${REPO}/tests/fanout/live.sh"
rapi() { curl -s -H "Authorization: Bearer $CLOUDFLARE_RUNNER_API_TOKEN" "$1" "${@:2}"; }
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CLOUDFLARE_RUNNER_ACCOUNT_ID/<runner-account>/g" \
  -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s/$CF_RUNNER_WORKERS_SUBDOMAIN/<runner-sub>/g" -e "s/$CF_SECRETS_STORE_ID/<install-store>/g" \
  -e "s/$(cat "$HOME/.graft-m4a/runner-store")/<runner-store>/g" -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { ${3:-api} "${2:-$B}/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
spend() {  # graft-m4a and the runner account (graft-agents-m4a- and graft-runners) since `site`
  local from; from=$(date -u -d @"$(cat "$O/cost.from")" +%FT%TZ)
  a=$(PREFIX=graft-m4a python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  r=$(CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN PREFIX=graft-agents-m4a \
    python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  h=$(CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN PREFIX=graft-runners \
    python3 tests/fanout/acctcost.py "$from" | head -1 | jq -r '.prefix_usd // 0')
  echo "row since $from: graft-m4a \$$a, graft-agents-m4a- \$$r, graft-runners \$$h, total \$$(python3 -c "print(round($a + $r + $h, 3))") (stop \$$STOP)"
  python3 -c "import sys; sys.exit(0 if $a + $r + $h < $STOP else 1)" || echo "STOP: the row passed its \$$STOP stop"
}
# The agents Release view (fh5's `roll` and `pin`): every page replayed by relview against the install's anchor, and a
# customer-signed entry bound to its last digest, as lf19.sh's.
ANCHOR=$(grep -E '^(install|customer_key) ' "$W/install.toml" | sed -E 's/.*= *"([^"]*)"/\1/' | xargs)
view() { node tests/m5/bf46/view.mjs pages "$K/pages.json" >/dev/null && "${RELVIEW:?}" $ANCHOR "${1:-0}" <"$K/pages.json"; }
post() { "${G:?}" --config "$W/install.toml" release post "$1" --edge "$GRAFT_EDGE" 2>&1; }
sign() {
  local v; v=$(view 0)
  echo "$v" | jq -r .keys_entry | python3 -c "import sys; sys.stdout.buffer.write(bytes.fromhex(sys.stdin.read().strip()))" >"$K/keys.entry"
  "$G" --config "$W/install.toml" release entry "$1" --out "$K/$2.unsigned" --prev "$(echo "$v" | jq -r .prev)" --keys "$K/keys.entry" >/dev/null &&
    "$G" sign "$K/$2.unsigned" --out "$K/$2.signed" --key "$W/customer.key" >/dev/null
}
# graft-runners' Sandboxes that run, as one number (L0-04's runner; teardown fails while any runs).
runners_running() {
  rapi "$RB/containers/applications" | jq -r '.result[]? | select(.name | startswith("graft-runners-")) | .id' |
    while read -r id; do rapi "$RB/containers/applications/$id/instances?per_page=1000" |
      jq '[.result.instances[]? // .result[]? | select(.status.state == "running" or .state == "running")] | length'; done |
    awk '{s += $1} END {print s + 0}'
}
# BF-76's site day: every live GRAFTYARD_* flag of site a that BF-73's day does not set itself is passed on as it is.
site_day() {
  # GRAFTYARD_INSIGHTS and GRAFTYARD_EDGE_ORIGIN belong to `deploy.mjs --insights` (AM4-WP2's consumer), so they are
  # never carried as plain vars. Without INSIGHTS=1 the day drops them and the `INSIGHTS_APP_KEY_A` binding (fh2, the
  # lead: main then lacked F206) and the store secret stays for the next AM4 day.
  local sets='^GRAFTYARD_(HOST|ACTIVITY|AUDIT|APP_HOOKS|PR_TRIGGER|ACTIONS_CACHE|JOB_TOKENS|OIDC_HEAD_REF|OIDC_CLAIMS|PUSH_TRIGGER|SITES|INSTALL|CUSTOMER_KEY|INSIGHTS|EDGE_ORIGIN|GENESIS.*)$'
  local extra
  extra=$(live_settings graft-m4a-site-a |
    jq -r --arg s "$sets" '[.result.bindings[] | select(.type == "plain_text" and (.name | test("^GRAFTYARD_")) and (.name | test($s) | not)) | "--var \(.name)=\(.text)"] | join(" ")')
  # INSIGHTS=1 (fb1, the lead: F206 is on main) keeps the consumer: `--insights` sets both vars, the binding and
  # `global_fetch_strictly_public` again, through EXTRA, which row.sh splices into the deploy line.
  if [ "${INSIGHTS:-}" = 1 ]; then
    extra="$extra --insights $CF_SECRETS_STORE_ID/graft-m4a-INSIGHTS_APP_KEY_A --edge-origin https://$WD"
    echo "kept as live: ${extra%% --insights*}; insights: on (--insights, --edge-origin https://<sub>)"
  else
    echo "kept as live: ${extra:-none}; added: none; dropped: GRAFTYARD_INSIGHTS, GRAFTYARD_EDGE_ORIGIN, INSIGHTS_APP_KEY_A"
  fi
  grep -q "build exit 0" "${BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
  mkdir -p "$HOME/bf71" && cp "$BUILD_LOG" "$HOME/bf71/site-build.log"
  ROW=fork CLAIMS=1 EXTRA="$extra" HOSTV=$WD IMGV=${IMGV:-} bash "$REPO/tests/m4/wp3/bf74/row.sh" "$TAG/site${IMGV:+-img}" site
}

case $STEP in
state)
  { for n in graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c graft-m4a-edge graft-m4a-ops; do
      echo "$(deployment $n) $(live_settings "$n" | jq -c '[.result.bindings[] | select(.type == "plain_text" and (.name | test("FORMATS_ENABLED"))) | (.text | split(",")) as $f | "\(.name)=\($f | length), fork formats missing: \(["18.16", "16.4", "33.1", "32.34", "32.39", "18.17", "20.4", "17.4"] - $f)"]')"
    done
    [ -s "$O/cost.from" ] && spend
  } 2>&1 | log ;;
site) { [ -s "$O/cost.from" ] || date -u +%s >"$O/cost.from"; spend; site_day; } 2>&1 | log ;;
edge)
  { spend
    [ -d "${WEB:?WEB, the web build}" ] || { echo "no web build at $WEB"; exit 1; }
    echo "edge from TREE $(git -C "${TREE:?}" rev-parse --short HEAD)"
    [ -d /tmp/bf71web ] && { rm -rf /tmp/bf71web.prev; mv /tmp/bf71web /tmp/bf71web.prev; }
    cp -r "$WEB" /tmp/bf71web
    ROW=fork ADDFMT=${ADDFMT-18.16,16.4,33.1,32.34,32.39,18.17,20.4,17.4} HOSTV=$WD bash "$REPO/tests/m4/wp3/bf74/row.sh" "$TAG" edge
    live=$(live_settings graft-m4a-edge | jq -r '.result.bindings[] | select(.name == "FORMATS_ENABLED") | .text')
    echo "FORMATS_ENABLED now $(echo "$live" | tr ',' '\n' | wc -l) formats; missing of ADDFMT: $(for f in ${ADDFMT-18.16 16.4 33.1 32.34 32.39 18.17 20.4 17.4}; do f=${f//,/ }; for g in $f; do echo ",$live," | grep -q ",$g," || printf '%s ' "$g"; done; done)"
  } 2>&1 | log ;;
agents)
  # The harness pushes twice to this row's repository, then holds while `hold/<task>` exists, then reports `Finished`.
  { spend
    for s in init register keys infra taskbox controller front FRONTB probe-deploy install hook; do
      if [ $s = FRONTB ]; then
        HARNESS_REPO=m3org/fork-$TAG HARNESS_PUSHES=2 FRONTB=1 bash tests/am3/hosted/kill-row.sh "$TAG" taskbox >/dev/null 2>&1
        echo "kill-row FRONTB taskbox exit $?"; s=controller
      fi
      HARNESS_REPO=m3org/fork-$TAG HARNESS_PUSHES=2 bash tests/am3/hosted/kill-row.sh "$TAG" $s >/dev/null 2>&1; e=$?
      echo "kill-row $s exit $e"; [ $e -eq 0 ] || break
    done
  } 2>&1 | log ;;
repo | reader | big | forks | stopped | cross | j2forks | j2 | forksgone | siteclones | leader | lf9 | b036 | a3 | a3inrepo | l012)
  { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; exit 3; }
    [ "$STEP" = a3 ] && date +%s%3N >"$O/a3.t0"
    PROBE_URL=$PROBE_URL node tests/am3/hosted/fork.mjs "$STEP" "$O" "fork-$TAG" "$K/ctrl.token" "$FRONT_URL"; echo "$STEP exit $?"
  } 2>&1 | log ;;
teardown)
  # A cancelled task's box keeps its alarm (F145) and its storage, so the row deletes them with the controller's
  # `TaskBox` namespace: before, the namespace's objects and 60 s of the controller's alarm lines; after, no namespace
  # named for the controller, so no box alarm can run (TEARDOWN FAILED otherwise).
  { dons() { rapi "$RB/workers/durable_objects/namespaces?per_page=100" | jq -c --arg p "$AP-" '[.result[]? | select(.script // "" | startswith($p)) | {id, name, class}]'; }
    ns=$(dons); echo "box namespaces before: $ns"
    for id in $(echo "$ns" | jq -r '.[].id'); do
      echo "  $id objects: $(rapi "$RB/workers/durable_objects/namespaces/$id/objects?limit=1000" | jq -c '.result | length')"
    done
    CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN \
      timeout 60 npx --prefix tests/m0 wrangler tail $AP-controller --format json >"$O/teardown-ctail.json" 2>/dev/null
    echo "box alarm lines in 60 s before: $(grep -c 'graft-controller: alarm\|alarm:' "$O/teardown-ctail.json")"
    PROBE_URL=$PROBE_URL node tests/am3/hosted/fork.mjs teardown "$O" "fork-$TAG"; echo "fork teardown exit $?"
    bash tests/am3/hosted/kill-row.sh "$TAG" teardown 2>&1 | tail -8; echo "kill-row teardown exit ${PIPESTATUS[0]}"
    left=$(dons); echo "box namespaces after: $left"
    [ "$left" = "[]" ] || echo "TEARDOWN FAILED: TaskBox storage and alarms remain: $left"
    for i in 1 2 3 4 5 6 7 8 9 10 11 12; do n=$(runners_running); [ "$n" = 0 ] && break; sleep 10; done
    echo "graft-runners Sandboxes running: $n"
    [ "$n" = 0 ] || echo "TEARDOWN FAILED: graft-runners Sandboxes still running: $n"
    python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -4; echo "sweep exit ${PIPESTATUS[0]}"
  } 2>&1 | log
  if grep -q "TEARDOWN FAILED\|SWEEP FAILED\|teardown exit [^0]\|sweep exit [^0]" "$L"; then echo "FAIL: containers left running or teardown failed" >&2; exit 2; fi ;;
shardstop)
  # fb2, F282's clause (1): every shard container of the install stopped, so the next clone of each site loads the
  # base's chain from nothing (`siteclones`). The sweep exits 2 if one is still running.
  { python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -6; echo "shardstop exit ${PIPESTATUS[0]}"; } 2>&1 | log ;;
bslog)
  # fb2, F282's clause (1): every shard catch-up and rehydrate line of the base's network in Workers Logs since `site`,
  # each site, with its `backstop` count, and every "have bases no pack provides" line. Passes only with no such line
  # and every catch-up and rehydrate at "backstop":0. A query answers at most 100 events, so a full window is unread:
  # it is halved until no window is full, and one still full at 1 s fails the step (the lead, 2026-12-04).
  { NET=$(head -1 "$O/j2.jsonl" | jq -r .base) FROM=$(( $(cat "$O/cost.from") * 1000 )) TO=$(( $(date +%s) * 1000 )) python3 - <<'PY'
import json, os, re, urllib.request
acct, tok, net = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"], os.environ["NET"]
url = f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/observability/telemetry/query"
def query(script, needle, a, b):
    body = {"queryId": "q", "timeframe": {"from": a, "to": b}, "view": "events", "limit": 100, "parameters": {"filters": [
        {"key": "$metadata.service", "operation": "eq", "type": "string", "value": script},
        {"key": "$metadata.message", "operation": "includes", "type": "string", "value": needle}]}}
    r = urllib.request.Request(url, data=json.dumps(body).encode(), method="POST",
                               headers={"authorization": f"Bearer {tok}", "content-type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60)).get("result", {}).get("events", {}).get("events", [])
frm, to = int(os.environ["FROM"]), int(os.environ["TO"])
tally = {"catchup": {}, "rehydrate": {}, "bases": 0, "full_windows": 0, "no_count": 0}
for site in "abc":
    script = f"graft-m4a-site-{site}"
    for needle, kind in ((f"shard catch-up stored {net}:", "catchup"), (f"shard rehydrate {net}:", "rehydrate"),
                         ("have bases no pack provides", "bases")):
        seen = set()
        todo = [(a, min(to, a + 60_000)) for a in range(frm, to, 60_000)]
        while todo:
            a, b = todo.pop()
            evs = query(script, needle, a, b)
            if len(evs) >= 100:
                if b - a > 1_000:
                    todo += [(a, (a + b) // 2), ((a + b) // 2, b)]
                    continue
                tally["full_windows"] += 1
            for e in evs:
                msg = e.get("$metadata", {}).get("message") or ""
                if (e["timestamp"], msg) in seen:
                    continue
                seen.add((e["timestamp"], msg))
                if kind == "bases":
                    if f"repo:{net}" in msg or f" {net}" in msg:
                        tally["bases"] += 1
                        print(json.dumps({"site": site, "at": e["timestamp"], "bases": msg[:300]}))
                    continue
                m = re.search(r'"backstop":(\d+)', msg)
                if not m:
                    tally["no_count"] += 1
                    continue
                k = m.group(1)
                tally[kind][k] = tally[kind].get(k, 0) + 1
print(json.dumps({"net": int(net), **tally}))
ok = tally["full_windows"] == 0 and tally["bases"] == 0 and tally["no_count"] == 0 and all(set(tally[k]) <= {"0"} for k in ("catchup", "rehydrate")) \
    and sum(tally["catchup"].values()) + sum(tally["rehydrate"].values()) > 0
print("bslog", "PASS" if ok else "FAIL", "(windows still full at 1 s, unread:", tally["full_windows"], ")")
PY
  } 2>&1 | log ;;
agents2)
  # fh5 (F304): the agents half LF-19 r2 ran (`lf19.sh agents`, PUTAPPS=1) for one fork-mode repository: slot B of both
  # Apps staged and both rotate PutApps committed at once (each record then lists the B key the scripts sign with on
  # slot 1, as the view says); every script bound to slots A and B; the agents graft-ops (`webhook_secret`, the
  # workspace App, the slots) and its first cron run; `hook` after the PutApps (they clear graftyard-agent's webhook);
  # then c1, this checkout's TaskBox controller, signed into the agents bucket for `roll`. c1's formats.txt is the one
  # of the install's last rolled release (FMT_FROM, default r9), so c1 reads every enabled format.
  { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; exit 3; }
    P=$AP; RSTORE=$(cat "$W/runner-store")
    TB_SLOTS="{\"AGENT_APP_KEY\": [\"$P-AGENTS_APP_KEY_A\", \"$P-AGENTS_APP_KEY_B\"], \"WORKSPACE_APP_KEY\": [\"$P-WORKSPACE_APP_KEY_A\", \"$P-WORKSPACE_APP_KEY_B\"]}"
    export HARNESS_REPO=m3org/fork-$TAG HARNESS_PUSHES=2 WEBHOOK_URL=$FRONT_URL/
    day() { ROW=kill TB=1 bash tests/am3/hosted/lf7-day.sh "$TAG" "$@"; }
    kr() { bash tests/am3/hosted/kill-row.sh "$TAG" "$@"; }
    runner() { CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN "$@"; }
    for s in init register keys infra; do kr $s >/dev/null 2>&1; e=$?; echo "$s exit $e"; [ $e -eq 0 ] || exit 1; done
    read -r APP WS <"$K/app-ids"; echo "app ids $APP $WS"
    for app in graftyard-agent:$APP graftyard-workspace:$WS; do
      rm -f "$K/agents/agents-rotate-${app%%:*}.request.json"
      runner "$G" --config "$W/install.toml" agents rotate --app "${app%%:*}" --app-id "${app##*:}" \
        --account "$CLOUDFLARE_RUNNER_ACCOUNT_ID" --out "$K/agents" 2>&1 | grep -E "written|exit" | cut -c1-160
      echo "rotate ${app%%:*} exit ${PIPESTATUS[0]}"
    done
    for appn in graftyard-agent graftyard-workspace; do
      node -e "import('./tests/am1/hosted/lib.mjs').then(async ({must}) => { const [r] = JSON.parse(require('fs').readFileSync('$K/agents/agents-rotate-$appn.request.json')); const o = await must(r.chain, r.cmd); console.log('PutApp ($appn) on ' + r.chain + ': ' + JSON.stringify(o?.ok ? 'ok' : o)); })"
    done
    TB_EXTRA="{\"slots\": $TB_SLOTS}" kr taskbox >/dev/null 2>&1; echo "taskbox exit $?"
    day controller >/dev/null 2>&1; echo "controller exit $?"
    FRONT_SLOTS=$P-AGENTS_APP_KEY_A,$P-AGENTS_APP_KEY_B day front >/dev/null 2>&1; echo "front exit $?"
    FRONTB=1 TB_EXTRA="{\"slots\": $TB_SLOTS}" kr taskbox >/dev/null 2>&1; echo "taskbox (front) exit $?"
    jq -c '{slots, agents_front, harness}' "$K/taskbox.json"
    day controller >/dev/null 2>&1; echo "controller (front) exit $?"
    OPS_EXTRA="{\"webhook_secret\": \"$P-AGENTS_WEBHOOK_SECRET_A\", \"workspace_app_id\": $WS, \"slots\": $TB_SLOTS}" \
      day ops 2>&1 | tail -3; echo "ops exit ${PIPESTATUS[0]}"
    for s in probe-deploy install hook; do kr $s >/dev/null 2>&1; e=$?; echo "$s exit $e"; [ $e -eq 0 ] || exit 1; done
    tail -3 "tests/am3/raw/kill-$TAG/hook.log"
    mkdir -p "$W/wp3"; api "$B/r2/buckets/graft-m4a-releases/objects/${FMT_FROM:-r9}/formats.txt" >"$W/wp3/formats.txt"
    echo "formats.txt from ${FMT_FROM:-r9}: $(tr '\n' ' ' <"$W/wp3/formats.txt")"
    BUNDLES=c1 day bundles 2>&1 | tail -3
    for n in controller front ops; do echo "$(deployment $P-$n "$RB" rapi)"; done
  } 2>&1 | log ;;
roll)
  # fh5 (F304, the lead's ruling): a ControllerRoll to c1 made as LF-19's N was (`lf19.sh n`). The deploy token is
  # blocked so the agents graft-ops cannot step R in beside N (N's version, the pin LF-19 r2 left, is deleted), the
  # customer's Abort to c1 at step 0 has graft-ops deploy c1 at 100%, then the token is unblocked. The roll clears
  # the view's ControllerPointer (`group.rs`: the next intent that rolls a pinned script clears its pin).
  { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; exit 3; }
    day() { ROW=kill TB=1 bash tests/am3/hosted/lf7-day.sh "$TAG" "$@"; }
    rel=$(jq -r .release "$K/rel-c1.json"); echo "c1 release $rel"
    for i in $(seq 1 30); do view 0 | jq -e --arg r "${rel:0:8}" '.uploads | index($r)' >/dev/null && break; sleep 20; done
    echo "uploads hold c1: $(view 0 | jq -c --arg r "${rel:0:8}" '.uploads | index($r) != null')"
    echo "before: $(view 0 | jq -c '{count, current: (.current != null), controller_pin, rolled: .rolled.Controller}')"
    day block >/dev/null 2>&1; echo "deploy token blocked"
    node tests/m5/bf46/view.mjs pages "$K/pages.json" >/dev/null
    "$G" --config "$W/install.toml" release roll "$rel" --entries "$K/pages.json" --key "$W/customer.key" --ttl-s 21600 \
      --edge "$GRAFT_EDGE" 2>&1 | tail -2
    ROLL=$(view 0 | jq -r '[.entries[] | select(.kind == "Intent")][-1].entry' | sed 's/.* id //')
    echo "{\"Abort\": {\"intent\": \"$ROLL\", \"target\": \"$rel\"}}" >"$K/abort.json"
    sign "$K/abort.json" abort && echo "Abort: $(post "$K/abort.signed")"
    day unblock >/dev/null 2>&1; echo "deploy token unblocked"
    for i in $(seq 1 30); do c=$(view 0 | jq -c '{count, current: (.current != null), controller_pin, rolled: .rolled.Controller}'); [ "$(echo "$c" | jq -r .current)" = false ] && break; sleep 20; done
    echo "after: $c"
    echo "$(deployment $AP-controller "$RB" rapi)"
  } 2>&1 | log ;;
pin)
  # fh5, before the task: what a box's alarm will read. The view's ControllerPointer (`controller_pin`), the
  # controller's deployment, and graft-agents-front's own view (`/_agents_front/status`, `view.controller`, what its
  # pointer answer carries). PASS when the controller runs one version at 100% and neither view names another
  # version, so `TaskBox::held_for` holds no box (F304).
  { v=$(view 0 | jq -c '{count, current: (.current != null), controller_pin, rolled: .rolled.Controller}'); echo "view: $v"
    dep=$(rapi "$RB/workers/scripts/$AP-controller/deployments" | jq -c '[.result.deployments[0].versions[]? | [.version_id, .percentage]]')
    echo "controller deployment: $dep"
    st=$(curl -s -H "x-front-token: $(cat "$K/front.token")" "$FRONT_URL/_agents_front/status" | jq -c '{agentsFront, view: (.view | {controller, index, failing})}')
    echo "front: $st"
    live=$(echo "$dep" | jq -r 'if length == 1 and .[0][1] == 100 then .[0][0] else "" end')
    pin=$(echo "$v" | jq -r '.controller_pin // ""'); fpin=$(echo "$st" | jq -r '.view.controller // ""')
    if [ -n "$live" ] && { [ -z "$pin" ] || [ "$pin" = "$live" ]; } && { [ -z "$fpin" ] || [ "$fpin" = "$live" ]; }; then
      echo "pin PASS: controller $live at 100%, view pin ${pin:-none}, front pin ${fpin:-none}"
    else
      echo "pin FAIL: controller ${live:-split $dep}, view pin ${pin:-none}, front pin ${fpin:-none}"
    fi
  } 2>&1 | log ;;
f305)
  # F305's reason (`workspace_base`'s one `Ok(None)`, main `dc812845`): every edge line since `a3.t0` that names
  # `workspace_base:` (the check that found a repository no workspace fork) or `graftyard_task:` (a fork read that did
  # not answer, then a 503), and every installation token request with its status and wall time. A 422 next to a
  # `workspace_base:` line names the check that sent the token to the task check; a 422 with neither line is a new gap.
  { FROM=$(cat "$O/a3.t0") TO=${F305_TO:-$(date +%s%3N)} python3 - <<'PY'
import json, os, urllib.request
acct, tok = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
url = f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/observability/telemetry/query"
def query(a, b, needle):
    f = [{"key": "$metadata.service", "operation": "eq", "type": "string", "value": "graft-m4a-edge"}]
    if needle: f.append({"key": "$metadata.message", "operation": "includes", "type": "string", "value": needle})
    body = {"queryId": "q", "timeframe": {"from": a, "to": b}, "view": "events", "limit": 100, "parameters": {"filters": f}}
    r = urllib.request.Request(url, data=json.dumps(body).encode(), method="POST",
                               headers={"authorization": f"Bearer {tok}", "content-type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60)).get("result", {}).get("events", {}).get("events", [])
def events(a, b, needle):
    out, todo, full = {}, [(a, b)], 0
    while todo:
        x, y = todo.pop(); ev = query(x, y, needle)
        if len(ev) >= 100:
            if y - x > 1000: todo += [(x, (x + y) // 2), ((x + y) // 2, y)]; continue
            full += 1
        for e in ev:
            out[(e["timestamp"], e.get("$workers", {}).get("requestId"), (e.get("$metadata") or {}).get("message"))] = e
    return sorted(out.values(), key=lambda e: e["timestamp"]), full
frm, to = int(os.environ["FROM"]), int(os.environ["TO"])
lines, reqs, full = [], [], 0
for needle in ("workspace_base:", "graftyard_task:"):
    ev, f = events(frm, to, needle); full += f
    lines += [(e["timestamp"], e["$metadata"]["message"]) for e in ev]
ev, f = events(frm, to, "access_tokens"); full += f
for e in ev:
    w = e.get("$workers", {}); x = w.get("event") or {}
    if "access_tokens" in str(x.get("path", "")):
        reqs.append((e["timestamp"], (x.get("response") or {}).get("status"), w.get("wallTimeMs")))
for t, m in sorted(set(lines)): print(json.dumps({"at": t, "line": m}))
for t, st, wall in sorted(set(reqs)): print(json.dumps({"at": t, "access_tokens": st, "wall_ms": wall}))
refused = [r for r in reqs if r[1] == 422]
reasons = sorted({m.split(": ", 2)[-1] for _, m in lines if m.startswith("workspace_base:")})
# F305 (a), fh7: a forming fork's token answers 503 and logs "...; forming, retry"; the retry after it should be 201
# within 90 s of the task's create. `forming` pairs each forming line with the first 201 after it.
forming = [t for t, m in sorted(set(lines)) if m.endswith("; forming, retry")]
retried = [next(((t2, w) for t2, st, w in sorted(set(reqs)) if st == 201 and t2 > t), None) for t in forming]
print(json.dumps({"token_requests": len(reqs), "refused_422": len(refused), "unavailable_503": sum(r[1] == 503 for r in reqs),
    "forming_lines": len(forming), "forming_then_201_ms": [r[0] - t if r else None for t, r in zip(forming, retried)],
    "workspace_base_lines": sum(m.startswith("workspace_base:") for _, m in lines),
    "unread_lines": sum(m.startswith("graftyard_task:") for _, m in lines), "reasons": reasons, "full_windows": full,
    "verdict": ("422 named" if reasons else "422 with no reason line") if refused
    else ("forming, then 201" if all(retried) else "forming, no 201 after") if forming else "no 422"}))
PY
  } 2>&1 | log ;;
alarms)
  # fh5, F299 hosted: every TaskBox alarm of the controller and every `/_agents_front/pointer` call since `a3.t0`, from
  # Workers Logs on the runner account. A pointer call over POINTER_READ_MS (2 s) or not answered 200 is a read the box
  # took as `Pointer::Unread`; F299 then wants the box's next alarm within POINTER_TTL (5 s), and HEARTBEAT (30 s)
  # after every answered read. Since F299's fix (main `dc812845`) the POINTER_TTL counts from the read, so an Unread
  # passes when the next alarm starts by the read's end plus 5 s, or as its alarm ends if the alarm ran past that.
  # Prints each Unread with both gaps and its verdict, and the distribution of gaps between one alarm's end and the
  # next one's start. No Unread in the window means F299 was not exercised. An Unread inside the alarm that ends the
  # task (its `PATCH completed|failed|cancelled|timed_out` line) is excluded: a finished box arms no alarm (fh6).
  { FROM=$(cat "$O/a3.t0") TO=${ALARMS_TO:-$(date +%s%3N)} CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_RUNNER_ACCOUNT_ID \
      CLOUDFLARE_API_TOKEN=$CLOUDFLARE_RUNNER_API_TOKEN AP=$AP python3 - <<'PY'
import json, os, urllib.request
acct, tok, ap = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"], os.environ["AP"]
url = f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/observability/telemetry/query"
def query(script, a, b):
    body = {"queryId": "q", "timeframe": {"from": a, "to": b}, "view": "events", "limit": 100, "parameters": {"filters": [
        {"key": "$metadata.service", "operation": "eq", "type": "string", "value": script}]}}
    r = urllib.request.Request(url, data=json.dumps(body).encode(), method="POST",
                               headers={"authorization": f"Bearer {tok}", "content-type": "application/json"})
    return json.load(urllib.request.urlopen(r, timeout=60)).get("result", {}).get("events", {}).get("events", [])
def events(script, a, b):
    out, todo, full = {}, [(a, b)], 0
    while todo:
        x, y = todo.pop(); ev = query(script, x, y)
        if len(ev) >= 100:
            if y - x > 1000: todo += [(x, (x + y) // 2), ((x + y) // 2, y)]; continue
            full += 1
        # A request's console lines share its end timestamp and request id with its invocation event, so the key
        # names the message too.
        for e in ev: out[(e["timestamp"], e.get("$workers", {}).get("requestId"), (e.get("$metadata") or {}).get("message"))] = e
    return sorted(out.values(), key=lambda e: e["timestamp"]), full
frm, to = int(os.environ["FROM"]), int(os.environ["TO"])
ctl, f1 = events(f"{ap}-controller", frm, to)
# An invocation's event is stamped at its end and carries its wall time; console lines carry none and are skipped.
# The box arms its next alarm at the end of the alarm (`heartbeat`), so a gap runs from one alarm's end to the next's start.
alarms = sorted({(e["timestamp"] - e["$workers"]["wallTimeMs"], e["timestamp"]) for e in ctl
                 if e.get("$workers", {}).get("eventType") == "alarm" and e["$workers"].get("wallTimeMs") is not None})
fr, f2 = events(f"{ap}-front", frm, to)
reads = [(e["timestamp"], e["$workers"].get("wallTimeMs"), ((e["$workers"].get("event") or {}).get("response") or {}).get("status"))
         for e in fr if (e.get("$workers", {}).get("event") or {}).get("path") == "/_agents_front/pointer"]
unread = [r for r in reads if r[2] != 200 or (r[1] or 0) > 2000]
# The box's PATCHes that end its task (`graft-controller: task <id> PATCH <state>: <status>`): an alarm that sends one
# is the box's last, and a finished box arms no next alarm (fh6's second Unread read).
FINAL = (" PATCH completed: ", " PATCH failed: ", " PATCH cancelled: ", " PATCH timed_out: ")
finals = [e["timestamp"] for e in ctl if any(f in ((e.get("$metadata") or {}).get("message") or "") for f in FINAL)]
excluded = 0
for t, wall, st in unread:
    # The read ran inside its alarm, so the alarm holds the read's end. Its start (end less wall) is not used: the
    # front's wall and the alarm's wall are clocked apart, and fh6's read started 23 ms before its alarm by them.
    alarm = next(((a, b) for a, b in alarms if a <= t <= b), None)
    end = alarm and alarm[1]
    if alarm and any(alarm[0] <= f <= alarm[1] for f in finals):
        excluded += 1
        print(json.dumps({"unread_end": t, "wall_ms": wall, "status": st, "alarm_end": end,
                          "f299": "excluded: the task's last alarm, which arms none"}))
        continue
    nxt = next((a for a, _ in alarms if end is not None and a > end), None)
    # F299 as built (`next_alarm`, from the read): the next alarm by the read's end plus POINTER_TTL, or as the alarm
    # ends when it ran past that; 1 s of slack for the runtime's alarm dispatch.
    due = end is not None and max(t + 5000, end)
    ok = nxt is not None and due is not False and nxt <= due + 1000
    print(json.dumps({"unread_end": t, "wall_ms": wall, "status": st, "alarm_end": end,
                      "next_alarm_after_alarm_end_ms": nxt and nxt - end, "next_alarm_after_read_ms": nxt and nxt - t,
                      "f299": "PASS" if ok else "FAIL"}))
gaps = [c - b for (_, b), (c, _) in zip(alarms, alarms[1:])]
print(json.dumps({"alarms": len(alarms), "pointer_reads": len(reads), "unread": len(unread), "excluded": excluded,
                  "gaps_le_6s": sum(g <= 6000 for g in gaps), "gaps_29_32s": sum(29000 <= g <= 32000 for g in gaps),
                  "gaps_other": sorted(g for g in gaps if not (g <= 6000 or 29000 <= g <= 32000))[:20],
                  "max_wall_ms": max((r[1] or 0 for r in reads), default=None), "full_windows": f1 + f2}))
PY
  } 2>&1 | log ;;
cost) spend 2>&1 | log ;;
*) echo "step: state site edge agents agents2 roll pin repo reader big forks stopped cross j2forks j2 forksgone shardstop siteclones bslog leader lf9 b036 a3 alarms a3inrepo l012 teardown cost"; exit 2 ;;
esac
