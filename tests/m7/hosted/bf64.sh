#!/usr/bin/env bash
# BF-64 on a fresh evaluation install, graft-m7ev (`build/BUILD-PLAN.md`, M7-WP5; `tests/m7/results/m7-wp5-bf64.md`):
# a Cloudflare `Solo` install leaves evaluation for `Tri` under a writer, after a vendor-signed `LeaveEvaluation` is
# refused. One phase per call, each logging to tests/m7/raw/bf64/<phase>.log (a phase run again logs to
# <phase>-2.log) through bf50.sh's `scrub`. Keys, the bed token and the PAT stay in 0600 files under ~/.graft-m7ev and
# reach tools only as files, headers or environment.
#
#   bash tests/m7/hosted/bf64.sh <phase> [args]
#
# Phases, in order:
#   start     pre-checks: workers/, crates/, containers/ and cli/ match origin/main; the CLI and relview from this tree;
#             nothing named graft-m7ev exists; the row starts ($0 on the prefix)
#   keys      customer, release and vendor key pairs (openssl), executor and drain seeds, the bed and bench tokens
#   image     containers/git from this tree, pushed as graft-m7ev-gitshard:<sha>; its digest-pinned name to image
#   init      `init --evaluation`, `sites add` graft-m7ev-site-a (enam), sites.json from its GRAFTYARD_SITES, the site
#             day with the test-faults build (queues, crons, container config)
#   genesis   `genesis` with the vendor key (`Solo` on site 0, offline keys), `sign`, the test-faults edge with the
#             format list and BED_TOKEN, `install --genesis` (it then creates every Tokens and Names shard on `Solo`)
#   ops       the bench (bf50-deploy.mjs) for the Release view; a customer-signed `Keys` naming this row's executor and
#             drain keys; their seeds and a placeholder deploy token (no step of a `LeaveEvaluation` calls the
#             Cloudflare API) in the store
#   seed      bf64-seed.mjs: orgs bf64a, bf64b and user bf64u on `Solo`, a repository and issue #1 each
#   writer <start|stop>  bf64-writer.mjs as the orb service bf64-writer (stop: the stop file, then the service)
#   grow      `sites add` site-b (weur) and site-c (apac), the site day with all three sites (site a's only member
#             restarts: the step-3 window), then the edge and the bench with three sites, Workflows, and graft-ops
#             (test-faults, cron every minute, GATE=pass)
#   vendor    `leave-evaluation --out` with the customer key, the same intent re-signed with the vendor key, posted:
#             want 422 WrongSigner; then the view still shows the flag and every system chain `Solo`
#   leave     `leave-evaluation` with the customer key, posted; the intent's commit starts the counted window
#   watch     the view each minute until IntentDone, with the spend; at $9 before IntentDone the writer and graft-ops'
#             cron stop and the row records a partial
#   check     the writer stopped and every acked write read back; the window's failed writes; the view (flag clear,
#             every record `Tri`, no `moving_from`); each owner's record; every registry row on sites 0 to 2; the
#             seeded groups' configs; `placement set <owner> solo` and a second `LeaveEvaluation` refused
#   teardown  shard sweep, then M7-WP1's order: queue consumers, scripts, container applications, buckets, queues,
#             Workflows, store secrets, the image; a read-back of everything named graft-m7ev
#   spend     the prefix's spend since the row's start
#
# Stops, read on acctcost before each phase and in the watch loop: $10 on the graft-m7ev prefix from $0 (the lead's
# GO, 2026-12-03), and $9 before IntentDone.
set -uo pipefail
PH=${1:?phase}
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
cd "$ROOT"
export W=$HOME/.graft-m7ev
mkdir -p "$W" && chmod 700 "$W"
INSTALL=graft-m7ev
export EDGE=https://$INSTALL-edge.${CF_WORKERS_SUBDOMAIN:?}.workers.dev
export BENCH=https://$INSTALL-bench.${CF_WORKERS_SUBDOMAIN}.workers.dev
CFAPI0="https://api.cloudflare.com/client/v4/accounts/${CLOUDFLARE_ACCOUNT_ID:?}"
export CF_SECRETS_STORE_ID=${CF_SECRETS_STORE_ID:-$(curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
  "$CFAPI0/secrets_store/stores" | jq -r '.result[0].id')}
