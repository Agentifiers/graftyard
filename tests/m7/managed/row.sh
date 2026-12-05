#!/bin/bash
# M7-WP3's first hosted managed row (`tests/m7/results/m7-wp3-managed-row-plan.md`; the lead's GO waits on the $0 items
# and on graft-m4a being handed over): F284's front and cell (`tests/m7/f284/row.sh`, whose steps this keeps), with the
# cell's edge on `MANAGED=on` and a cell controller on `TENANT_KEYS=on`, and `driver.mjs` running managedbed's and
# tenantbed's checks through the front. The vault account is the cell and its agents account (no new accounts). Stops:
# $1 on the vault account's `graft-cell` prefix and $3 on graft-m4a, each counted from its day total at `state`'s first
# run; revert at once on a 5xx the rehearsal (`bed.sh`) does not reproduce, or a graft-m4a member not re-elected 10
# minutes after the site day. One step per call, each logged to tests/m7/raw/mrow-<tag>/<step>.log through `scrub`.
#
#   bash tests/m7/managed/row.sh <tag> <step>
#
# Steps, in order (F284's unless noted):
#   state     as F284's, plus the vault account's Durable Object namespaces; saves the start once
#   init      the cell install, local only (~/.graft-cell/mrow)
#   store     the vault account's `graft-cell` store with the cell sites' seeds, m4a site 0's seed in m4a's store as
#             `graft-mrow-ring-0`
#   keys      m4a's Release: a customer-signed Keys adding the cell's three ring keys, read back
#   cellsite  the cell's three site scripts (test-faults, GRAFTYARD_CELL=1)
#   celledge  the cell's edge as F284's, plus MANAGED=on and OPS bound to `graft-cell-ops` (new: `ops` runs first);
#             RATE_LIMITS stays off (the lead's ruling: content limits do not run in cells)
#   ops       (new) `graft-cell-ops`, the `/mint` stand-in (`ops.mjs`), no public route
#   ratebed   (new) `graft-cell-ratebed` (`ratebed.mjs`) bound to `graft-cell-site-3`'s RateCounter, workers.dev on,
#             behind a RATEBED_TOKEN secret from a 0600 file
#   controller (new) `graft-cell-controller`: workers/controller's test-faults build with TENANT_KEYS=on, the TaskBox and
#             OrgSlots classes and no container application (`ctl.json` below, not `deploy.mjs --taskbox`, which
#             always adds the Sandbox container); STATUS_TOKEN from a 0600 file; workers.dev on for the CLI
#   frontsite m4a's site day, as F284's
#   frontedge m4a's edge day, as F284's: MANAGED stays unset on the front
#   run       driver.mjs run (`mode: "hosted"`), its requests in tests/m7/raw/mrow-<tag>/run/
#   undo      driver.mjs undo (DeleteAgentApp for both row Apps, read back), then F284's Keys undo
#   revert    m4a's edge and sites rolled back, as F284's
#   teardown  F284's, plus the controller, ops and ratebed scripts and their Durable Object namespaces
#   cost      both spends
#
# Options (the front-content row, `tests/m7/results/m7-wp3-front-content-row.md`): STOP_M4A and STOP_CELL (default 3
# and 1), RING_PUBLIC=1 (the cell's sites on workers.dev, for the front's ring reads of a cell's `Identity`),
# FRONT_MANAGED=1 (`MANAGED=on` on the front's edge, reverted with it), CHECKS=content (the driver's check 4 only).
# Needs CLOUDFLARE_* and CLOUDFLARE_VAULT_*, CF_WORKERS_SUBDOMAIN, ~/.graft-m4a, ~/.graft-cell/vsub, G (the graftyard
# binary), RELVIEW, DEC, TREE (the merged main), BUILD_LOG, WEB, IMG, and CTL (the controller's test-faults build
# folder, holding its build output: `worker-build --release --out-dir $CTL/build --features test-faults`).
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/m7/raw/mrow-$TAG; mkdir -p "$O"
W=$HOME/.graft-m4a; C=$HOME/.graft-cell/mrow; S=$C/$TAG; mkdir -p "$C"; mkdir -p "$S"; chmod 700 "$C" "$S"
VSUB=$(cat "$HOME/.graft-cell/vsub")
FRONT=graft-m4a-edge; FH=$FRONT.$CF_WORKERS_SUBDOMAIN.workers.dev
CELL=graft-cell-edge; CH=$CELL.$VSUB.workers.dev
SITES="graft-m4a-site-a graft-m4a-site-b graft-m4a-site-c"
CSITES="graft-cell-site-3 graft-cell-site-4 graft-cell-site-5"
COPS=graft-cell-ops; CRATE=graft-cell-ratebed; CCTL=graft-cell-controller
CTLH=$CCTL.$VSUB.workers.dev; RATEH=$CRATE.$VSUB.workers.dev
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
VB="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_VAULT_ACCOUNT_ID"
api() { curl -s -m 60 -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
vapi() { curl -s -m 60 -H "Authorization: Bearer $CLOUDFLARE_VAULT_API_TOKEN" "$VB$1" "${@:2}"; }
vault() { CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN CF_WORKERS_SUBDOMAIN=$VSUB "$@"; }
source "${REPO}/tests/fanout/live.sh"
STORE=$(api /secrets_store/stores | jq -r '.result[0].id')
VSTORE=$(vapi /secrets_store/stores | jq -r '[.result[]? | select(.name == "graft-cell") | .id][0] // empty')
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CLOUDFLARE_VAULT_ACCOUNT_ID/<vault-account>/g" \
  -e "s/$STORE/<install-store>/g" ${VSTORE:+-e "s/$VSTORE/<cell-store>/g"} -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" \
  -e "s/$VSUB/<vault-sub>/g" -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP\b" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { ${2:-api} "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
cost() { PREFIX=$1 python3 tests/fanout/acctcost.py "$(date -u +%Y-%m-%dT00:00:00Z)" | head -1 | jq -r '.prefix_usd // 0'; }
vcost() { vault env PREFIX=graft-cell python3 tests/fanout/acctcost.py "$(date -u +%Y-%m-%dT00:00:00Z)" | head -1 | jq -r '.prefix_usd // 0'; }
spend() {  # each install's row spend against its stop; a line starting STOP when past it
  local m v; m=$(cost graft-m4a); v=$(vcost)
  for row in "graft-m4a $m $(cat "$O/m4a.cost.start" 2>/dev/null || echo "$m") ${STOP_M4A:-3}" "graft-cell $v $(cat "$O/cell.cost.start" 2>/dev/null || echo "$v") ${STOP_CELL:-1}"; do
    set -- $row
    local d; d=$(python3 -c "print(round($2 - $3, 3))")
    echo "$1 today \$$2; the row \$$d since \$$3 (stop \$$4)"
    python3 -c "import sys; sys.exit(0 if $d < $4 else 1)" || echo "STOP: $1 past \$$4"
  done
}
stopped() { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past a stop"; return 0; }; return 1; }
ANCHOR=$(grep -E '^(install|customer_key) ' "$W/install.toml" | sed -E 's/.*= *"([^"]*)"/\1/' | xargs)
view() { (source tests/am1/lf13/env-m4a.sh; node tests/m5/bf46/view.mjs pages "$S/pages.json" >/dev/null) && "$RELVIEW" $ANCHOR "${1:-0}" <"$S/pages.json"; }
post() { "$G" --config "$W/install.toml" release post "$1" --edge "https://$FH" 2>&1; }
# A customer-signed Keys on m4a's Release from `spec`, bound to the view's last digest with the latest Keys entry.
keys_post() {  # spec-file name
  local v; v=$(view 0)
  echo "$v" | jq -r .keys_entry | python3 -c "import sys; sys.stdout.buffer.write(bytes.fromhex(sys.stdin.read().strip()))" >"$S/$2.keys"
  echo "before: $(echo "$v" | jq -c '{count, prev: .prev[0:12], generation: .keys.generation}') ring $("$DEC" keys "$S/$2.keys" | jq -c .ring)"
  "$G" --config "$W/install.toml" release entry "$1" --out "$S/$2.unsigned" --prev "$(echo "$v" | jq -r .prev)" \
    --keys "$S/$2.keys" >/dev/null && "$G" sign "$S/$2.unsigned" --out "$S/$2.signed" --key "$W/customer.key" >/dev/null \
    && post "$S/$2.signed"
  v=$(view 0); echo "$v" | jq -r .keys_entry | python3 -c "import sys; sys.stdout.buffer.write(bytes.fromhex(sys.stdin.read().strip()))" >"$S/$2.after"
  echo "after: $(echo "$v" | jq -c '{count, prev: .prev[0:12], generation: .keys.generation, controller_pin}') ring $("$DEC" keys "$S/$2.after" | jq -c .ring)"
}
# A secret from a 0600 seed file into a Secrets Store, never echoed: `<api fn> <store> <name> <file>`.
put_secret() {
  local body; body=$(mktemp); chmod 600 "$body"
  python3 -c "import json,sys; print(json.dumps([{'name': sys.argv[2], 'value': open(sys.argv[1]).read().strip(), 'comment': 'managed row ring seed, deleted at teardown', 'scopes': ['workers']}]))" "$4" "$3" >"$body"
  $1 "/secrets_store/stores/$2/secrets" -X POST -H 'content-type: application/json' --data-binary "@$body" | jq -c '{success, errors, name: .result[0]?.name}'
  rm -f "$body"
}
CELLS_JSON() {
  jq -cn --arg h "$CH" --arg acct "$CLOUDFLARE_VAULT_ACCOUNT_ID" --arg i "$(grep -E '^install ' "$C/install.toml" | sed -E 's/.*"(.*)"/\1/')" \
    --arg k "$(grep -E '^customer_key ' "$C/install.toml" | sed -E 's/.*"(.*)"/\1/')" \
    '[{cell: 1, account: $acct, host: $h, script: "graft-cell-edge", install: $i, customer_key: $k}]'
}

case $STEP in
state)
  { for n in $SITES $FRONT; do echo "$(deployment $n)"; done
    echo "vault scripts: $(vapi /workers/scripts | jq -c '[.result[]?.id]')"
    echo "vault buckets: $(vapi /r2/buckets | jq -c '[.result.buckets[]?.name]'); stores: $(vapi /secrets_store/stores | jq -c '[.result[]?.name]')"
    echo "vault DO namespaces: $(vapi /workers/durable_objects/namespaces | jq -c '[.result[]? | "\(.script) \(.class)"]')"
    echo "vault containers: $(vapi /containers/applications | jq -c '[.result[]?.name]'); queues: $(vapi /queues | jq -c '[.result[]?.queue_name]')"
    echo "m4a store secrets: $(api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -c '{n: (.result | length), mrow: [.result[] | select(.name | startswith("graft-mrow")) | .name]}')"
    echo "m4a containers running: $(api /containers/applications | jq -c '[.result[] | select(.name | startswith("graft-m4a")) | .instances // 0] | add')"
    v=$(view 0); echo "$v" | jq -c '{count, prev: .prev[0:12], keys_generation: .keys.generation, controller_pin, current}'
    echo "$v" | jq -r .keys_entry | python3 -c "import sys; sys.stdout.buffer.write(bytes.fromhex(sys.stdin.read().strip()))" >"$S/keys.now"
    echo "Keys.ring now: $("$DEC" keys "$S/keys.now" | jq -c '{generation, ring}')"
    if [ ! -s "$O/m4a.cost.start" ]; then
      cost graft-m4a >"$O/m4a.cost.start"; vcost >"$O/cell.cost.start"
      cp "$S/keys.now" "$S/keys.start"
      for n in $SITES $FRONT; do live_version $n >"$S/$n.version"; plain $n | jq -S 'del(.GRAFTYARD_SITES)' >"$S/$n.before.json"; done
      echo "start saved: m4a \$$(cat "$O/m4a.cost.start"), graft-cell \$$(cat "$O/cell.cost.start"), Keys $("$DEC" keys "$S/keys.start" | jq -c '{generation, ring}')"
    fi
    for n in $SITES $FRONT; do echo "revert to $n $(cut -c1-8 "$S/$n.version" 2>/dev/null)"; done
    spend
  } 2>&1 | log ;;
init)
  { [ -s "$C/install.toml" ] && { echo "the cell install exists: $C/install.toml"; exit 1; }
    for k in customer release; do
      openssl genpkey -algorithm ed25519 -out "$C/$k.pem" 2>/dev/null; chmod 600 "$C/$k.pem"
      openssl pkey -in "$C/$k.pem" -pubout -out "$C/$k.pub" 2>/dev/null
    done
    "$G" --config "$C/install.toml" init --account "$CLOUDFLARE_VAULT_ACCOUNT_ID" --zone "$FH" --customer-key "$C/customer.pub" | tail -2
    # Six ring seeds: one per cell site (3 to 5) and one per m4a site (0 to 2), whose public keys each table lists.
    python3 - "$C" <<'PY'
import json, os, sys
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as ser
c = sys.argv[1]
pubs = {}
for i in range(6):
    seed = os.urandom(32)
    f = f"{c}/ring-{i}.seed"
    with open(os.open(f, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as h:
        h.write(seed.hex())
    pubs[i] = list(Ed25519PrivateKey.from_private_bytes(seed).public_key().public_bytes(ser.Encoding.Raw, ser.PublicFormat.Raw))
json.dump(pubs, open(f"{c}/ring-pubs.json", "w"))
PY
    # The cell's table: its sites in the vault account, m4a's as Https at their workers.dev hosts. The front's table:
    # m4a's three as they are, plus the cell's as Https at theirs. Measured round trips are m4a's own (sites add's).
    python3 - "$C" "$W" "$CLOUDFLARE_VAULT_ACCOUNT_ID" "$CF_WORKERS_SUBDOMAIN" "$VSUB" <<'PY'
import json, re, sys
c, w, vacct, sub, vsub = sys.argv[1:]
pubs = {int(k): v for k, v in json.load(open(f"{c}/ring-pubs.json")).items()}
front = json.load(open(f"{w}/sites.json"))
regions = ["enam", "weur", "apac"]
cell = [{"id": 3 + n, "script": f"graft-cell-site-{3 + n}", "account": vacct, "region": regions[n], "jurisdiction": None,
         "bucket": f"graft-cell-packs-{3 + n}", "release": None, "link": {"binding": {"member_class": "Member"}}, "spare": False}
        for n in range(3)]
https = lambda s, host: {**s, "link": {"https": {"ring_host": host, "key": pubs[s["id"]]}}}
cell_table = cell + [https(s, f"{s['script']}.{sub}.workers.dev") for s in front]
front_table = front + [https(s, f"{s['script']}.{vsub}.workers.dev") for s in cell]
json.dump(cell_table, open(f"{c}/sites.json", "w"), indent=1)
json.dump(front_table, open(f"{c}/front-sites.json", "w"), indent=1)
toml = "".join(l + "\n" for l in open(f"{c}/install.toml").read().splitlines() if l not in ("sites = []", "rtt = []"))
for s in cell_table:
    toml += (f'\n[[sites]]\nid = {s["id"]}\nscript = "{s["script"]}"\naccount = "{s["account"]}"\nregion = "{s["region"]}"\n'
             f'bucket = "{s["bucket"]}"\nspare = false\n')
    if "binding" in s["link"]:
        toml += '\n[sites.link.binding]\nmember_class = "Member"\n'
    else:
        toml += f'\n[sites.link.https]\nring_host = "{s["link"]["https"]["ring_host"]}"\nkey = {s["link"]["https"]["key"]}\n'
# m4a's sites add measured 0 to 1 97 ms, 0 to 2 206 ms, 1 to 2 183 ms (tests/am1/results/install-m4a.md); the cell's
# sites are in the same three regions, so the same rows stand for 3 to 5 until its members measure their own.
for a, peer, ms in [(3, 4, 97), (3, 5, 206), (4, 5, 183)]:
    toml += f"\n[[rtt]]\nfrom = {a}\npeer = {peer}\nmedian_ms = {ms}\nat = 1\n"
open(f"{c}/install.toml", "w").write(toml)
PY
    "$G" --config "$C/install.toml" genesis --out "$C/genesis.unsigned" --release-key "$C/release.pub" --offline-keys \
      --sites 3,4,5 | grep -v "^ *graftyard-" | tail -2
    "$G" sign "$C/genesis.unsigned" --out "$C/genesis.signed" --key "$C/customer.pem" | tail -1
    "$G" sites ring-check --sites "$C/sites.json" --keys "$C/genesis.signed"
    # The cell's genesis stand-in (test-faults): its own Ids and Release on 3 to 5, the front's Names and Tokens on 0
    # to 2, so its members and edge read those on m4a through the signed ring calls.
    m4a=$("$DEC" placements "$W/genesis.signed")
    own=$("$DEC" placements "$C/genesis.signed")
    jq -n --argjson f "$m4a" --argjson c "$own" '{placements: {names: $f.placements.names, tokens: $f.placements.tokens,
      ids: $c.placements.ids, release: $c.placements.release}}' >"$C/genesis-records.json"
    jq -c '.placements | map_values(.sites)' "$C/genesis-records.json"
    echo "cell keys: ring $("$DEC" keys "$C/genesis.signed" | jq -c '[.ring[][0]]') sites; front's table: $(jq -c '[.[] | {id, https: (.link.https != null)}]' "$C/front-sites.json")"
  } 2>&1 | log ;;
