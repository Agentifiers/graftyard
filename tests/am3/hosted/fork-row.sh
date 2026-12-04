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
rapi() { curl -s -H "Authorization: Bearer $CLOUDFLARE_RUNNER_API_TOKEN" "$1" "${@:2}"; }
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CLOUDFLARE_RUNNER_ACCOUNT_ID/<runner-account>/g" \
  -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s/$CF_RUNNER_WORKERS_SUBDOMAIN/<runner-sub>/g" -e "s/$CF_SECRETS_STORE_ID/<install-store>/g" \
  -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "$B/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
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
  extra=$(api "$B/workers/scripts/graft-m4a-site-a/settings" |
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
      echo "$(deployment $n) $(api "$B/workers/scripts/$n/settings" | jq -c '[.result.bindings[] | select(.type == "plain_text" and (.name | test("FORMATS_ENABLED"))) | (.text | split(",")) as $f | "\(.name)=\($f | length), fork formats missing: \(["18.16", "16.4", "33.1", "32.34", "32.39", "18.17", "20.4", "17.4"] - $f)"]')"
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
    live=$(api "$B/workers/scripts/graft-m4a-edge/settings" | jq -r '.result.bindings[] | select(.name == "FORMATS_ENABLED") | .text')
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
cost) spend 2>&1 | log ;;
*) echo "step: state site edge agents repo reader big forks stopped cross j2forks j2 forksgone shardstop siteclones bslog leader lf9 b036 a3 a3inrepo l012 teardown cost"; exit 2 ;;
esac