export G=$ROOT/target/release/graftyard
export OPS=$INSTALL-ops
# shellcheck source=/dev/null
source "$ROOT/tests/m6/hosted/bf50.sh" 2>/dev/null
source "$ROOT/tests/fanout/live.sh"
# The anchor relview checks the view against, once `init` wrote install.toml.
anchor() { F=$(grep -E '^(install|customer_key) ' "$W/install.toml" | sed -E 's/.*= *"([^"]*)"/\1/'); }
[ -s "$W/install.toml" ] && anchor
O=$ROOT/tests/m7/raw/bf64; mkdir -p "$O"
K=$W/bf64; mkdir -p "$K"; chmod 700 "$K"
C="--config $W/install.toml"
WF=$INSTALL-workflows
N=$(ls "$O" | grep -c "^$PH\(-[0-9]*\)\?\.log$" || true)
L="$O/$PH$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
logto() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; date -u +%FT%TZ; } | scrub >"$L"; cat "$L"; }
spent() { PREFIX=$INSTALL python3 "$ROOT/tests/fanout/acctcost.py" "$1" "$(date -u +%FT%TZ)" 2>/dev/null | head -1 | jq -r .prefix_usd; }
# stops [limit]: prints the row's spend; fails once it reaches the limit (default $10).
stops() {
  local row; row=$(spent "$(cat "$O/start.iso")")
  echo "spend: graft-m7ev \$${row:-?} since $(cat "$O/start.iso") (stop \$${1:-10})"
  python3 -c "import sys; sys.exit(1 if float(sys.argv[1] or 0) >= float(sys.argv[2]) else 0)" "${row:-0}" "${1:-10}"
}
names() { api "/workers/scripts?per_page=1000" | jq -c --arg p "$INSTALL" '[.result[].id | select(startswith($p))]'; }
summary() { view 0 | jq -c '{count, current, evaluation, sites, placements}'; }
live() { live_settings "$1" | jq -r --arg n "$2" '.result.bindings[] | select(.name == $n) | .text'; }
dep() { api "/workers/scripts/$1/deployments" | jq -c --arg s "$1" '.result.deployments[0] | {script: $s, created_on, versions: [.versions[] | "\(.version_id[0:8]) \(.percentage)"]}'; }
pub_hex() { python3 - "$1" <<'PY'
import sys
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization
k = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(open(sys.argv[1]).read().strip()))
print(k.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw).hex())
PY
}
# The format list: graft-m4a's live 56 (F124: a test install enables formats through the edge's var). They cover what the
# seed and the writer send: `CreateRepoWith` (18.11, 32.17), REST issue create (32.29) and issue comments (32.32).
FORMATS="32.1,32.4,32.5,32.6,32.7,32.9,32.11,32.13,16.2,17.2,18.2,20.1,20.2,32.8,32.12,32.14,18.3,32.18,32.16,32.19,20.3,32.22,32.23,18.12,32.24,18.13,21.6,21.5,18.14,21.7,21.8,32.28,21.9,32.29,21.10,18.15,32.30,21.13,32.32,32.33,21.14,32.35,32.36,32.37,32.38,18.11,32.17,18.16,16.4,33.1,32.34,32.39,18.17,20.4,17.4,32.48"
edge() {  # edge: the test-faults edge from this tree's build, with the format list and every site in sites.json
  node tests/m1/integ/deploy-edge.mjs "$W/sites.json" "$INSTALL-edge" --test-faults --anchor "$W/install.toml" \
    --ssh-off --var "FORMATS_ENABLED=$FORMATS" 2>&1 | grep -E "Current Version|Deployed|rror" | tail -4
  echo "edge exit ${PIPESTATUS[0]}"
}
# sites_json <script>: sites.json from that site script's GRAFTYARD_SITES (after the genesis, `sites add` deploys only
# the new sites, so the last one added holds the whole table until site a's site day).
sites_json() {
  live "${1:-$INSTALL-site-a}" GRAFTYARD_SITES >"$W/sites.json.new" && jq -e 'length > 0' "$W/sites.json.new" >/dev/null &&
    mv "$W/sites.json.new" "$W/sites.json" && echo "sites.json: $(jq -c '[.[] | {id, script, region}]' "$W/sites.json")"
}
site_day() {
  node workers/site/deploy.mjs "$W/sites.json" --skip-build --test-faults --anchor "$W/install.toml" \
    --image "$(cat "$K/image")" --ssh-off 2>&1 | grep -E "Current Version|Deployed|rror|exit" | tail -12
  echo "site day exit ${PIPESTATUS[0]}"
}
exec_json() {
  local s; s=$(jq -c --arg p "$INSTALL" 'map({("site/\(.id)"): .script}) | add | . + {edge: "\($p)-edge", ops: "\($p)-ops", workflows: "\($p)-workflows"}' "$W/sites.json")
  jq -n --arg sites "$W/sites.json" --arg anchor "$W/install.toml" --argjson scripts "$s" --arg p "$INSTALL" '{
    sites: $sites, anchor: $anchor, scripts: $scripts, deploy_token: "\($p)-deploy-token", executor_key: "\($p)-executor-key",
    drain_key: "\($p)-drain-key", workflows: "\($p)-workflows", gate: "pass", test_faults: true, cron: "* * * * *",
    step_dwell_ms: 60000, first_day_ms: 60000}' >"$K/exec.json"
}
bench_deploy() {
  node tests/m6/hosted/bf50-deploy.mjs "$W/sites.json" "$INSTALL-bench" 2>&1 | grep -E "Current Version|rror" | tail -2
  "$WRANGLER" secret put TOKEN --name "$INSTALL-bench" <"$W/bf50.token" 2>&1 | grep -iE "success|rror" | tail -1
  sleep 15
}
# Workflows and graft-ops with every site in sites.json. Deployed only once the install has all three sites, so no
# executor cron runs while the evaluation site's member restarts.
ops_deploy() {
  exec_json; jq -c '{scripts, gate, cron, test_faults}' "$K/exec.json"
  node workers/workflows/deploy.mjs "$WF" "$W/sites.json" --anchor "$W/install.toml" 2>&1 | grep -E "Current Version|rror" | tail -2
  node workers/ops/deploy.mjs "$OPS" "$STORE" "$INSTALL-executor-key" --executor "$K/exec.json" 2>&1 |
    grep -E "Current Version|rror" | tail -3
  echo "ops exit ${PIPESTATUS[0]}; cron $(api "/workers/scripts/$OPS/schedules" | jq -c '[.result.schedules[]?.cron]')"
}
[ "$PH" = start ] || [ -s "$O/start.iso" ] || { echo "run start first"; exit 2; }