store)
  { stopped && exit 3
    [ -n "$VSTORE" ] || VSTORE=$(vapi /secrets_store/stores -X POST -H 'content-type: application/json' \
      --data '{"name": "graft-cell"}' | jq -r '.result.id // empty')
    [ -n "$VSTORE" ] || { echo "no graft-cell store"; exit 1; }
    echo "graft-cell store: $(vapi /secrets_store/stores | jq -c '[.result[] | .name]')"
    # The cell's sites and edge sign with 3 to 5; the front edge signs its cell calls with 0. m4a's sites only verify.
    for i in 3 4 5; do echo "cell ring-$i: $(put_secret vapi "$VSTORE" "graft-cell-ring-$i" "$C/ring-$i.seed")"; done
    echo "m4a ring-0: $(put_secret api "$STORE" "graft-mrow-ring-0" "$C/ring-0.seed")"
  } 2>&1 | log ;;
keys)
  { stopped && exit 3
    python3 - "$C" "$S" <<'PY'
import json, sys
c, s = sys.argv[1:]
pubs = json.load(open(f"{c}/ring-pubs.json"))
json.dump({"Keys": {"ring": [[i, bytes(pubs[str(i)]).hex()] for i in (3, 4, 5)]}}, open(f"{s}/keys-add.json", "w"))
PY
    keys_post "$S/keys-add.json" keys-add
  } 2>&1 | log ;;
cellsite)
  { stopped && exit 3
    grep -q "build exit 0" "${BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
    # The cell's shard image in the vault account's registry, pushed once.
    if [ ! -s "$S/img" ]; then
      # Docker here answers only through sudo, so wrangler pushes as root with the vault account's credentials.
      dig=$(cd tests/m0 && sudo -n env PATH="$PATH" HOME="$HOME" CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID \
        CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN npx wrangler containers push "${IMG:?IMG, the cell shard image tag}" 2>&1 \
        | grep -oE "digest: sha256:[0-9a-f]{64}" | cut -c9-)
      [ -n "$dig" ] || { echo "the push printed no digest"; exit 1; }
      echo "registry.cloudflare.com/$CLOUDFLARE_VAULT_ACCOUNT_ID/${IMG%%:*}@$dig" >"$S/img"
    fi
    img=$(cat "$S/img"); echo "image ${img##*@}"
    # deploy.mjs takes one --ring-key per run, and `--only` only a script that exists: all three with site 3's seed,
    # then 4 and 5 again with their own.
    for i in all 4 5; do
      only=(); [ $i = all ] || only=(--only $i); k=$([ $i = all ] && echo 3 || echo $i)
      (cd "${TREE:?}" && vault node workers/site/deploy.mjs "$C/sites.json" --skip-build --test-faults --anchor "$C/install.toml" \
        --genesis "$C/genesis-records.json" --keys "$C/genesis.signed" --image "$img" --image-prev "$img" --ssh-off "${only[@]}" \
        --var GRAFTYARD_CELL=1 --ring-key "$VSTORE/graft-cell-ring-$k" ${RING_PUBLIC:+--ring-public} >"$S/cellsite-$i.raw" 2>&1); echo "sites $i deploy exit $?"
      grep -E "Current Version|rror|NOTE" "$S/cellsite-$i.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -6
    done
    for n in $CSITES; do
      vapi "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[]' | jq -c --arg n $n '{($n): .result.schedules}'
      echo "$(deployment $n vapi) workers.dev $(vapi "/workers/scripts/$n/subdomain" | jq -c .result)"
    done
    spend
  } 2>&1 | log ;;