case $PH in
start)
  { git fetch -q origin
    git diff --quiet origin/main -- workers crates containers cli Cargo.lock \
      && echo "tree: workers, crates, containers, cli as origin/main $(git rev-parse --short origin/main); HEAD $(git rev-parse --short HEAD)" \
      || { echo "STOP: the product tree differs from origin/main"; exit 1; }
    [ "$(date -u +%s)" -ge "$(date -u -d 2026-12-04T00:00:00Z +%s)" ] || { echo "STOP: before LEAVE_RULES_FROM"; exit 1; }
    [ "$(names)" = "[]" ] || { echo "STOP: scripts named $INSTALL exist: $(names)"; exit 1; }
    CARGO_INCREMENTAL=0 cargo build -q --release -p graftyard || { echo "STOP: the CLI build failed"; exit 1; }
    (cd tests/m3/hosted/tools && CARGO_INCREMENTAL=0 cargo build -q --release --bin relview) || { echo "STOP: relview"; exit 1; }
    [ -s "$O/start.iso" ] || date -u +%FT%TZ >"$O/start.iso"
    echo "row start $(cat "$O/start.iso")"
    stops || exit 1
  } 2>&1 | logto ;;
keys)
  { for k in customer release vendor; do
      [ -s "$W/$k.key" ] || { (umask 077; openssl genpkey -algorithm ed25519 -out "$W/$k.key"); openssl pkey -in "$W/$k.key" -pubout -out "$W/$k.pub"; }
      echo "$k: $(openssl pkey -in "$W/$k.key" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d ' \n' | cut -c1-12)…"
    done
    for k in executor drain; do
      [ -s "$K/$k.seed" ] || (umask 077; python3 -c 'import os; print(os.urandom(32).hex())' >"$K/$k.seed")
      echo "$k: $(pub_hex "$K/$k.seed" | cut -c1-12)…"
    done
    [ -s "$W/bed.token" ] || (umask 077; python3 -c 'import secrets; print(secrets.token_hex(24))' >"$W/bed.token")
    [ -s "$W/bf50.token" ] || (umask 077; python3 -c 'import secrets; print(secrets.token_hex(24), end="")' >"$W/bf50.token")
    ls -l "$W" "$K" | awk 'NR > 1 && NF > 2 {print $1, $NF}'
  } 2>&1 | logto ;;