celledge)
  { stopped && exit 3
    [ "$(vapi /workers/scripts | jq -r --arg n $COPS '[.result[]?.id] | index($n) != null')" = true ] || { echo "run ops first"; exit 1; }
    [ -d "${WEB:?WEB}" ] || { echo "no web build at $WEB"; exit 1; }
    (cd "${TREE:?}" && export PATH=$HOME/.cargo/bin:$PATH && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 \
      vault node tests/m1/integ/deploy-edge.mjs "$C/sites.json" "$CELL" --test-faults --anchor "$C/install.toml" \
        --genesis "$C/genesis-records.json" --web "$WEB" --ssh-off --var "HOST=$FH" --var GRAFTYARD_CELL=1 \
        --var "FORMATS_ENABLED=$(plain $FRONT | jq -r .FORMATS_ENABLED)" --ring-key "$VSTORE/graft-cell-ring-3" \
        --var MANAGED=on --ops $COPS \
        >"$S/celledge.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$S/celledge.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -3
    [ -s "$C/bed.token" ] || { (umask 077; python3 -c "import secrets; print(secrets.token_hex(24), end='')" >"$C/bed.token"); }
    vault npx --prefix tests/m0 wrangler secret put BED_TOKEN --name "$CELL" <"$C/bed.token" 2>&1 | grep -E "Success|rror" | tail -1
    sleep 8; echo "after $(deployment $CELL vapi)"
    echo "GET /api/v3/meta on the cell edge: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-mrow/1' "https://$CH/api/v3/meta")"
    "$G" --config "$C/install.toml" release post "$C/genesis.signed" --edge "https://$CH" 2>&1 | cut -c1-300
    spend
  } 2>&1 | log ;;
ops)
  { stopped && exit 3
    jq -n --arg m "$REPO/tests/m7/managed/ops.mjs" --arg n $COPS \
      '{name: $n, main: $m, compatibility_date: "2026-10-01", workers_dev: false, preview_urls: false}' >"$S/w-ops.json"
    vault npx --prefix tests/m0 wrangler deploy -c "$S/w-ops.json" 2>&1 | grep -E "Current Version|rror" | sed 's/\x1b\[[0-9;]*m//g' | tail -2
    echo "after $(deployment $COPS vapi) workers.dev $(vapi "/workers/scripts/$COPS/subdomain" | jq -c .result)"
    spend
  } 2>&1 | log ;;
ratebed)
  { stopped && exit 3
    jq -n --arg m "$REPO/tests/m7/managed/ratebed.mjs" --arg n $CRATE \
      '{name: $n, main: $m, compatibility_date: "2026-10-01", workers_dev: true, preview_urls: false,
        durable_objects: {bindings: [{name: "RATE", class_name: "RateCounter", script_name: "graft-cell-site-3"}]}}' >"$S/w-ratebed.json"
    vault npx --prefix tests/m0 wrangler deploy -c "$S/w-ratebed.json" 2>&1 | grep -E "Current Version|rror" | sed 's/\x1b\[[0-9;]*m//g' | tail -2
    [ -s "$C/ratebed.token" ] || { (umask 077; python3 -c "import secrets; print(secrets.token_hex(24), end='')" >"$C/ratebed.token"); }
    vault npx --prefix tests/m0 wrangler secret put RATEBED_TOKEN --name $CRATE <"$C/ratebed.token" 2>&1 | grep -E "Success|rror" | tail -1
    sleep 8
    echo "without the token: $(curl -s -o /dev/null -w '%{http_code}' "https://$RATEH/rate/push_state?key=x")"
    echo "with it: $(curl -s -H "x-ratebed-token: $(cat "$C/ratebed.token")" "https://$RATEH/rate/push_state?key=rate:git:192.0.2.1" | cut -c1-120)"
    spend
  } 2>&1 | log ;;