image)
  { stops || exit 1
    T=$(git rev-parse --short HEAD)
    sudo -n docker build -q -t "$INSTALL-gitshard:$T" containers/git | tail -1
    sudo -n -E env "PATH=$PATH" npx --prefix tests/m0 wrangler containers push "$INSTALL-gitshard:$T" 2>&1 | grep -E "sha256|rror|Pushed|digest" | tail -3
    img=$(sudo -n docker inspect --format '{{join .RepoDigests "\n"}}' "$INSTALL-gitshard:$T" | grep "registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/$INSTALL-gitshard@" | head -1)
    [ -n "$img" ] || { echo "STOP: no digest-pinned name in the registry"; exit 1; }
    echo "$img" >"$K/image"; echo "$T" >"$K/image.tag"; echo "image ${img##*@} from $T"
  } 2>&1 | logto ;;
init)
  { stops || exit 1
    [ -s "$W/install.toml" ] || "$G" $C init --account "$CLOUDFLARE_ACCOUNT_ID" --zone git-m7ev.example \
      --customer-key "$W/customer.pub" --evaluation
    grep -E '^(install|evaluation) ' "$W/install.toml"; anchor
    "$G" $C sites add --script "$INSTALL-site-a" --region enam --bundle workers/site/build --image "$(cat "$K/image")" 2>&1 | tail -8
    sites_json && site_day
    dep "$INSTALL-site-a"
  } 2>&1 | logto ;;
genesis)
  { stops || exit 1
    if [ ! -s "$W/genesis.signed" ]; then
      "$G" $C genesis --out "$W/genesis.unsigned" --release-key "$W/release.pub" --vendor-key "$W/vendor.pub" --offline-keys
      "$G" sign "$W/genesis.unsigned" --out "$W/genesis.signed" --key "$W/customer.key" | tail -3
    fi
    edge
    "$WRANGLER" secret put BED_TOKEN --name "$INSTALL-edge" <"$W/bed.token" 2>&1 | grep -iE "success|rror" | tail -1
    sleep 20
    echo "meta $(curl -s -o /dev/null -w '%{http_code}' "$EDGE/api/v3/meta"); wrong bed token $(curl -s -o /dev/null -w '%{http_code}' -X POST -H 'x-bed-token: no' "$EDGE/_bed/identity" --data '{}')"
    echo "install start $(date -u +%FT%TZ)"
    "$G" $C install --genesis "$W/genesis.signed" --edge "$EDGE" 2>&1 | tail -6
    echo "install exit ${PIPESTATUS[0]} $(date -u +%FT%TZ)"
    stops
  } 2>&1 | logto ;;
ops)
  { stops || exit 1
    bench_deploy
    v=$(view 0); echo "$v" | jq -c '{count, evaluation, sites, placements, keys: (.keys | {generation, executor: .executor[0:12], drain: .drain[0:12]})}'
    if [ "$(echo "$v" | jq -r .keys.executor)" != "$(pub_hex "$K/executor.seed")" ]; then
      customer "{\"Keys\": {\"executor\": \"$(pub_hex "$K/executor.seed")\", \"drain\": \"$(pub_hex "$K/drain.seed")\"}}" keys-1
    fi
    for k in executor drain; do
      (umask 077; jq -Rc '{value: (. | gsub("\\s"; ""))}' "$K/$k.seed" >"$K/$k.value"); put_secret "$INSTALL-$k-key" "$K/$k.value"; shred -u "$K/$k.value"
    done
    (umask 077; echo '{"value": "unused: a LeaveEvaluation calls no Cloudflare API"}' >"$K/deploy.value")
    put_secret "$INSTALL-deploy-token" "$K/deploy.value"; rm -f "$K/deploy.value"
    summary
  } 2>&1 | logto ;;
seed)
  { stops || exit 1
    node tests/m7/hosted/bf64-seed.mjs "$EDGE" "$W/bed.token" "$K" 2>&1 | sed "s#$EDGE#<edge>#g"
    echo "seed exit ${PIPESTATUS[0]}"
  } 2>&1 | logto ;;