controller)
  { stopped && exit 3
    [ -f "${CTL:?CTL, the controller build folder}/build/index.js" ] || { echo "no controller build at $CTL"; exit 1; }
    cp workers/controller/entry.mjs "$CTL/entry.mjs"
    # What `deploy.mjs --taskbox` would add and this leaves out: the TaskBox's Sandbox container application and image,
    # WEBHOOK_SECRET, the two App keys and MODEL_KEY from a store, AGENTS_FRONT, the App ids, HARNESS, GRAFTYARD_HOST
    # and ROUTE_OTHERS. None is read on the tenant routes: `/_controller/tenant`, `tenant-jwt` and `tenant-wipe` read
    # only STATUS_TOKEN, TENANT_KEYS and ORGSLOTS. A webhook answers 503 without WEBHOOK_SECRET.
    jq -n --arg m "$CTL/entry.mjs" --arg n $CCTL \
      '{name: $n, main: $m, compatibility_date: "2026-10-01", workers_dev: true, preview_urls: false,
        version_metadata: {binding: "VERSION"}, vars: {TENANT_KEYS: "on"},
        durable_objects: {bindings: [{name: "TASKBOX", class_name: "TaskBox"}, {name: "ORGSLOTS", class_name: "OrgSlots"}]},
        migrations: [{tag: "v1", new_sqlite_classes: ["TaskBox", "OrgSlots"]}], observability: {enabled: true}}' >"$S/w-ctl.json"
    vault npx --prefix tests/m0 wrangler deploy -c "$S/w-ctl.json" 2>&1 | grep -E "Current Version|rror" | sed 's/\x1b\[[0-9;]*m//g' | tail -2
    [ -s "$C/status.token" ] || { (umask 077; python3 -c "import secrets; print(secrets.token_hex(24), end='')" >"$C/status.token"); }
    vault npx --prefix tests/m0 wrangler secret put STATUS_TOKEN --name $CCTL <"$C/status.token" 2>&1 | grep -E "Success|rror" | tail -1
    sleep 8
    echo "status without the token: $(curl -s -o /dev/null -w '%{http_code}' "https://$CTLH/_controller/status")"
    echo "status with it: $(curl -s -o /dev/null -w '%{http_code}' -H "x-controller-token: $(cat "$C/status.token")" "https://$CTLH/_controller/status")"
    echo "a webhook with no secret bound: $(curl -s -o /dev/null -w '%{http_code}' -X POST "https://$CTLH/" --data '{}')"
    echo "containers: $(vapi /containers/applications | jq -c '[.result[]?.name]')"
    spend
  } 2>&1 | log ;;
frontsite)
  { stopped && exit 3
    live_guard $SITES
    grep -q "build exit 0" "${BUILD_LOG:?}" || { echo "the site build did not finish"; exit 1; }
    # As fh4's day (tests/am3/hosted/fork-row.sh, site_day with INSIGHTS=1): every live GRAFTYARD_* flag kept, the
    # shard image and the audit stream as deployed, `--insights`, `--run-key`, `--oidc`, `--ops`.
    live=$(plain graft-m4a-site-a)
    VARS=()
    while IFS= read -r kv; do VARS+=(--var "$kv"); done < <(echo "$live" | jq -r 'to_entries[]
      | select(.key | test("^(SITE_ID|GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_INSIGHTS|GRAFTYARD_EDGE_ORIGIN)$") | not) | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${VARS[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    v=$(live_version graft-m4a-site-a)
    img=$(api "/workers/scripts/graft-m4a-site-a/versions/$v" | jq -r '.result.resources.script_runtime.containers[0].images.git')
    stream=$(live_settings graft-m4a-site-a | jq -r '.result.bindings[] | select(.name == "AUDIT_STREAM") | .pipeline')
    [ -n "$stream" ] && [ "$stream" != null ] && [ -n "$img" ] && [ "$img" != null ] || { echo "no AUDIT_STREAM or image on site a"; exit 1; }
    echo "image ${img##*@}; added: the cell's sites (Https) in GRAFTYARD_SITES, --ring-public, --keys"
    for n in $SITES; do echo "before $(deployment $n)"; done
    (cd "${TREE:?}" && node workers/site/deploy.mjs "$C/front-sites.json" --anchor "$W/install.toml" --image "$img" \
      --image-prev "$img" --skip-build --test-faults --ops graft-m4a-ops "${VARS[@]}" \
      --insights "$STORE/graft-m4a-INSIGHTS_APP_KEY_A" --edge-origin "https://$FH" --audit-stream "$stream" \
      --run-key "$STORE/graft-m4a-run-service-key" --oidc "$STORE" --ring-public --keys "$S/keys-add.after" \
      >"$S/frontsite.raw" 2>&1); rc=$?; echo "deploy exit $rc"
    grep -E "Current Version|rror|ring keys" "$S/frontsite.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -7
    [ "$rc" = 0 ] && python3 tests/m4/wp3/readers.py record m4a "$(git -C "$TREE" rev-parse HEAD)" $SITES
    for n in $SITES; do
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[{"cron":"0 0 1 1 *"}]' >/dev/null
      sleep 2
      api "/workers/scripts/$n/schedules" -X PUT -H 'content-type: application/json' --data '[]' | jq -c --arg n $n '{($n): .result.schedules}'
      echo "after $(deployment $n) workers.dev $(api "/workers/scripts/$n/subdomain" | jq -c .result)"
      echo "  vars changed: $(diff <(jq -S 'del(.SITE_ID)' "$S/$n.before.json") <(plain $n | jq -S 'del(.GRAFTYARD_SITES, .SITE_ID)') | grep '^[<>]' | cut -c1-70 | tr '\n' ' ')"
    done
    spend
  } 2>&1 | log ;;
frontedge)
  { stopped && exit 3
    live_guard $FRONT
    [ -d "${WEB:?WEB}" ] || { echo "no web build at $WEB"; exit 1; }
    before=$(plain $FRONT)
    KEEP=()
    while IFS= read -r kv; do KEEP+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
      | select(.key | test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES)$") | not)
      | "\(.key)=\(.value)"')
    echo "kept as live: $(printf '%s ' "${KEEP[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
    echo "before $(deployment $FRONT)"
    (cd "${TREE:?}" && export PATH=$HOME/.cargo/bin:$PATH && unset CARGO_TARGET_DIR && CARGO_INCREMENTAL=0 \
      node tests/m1/integ/deploy-edge.mjs "$C/front-sites.json" $FRONT --test-faults --anchor "$W/install.toml" \
        --ops graft-m4a-ops --web "$WEB" "${KEEP[@]}" --var GRAFTYARD_CELL=0 --var "GRAFTYARD_CELLS=$(CELLS_JSON)" \
        --var RATE_LIMITS=on ${FRONT_MANAGED:+--var MANAGED=on} --ring-key "$STORE/graft-mrow-ring-0" >"$S/frontedge.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$S/frontedge.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -3
    echo "plain-text diff:"; diff <(jq -S . "$S/$FRONT.before.json") <(plain $FRONT | jq -S 'del(.GRAFTYARD_SITES)') | grep '^[<>]' | cut -c1-160
    echo "after $(deployment $FRONT)"
    sleep 10; echo "GET /api/v3/meta on m4a: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-mrow/1' "https://$FH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
run)
  { stopped && exit 3
    # Each run seeds its own Apps and accounts: the first run's tag is the row's, a rerun's adds its count.
    RUN_TAG=$TAG$( [ "$N" -gt 0 ] && echo "r$((N + 1))" )
    jq -n --arg t "$RUN_TAG" --arg f "https://$FH" --arg c "https://$CH" --arg k "https://$CTLH" --arg r "https://$RATEH" \
      --arg fb "$W/bed.token" --arg cb "$C/bed.token" --arg st "$C/status.token" --arg rt "$C/ratebed.token" --arg o "$O/run" --arg sd "$S" \
      '{mode: "hosted", tag: $t, front: $f, cell: $c, controller: $k, ratebed: $r, front_bed: $fb, cell_bed: $cb,
        status_token: $st, ratebed_token: $rt, out: $o, state_dir: $sd, front_sites: [0, 1, 2], cell_sites: [3, 4, 5]}
        + (if env.CHECKS then {checks: env.CHECKS} else {} end)' >"$S/row.json"
    GRAFTYARD_BIN=$G node tests/m7/managed/driver.mjs run "$S/row.json"; echo "driver exit $?"
    # The run's tokens stay out of the checkout: the CLI's status token copy goes.
    rm -f "$O/run/status.token"
    spend
  } 2>&1 | log ;;
undo)
  { GRAFTYARD_BIN=$G node tests/m7/managed/driver.mjs undo "$S/row.json"; echo "driver undo exit $?"
    python3 - "$S" "$DEC" <<'PY'
import json, subprocess, sys
s, dec = sys.argv[1:]
start = json.loads(subprocess.run([dec, "keys", f"{s}/keys.start"], capture_output=True, text=True, check=True).stdout)
json.dump({"Keys": {"ring": start["ring"]}}, open(f"{s}/keys-undo.json", "w"))
print(f"the ring the row started with (generation {start['generation']}): {start['ring']}")
PY
    keys_post "$S/keys-undo.json" keys-undo
    a=$("$DEC" keys "$S/keys-undo.after" | jq -c .ring); b=$("$DEC" keys "$S/keys.start" | jq -c .ring)
    echo "Keys.ring read back equal to the start: $( [ "$a" = "$b" ] && echo yes || echo NO) ($a)"
  } 2>&1 | log ;;
revert)
  { for n in $FRONT $SITES; do
      v=$(cat "$S/$n.version"); echo "rollback $n to ${v:0:8}"
      (cd tests/m0 && npx wrangler rollback "$v" --name "$n" --message "managed row revert" -y >"$S/$n.rollback.raw" 2>&1); echo "rollback exit $?"
      echo "after $(deployment $n)"
      echo "  vars as before the row: $( [ "$(plain $n | jq -S 'del(.GRAFTYARD_SITES)')" = "$(jq -S . "$S/$n.before.json")" ] && echo yes || echo NO); MANAGED $(plain $n | jq -r '.MANAGED // "unset"')"
    done
    # A rollback keeps the script's workers.dev setting, which `--ring-public` turned on: off again as the row found
    # it (a script setting, so no new version).
    for n in $SITES; do
      api "/workers/scripts/$n/subdomain" -X POST -H 'content-type: application/json' \
        --data '{"enabled": false, "previews_enabled": false}' >/dev/null
      echo "$n workers.dev $(api "/workers/scripts/$n/subdomain" | jq -c .result)"
    done
    sleep 10; echo "GET /api/v3/meta on m4a: $(curl -s -D - -o /dev/null -H 'user-agent: graftyard-mrow/1' "https://$FH/api/v3/meta" | grep -ciE '^x-ratelimit' ) x-ratelimit headers"
    spend
  } 2>&1 | log ;;
teardown)
  { # A site script consumes its queue, which blocks deleting either: the consumers go first, then the scripts, then
    # the queues.
    cq() { vapi "/queues?per_page=100" | jq -r '.result[]? | select(.queue_name | startswith("graft-cell-")) | .queue_id'; }
    for q in $(cq); do for c in $(vapi "/queues/$q/consumers" | jq -r '.result[]?.consumer_id'); do
      echo "delete consumer: $(vapi "/queues/$q/consumers/$c" -X DELETE | jq -c '{success, errors}')"; done; done
    for n in $CCTL $CRATE $COPS $CELL $CSITES; do echo "delete $n: $(vapi "/workers/scripts/$n?force=true" -X DELETE | jq -c '{success, errors}')"; done
    for q in $(cq); do echo "delete queue: $(vapi "/queues/$q" -X DELETE | jq -c '{success, errors}')"; done
    for a in $(vapi /containers/applications | jq -r '.result[]? | select(.name | startswith("graft-cell-")) | .id'); do
      echo "delete container app: $(vapi "/containers/applications/$a" -X DELETE | jq -c '{success, errors}')"; done
    for b in $(vapi /r2/buckets | jq -r '.result.buckets[]? | select(.name | startswith("graft-cell-")) | .name'); do
      # A bucket deletes only empty: its objects first (the cell's repository, at most a few dozen here).
      for k in $(vapi "/r2/buckets/$b/objects?per_page=1000" | jq -r '.result[]?.key'); do
        vapi "/r2/buckets/$b/objects/$(python3 -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$k")" \
          -X DELETE | jq -r .success; done | sort | uniq -c | sed "s/^/  $b objects deleted: /"
      echo "delete bucket $b: $(vapi "/r2/buckets/$b" -X DELETE | jq -c '{success, errors}')"
    done
    if [ -n "$VSTORE" ]; then
      for id in $(vapi "/secrets_store/stores/$VSTORE/secrets?per_page=100" | jq -r '.result[]?.id'); do
        vapi "/secrets_store/stores/$VSTORE/secrets/$id" -X DELETE | jq -c '{deleted: .success}'; done
      echo "delete store graft-cell: $(vapi "/secrets_store/stores/$VSTORE" -X DELETE | jq -c '{success, errors}')"
    fi
    for id in $(api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -r '.result[] | select(.name | startswith("graft-mrow-")) | .id'); do
      echo "m4a secret: $(api "/secrets_store/stores/$STORE/secrets/$id" -X DELETE | jq -c '{deleted: .success}')"; done
    for ns in $(vapi /workers/durable_objects/namespaces | jq -r '.result[]? | select(.script | startswith("graft-cell-")) | .id'); do
      echo "delete DO namespace: $(vapi "/workers/durable_objects/namespaces/$ns" -X DELETE | jq -c '{success, errors}')"; done
    echo "vault DO namespaces now: $(vapi /workers/durable_objects/namespaces | jq -c '[.result[]? | "\(.script) \(.class)"]')"
    echo "vault account now: scripts $(vapi /workers/scripts | jq -c '[.result[]?.id]'), buckets $(vapi /r2/buckets | jq -c '[.result.buckets[]?.name]'), stores $(vapi /secrets_store/stores | jq -c '[.result[]?.name]'), containers $(vapi /containers/applications | jq -c '[.result[]?.name]'), queues $(vapi /queues | jq -c '[.result[]?.queue_name]')"
    echo "m4a store: $(api "/secrets_store/stores/$STORE/secrets?per_page=100" | jq -c '{n: (.result | length), mrow: [.result[] | select(.name | startswith("graft-mrow")) | .name]}')"
    echo "m4a containers running: $(api /containers/applications | jq -c '[.result[] | select(.name | startswith("graft-m4a")) | .instances // 0] | add')"
    spend
  } 2>&1 | log ;;
cost) { spend; } 2>&1 | log ;;
*) echo "step: state init store keys cellsite ops celledge ratebed controller frontsite frontedge run undo revert teardown cost"; exit 2 ;;
esac