writer)
  case ${2:?start or stop} in
    start) rm -f "$K/stop"
      amp orb service start bf64-writer --command "cd $ROOT && exec node tests/m7/hosted/bf64-writer.mjs write $EDGE $K 1.5" 2>&1 | tail -1 | scrub ;;
    stop) touch "$K/stop"; sleep 20; amp orb service stop bf64-writer 2>&1 | tail -1 | scrub
      echo "writes: $(wc -l <"$K/writes.jsonl"), acked $(grep -c '"ok":true' "$K/writes.jsonl")" ;;
  esac ;;
grow)
  { stops || exit 1
    echo "grow start $(date -u +%FT%TZ)" | tee "$O/grow.window"
    "$G" $C sites add --script "$INSTALL-site-b" --region weur --bundle workers/site/build --image "$(cat "$K/image")" 2>&1 | tail -6
    "$G" $C sites add --script "$INSTALL-site-c" --region apac --bundle workers/site/build --image "$(cat "$K/image")" 2>&1 | tail -8
    sites_json "$INSTALL-site-c"
    echo "site day start $(date -u +%FT%TZ)" | tee -a "$O/grow.window"
    site_day
    edge
    bench_deploy
    ops_deploy
    echo "grow end $(date -u +%FT%TZ)" | tee -a "$O/grow.window"
    for s in a b c; do dep "$INSTALL-site-$s"; done; dep "$INSTALL-edge"
    grep -E '^\[\[rtt\]\]|median_ms' "$W/install.toml" | paste - - | head -6
    summary
  } 2>&1 | logto ;;
vendor)
  { stops || exit 1
    pages; v=$("$RELVIEW" $F 0 <"$K/pages.json"); echo "$v" | jq -c '{count, evaluation, sites, current}'
    "$G" $C leave-evaluation --entries "$K/pages.json" --key "$W/customer.key" --out "$K/leave.customer.signed"
    "$G" sign "$K/leave.customer.signed" --out "$K/leave.vendor.signed" --key "$W/vendor.key" --prev "$(echo "$v" | jq -r .prev)"
    a=$("$G" $C release post "$K/leave.vendor.signed" --edge "$EDGE" 2>&1); echo "vendor-signed post: $a"
    echo "$a" | grep -q 422 && echo "$a" | grep -q WrongSigner && echo "PASS: the vendor-signed LeaveEvaluation answered 422 WrongSigner" \
      || echo "FAIL: the vendor-signed LeaveEvaluation was not refused WrongSigner"
    sleep 5; after=$(view 0); echo "$after" | jq -c '{count, evaluation, sites, placements, current}'
    echo "$after" | jq -e --argjson n "$(echo "$v" | jq .count)" '.count == $n and .evaluation == true and .current == null and
      ([.placements[] | select(.name != "Solo")] | length == 0)' >/dev/null \
      && echo "PASS: nothing moved: the flag is set and every system chain is Solo" || echo "FAIL: the view changed"
  } 2>&1 | logto ;;
leave)
  { stops || exit 1
    pages
    "$G" $C leave-evaluation --entries "$K/pages.json" --key "$W/customer.key" --edge "$EDGE" | tee "$K/leave.json"
    grep -E '^evaluation' "$W/install.toml"
    summary
  } 2>&1 | logto ;;
watch)
  WL=$O/watch.log
  say() { echo "$(date -u +%FT%TZ) $*" | scrub | tee -a "$WL"; }
  i=0
  while true; do
    v=$(view 0 2>&1) || { say "view: $(echo "$v" | tail -1)"; sleep 60; continue; }
    if [ $((i % 3)) -eq 0 ]; then
      s=$(stops 9); ok=$?; say "$s"
      [ $ok -eq 0 ] || { say "STOP: \$9 before IntentDone: the writer and graft-ops' cron stop; a partial"
        bash "$0" writer stop | tee -a "$WL"; cronoff | scrub | tee -a "$WL"; exit 1; }
    fi
    i=$((i + 1))
    say "$(echo "$v" | jq -c '{count, current: (.current | if . then {state, next} else null end), last: .entries[-1].entry,
      moving: [.placements | to_entries[] | select(.value.moving_from) | .key]}')"
    echo "$v" | jq -e '.current == null and (.entries | map(.entry) | any(startswith("IntentDone")))' >/dev/null &&
      { say "DONE: $(echo "$v" | jq -c '{count, evaluation, placements}')"; exit 0; }
    sleep 60
  done ;;
check)
  { bash "$0" writer stop
    node tests/m7/hosted/bf64-writer.mjs verify "$EDGE" "$K" 2>&1 | sed "s#$EDGE#<edge>#g"; echo "verify exit ${PIPESTATUS[0]}"
    v=$(view 0)
    echo "$v" | jq -c '{count, current, evaluation, sites, placements}'
    echo "$v" | jq -c '[.entries[] | select(.kind == "Intent" or .kind == "IntentStep" or .kind == "IntentDone") | {index, at, kind, sigs, entry: .entry[0:60]}]'
    from=$(echo "$v" | jq '[.entries[] | select(.entry | startswith("LeaveEvaluation"))][-1].at')
    to=$(echo "$v" | jq '[.entries[] | select(.entry | startswith("IntentDone"))][-1].at')
    echo "counted window: $(date -u -d @$((from / 1000)) +%FT%TZ) to $(date -u -d @$((to / 1000)) +%FT%TZ)"
    jq -sc --argjson a "$from" --argjson b "$to" '[.[] | select(.at >= $a and .at <= $b)] |
      {writes: length, acked: map(select(.ok)) | length, failed: map(select(.ok | not)) | length,
       by_kind: group_by(.kind) | map({(.[0].kind): length}) | add, failures: map(select(.ok | not)) | .[0:10]}' "$K/writes.jsonl"
    # A retried site day appends another "grow end"; the window runs to the last one.
    gs=$(sed -n 's/^grow start //p' "$O/grow.window" | head -1); ge=$(sed -n 's/^grow end //p' "$O/grow.window" | tail -1)
    g0=$(date -u -d "$gs" +%s%3N); g1=$(date -u -d "$ge" +%s%3N)
    echo "step-3 window (not counted): $gs to $ge"
    jq -sc --argjson a "$g0" --argjson b "$g1" '[.[] | select(.at >= $a and .at <= $b)] |
      {writes: length, failed: map(select(.ok | not)) | length,
       statuses: (map(select(.ok | not) | "\(.kind) \(.status // "")") | group_by(.) | map({(.[0]): length}) | add)}' "$K/writes.jsonl"
    for o in 1 $(jq -r '.owners[]' "$K/seed.json"); do
      sh=$(node -e 'const c=require("crypto");const b=Buffer.alloc(8);b.writeBigInt64BE(BigInt(process.argv[1]));console.log(c.createHash("sha256").update("graftyard/names/account/").update(b).digest().readUInt32BE(0)%1024)' "$o")
      curl -s -X POST -H @- "$EDGE/_bed/identity" --data "{\"chain\":\"names:$sh\",\"read\":{\"placement\":$o}}" <<<"x-bed-token: $(cat "$W/bed.token")" |
        jq -c --arg o "$o" '{owner: $o, record: (.value.placement | {name, sites, home, generation, moving_from})}'
    done
    all='[]'; for from in 0 16 32 48; do
      all=$(jq -sc 'add' <(echo "$all") <(bench /snapshot "{\"sites\":[0,1,2],\"from\":$from,\"count\":16}" | jq -c '.rows'))
    done
    echo "$all" >"$K/rows-after.json"
    jq -c 'group_by(.chain) | map(max_by(.generation)) | {chains: length,
      by_sites: (group_by(.sites | sort | tostring) | map({(.[0].sites | sort | tostring): length}) | add),
      not_three: map(select((.sites | length) != 3) | .chain) | .[0:20]}' "$K/rows-after.json"
    chains=$(jq -c --slurpfile s "$K/seed.json" '(($s[0].repos | [.[] | "repo:\(.id)"]) + ["release", "ids"] +
      ($s[0].owners | [.[] | "authz:\(.)"]) + ["authz:1"]) as $want | group_by(.chain) | map(max_by(.generation)) |
      map(select(.chain as $c | $want | index($c))) | map({chain, site, do_name})' "$K/rows-after.json")
    bench /configs "{\"chains\":$chains}" | jq -c 'to_entries[] | {chain: .key, index: .value.index,
      voters: [(.value.cfg.normal.voters // .value.cfg)[]? | "\(.site):\(.do_name)"], home: .value.cfg.normal.home}'
    echo "placement set solo: $("$G" $C placement set 7640001 solo --sites A 2>&1 | tail -1)"
    a=$("$G" sign "$K/leave.customer.signed" --out "$K/leave.again.signed" --key "$W/customer.key" --prev "$(echo "$v" | jq -r .prev)" >/dev/null &&
      "$G" $C release post "$K/leave.again.signed" --edge "$EDGE" 2>&1); echo "a second LeaveEvaluation, customer-signed: $a"
    stops
  } 2>&1 | logto ;;
teardown)
  { bash "$0" writer stop 2>/dev/null; cronoff
    INSTALL=$INSTALL GRAFT_EDGE=$EDGE python3 tests/fanout/teardown.py --sweep --shardkill 2>&1 | tail -6
    for q in $(api "/queues?per_page=1000" | jq -r --arg p "$INSTALL" '.result[] | select(.queue_name | startswith($p)) | .queue_id'); do
      for c in $(api "/queues/$q/consumers" | jq -r '.result[]?.consumer_id'); do
        api "/queues/$q/consumers/$c" -X DELETE | jq -c '{consumer_delete: .success}'
      done
    done
    for s in $(names | jq -r '.[]'); do api "/workers/scripts/$s?force=true" -X DELETE | jq -c --arg s "$s" '{script: $s, deleted: .success, errors: [.errors[]?.code]}'; done
    for a in $(api /containers/applications | jq -r --arg p "$INSTALL" '.result[] | select(.name | startswith($p)) | .id'); do
      api "/containers/applications/$a" -X DELETE | jq -c '{container_app_deleted: .success}'
    done
    for b in $(api "/r2/buckets?per_page=1000" | jq -r --arg p "$INSTALL" '.result.buckets[] | select(.name | startswith($p)) | .name'); do
      R2_ACCOUNT=$CLOUDFLARE_ACCOUNT_ID R2_TOKEN_VAR=CLOUDFLARE_API_TOKEN python3 tests/m5/vaulthosted/r2.py "$b" empty | tail -1
      R2_ACCOUNT=$CLOUDFLARE_ACCOUNT_ID R2_TOKEN_VAR=CLOUDFLARE_API_TOKEN python3 tests/m5/vaulthosted/r2.py "$b" bucket-delete | tail -1
    done
    for q in $(api "/queues?per_page=1000" | jq -r --arg p "$INSTALL" '.result[] | select(.queue_name | startswith($p)) | .queue_id'); do
      api "/queues/$q" -X DELETE | jq -c '{queue_deleted: .success}'
    done
    for w in $(api "/workflows?per_page=100" | jq -r --arg p "$INSTALL" '.result[] | select(.name | startswith($p)) | .name'); do
      api "/workflows/$w" -X DELETE | jq -c --arg w "$w" '{workflow: $w, deleted: .success, errors: [.errors[]?.code]}'
    done
    for n in deploy-token executor-key drain-key; do
      id=$(secret_id "$INSTALL-$n"); [ -n "$id" ] && api "/secrets_store/stores/$STORE/secrets/$id" -X DELETE | jq -c --arg n "$n" '{secret: $n, deleted: .success}'
    done
    sudo -n -E env "PATH=$PATH" npx --prefix tests/m0 wrangler containers images delete "$INSTALL-gitshard:$(cat "$K/image.tag")" 2>&1 | tail -1
    sleep 10
    echo "read-back: scripts $(names) containers $(api /containers/applications | jq -c --arg p "$INSTALL" '[.result[] | select(.name | startswith($p)) | .name]')" \
      "buckets $(api "/r2/buckets?per_page=1000" | jq -c --arg p "$INSTALL" '[.result.buckets[] | select(.name | startswith($p)) | .name]')" \
      "queues $(api "/queues?per_page=1000" | jq -c --arg p "$INSTALL" '[.result[] | select(.queue_name | startswith($p)) | .queue_name]')" \
      "workflows $(api "/workflows?per_page=100" | jq -c --arg p "$INSTALL" '[.result[] | select(.name | startswith($p)) | .name]')" \
      "secrets $(api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -c --arg p "$INSTALL" '[.result[] | select(.name | startswith($p)) | .name]')" \
      "images $(sudo -n -E env "PATH=$PATH" npx --prefix tests/m0 wrangler containers images list 2>/dev/null | grep -c "$INSTALL" || true)"
    stops
  } 2>&1 | logto ;;
spend)
  { stops; PREFIX=$INSTALL python3 tests/fanout/acctcost.py "$(cat "$O/start.iso")" | sed -n '1p;2,6p' | grep -E "prefix|$INSTALL" | head -6; } 2>&1 | logto ;;
*) echo "phase: start keys image init genesis ops seed writer grow vendor leave watch check teardown spend"; exit 2 ;;
esac
exit "${PIPESTATUS[0]}"
