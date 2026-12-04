#!/bin/bash
# BF-9's managed-cell half, the same-account stand-in on graft-m4a (front) and graft-m2b (cell): the lead's GO of
# 2026-12-04, option (i), with a $2 stop per install and a stop at any 5xx cellbed does not reproduce
# (`decisions/OPEN-QUESTIONS.md`, F284). Edge days only, no site day. The window is edge days, run, revert, nothing
# else: with GRAFTYARD_CELL=1 on m4a, every existing m4a id (bits 0) routes to m2b until the revert. One step per call,
# each logged to tests/m7/raw/bf9-<tag>/<step>.log, scrubbed.
#
#   bash tests/m7/bf9/row.sh <tag> <step>
#
# Steps, in order:
#   state    both edges' versions and plain-text vars, the Ids read below, and both installs' day totals; saves the
#            live versions and vars for the revert (~/.graft-bf9/), once. The Ids read takes no bed token (the lead's
#            ruling): a live scan of every site script for GRAFTYARD_CELL, beside the code fact that an Ids fold takes
#            its cell from that var at creation (0 when unset) and took a hard-coded 0 before 98de25c8. With
#            M4A_BED and M2B_BED (bed token files) it also reads each fold through `/_bed/identity`
#   base     the m4a repository M4A_ID read by id through m4a, before the window
#   seed     a random 32-byte seed written from a file to the Secrets Store as SECRET (default graft-bf9-front-ring),
#            never echoed
#   cell     m2b's edge from this tree: every live plain-text var kept, plus GRAFTYARD_CELL=0
#   front    m4a's edge from this tree with WEB: every live plain-text var kept, plus GRAFTYARD_CELL=1,
#            GRAFTYARD_CELLS (cell 0 at m2b's edge), RATE_LIMITS=on, and --ring-key <store>/SECRET
#   run      driver.py run, with M2B_ID and M4A_ID
#   revert   both edges back to the versions `state` saved (`wrangler rollback`), the secret deleted, then `base` again
#
# Deploy output stays in ~/.graft-bf9, out of the checkout. Needs CLOUDFLARE_*, CF_WORKERS_SUBDOMAIN,
# ~/.graft-m4a/{sites.json,install.toml}, ~/.graft-m2b/{sites.json,install.toml} and tests/m0's wrangler.
set -uo pipefail
TAG=${1:?tag}; STEP=${2:?step}
REPO=$(cd "$(dirname "$0")/../../.." && pwd); cd "$REPO"
O=$REPO/tests/m7/raw/bf9-$TAG; mkdir -p "$O"
W=$HOME/.graft-bf9; mkdir -p "$W"; chmod 700 "$W"
FRONT=graft-m4a-edge; CELL=graft-m2b-edge
FH=$FRONT.$CF_WORKERS_SUBDOMAIN.workers.dev; CH=$CELL.$CF_WORKERS_SUBDOMAIN.workers.dev
SECRET=${SECRET:-graft-bf9-front-ring}
STOP=${STOP:-2}
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
source "${REPO}/tests/fanout/live.sh"
STORE=$(api /secrets_store/stores | jq -r '.result[0].id')
scrub() { sed -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$STORE/<store>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" \
  -e "s#$HOME/#~/#g" -e "s#$REPO/#<checkout>/#g"; }
N=$(ls "$O" | grep -c "^$STEP" || true)
L="$O/$STEP$( [ "$N" -gt 0 ] && echo "-$((N + 1))" ).log"
log() { { date -u +%FT%TZ; git rev-parse --short HEAD; cat; } | scrub >"$L"; cat "$L"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
cost() { PREFIX=$1 python3 tests/fanout/acctcost.py "$(date -u +%Y-%m-%dT00:00:00Z)" | head -1 | jq -r '.prefix_usd // 0'; }
spend() {  # each install's row spend against STOP; prints STOP when past it
  for i in graft-m4a graft-m2b; do
    local day; day=$(cost $i)
    if [ -s "$W/$i.cost.start" ]; then
      local s; s=$(cat "$W/$i.cost.start"); local row; row=$(python3 -c "print(round($day - $s, 3))")
      echo "$i today \$$day; the row \$$row since \$$s (stop \$$STOP)"
      python3 -c "import sys; sys.exit(0 if $row < $STOP else 1)" || echo "STOP: $i past \$$STOP"
    else echo "$i today \$$day"; fi
  done
}
stopped() { spend | tee /dev/stderr | grep -q "^STOP" && { echo "not run: past the stop"; return 0; }; return 1; }
ids() {  # an install's Ids fold, through its own edge's bed route
  local tok; tok=$(cat "$2" 2>/dev/null) || { echo "no bed token at $2"; return; }
  curl -s -m 60 -H "user-agent: graftyard-bf9/1" -H "x-bed-token: $tok" -H 'content-type: application/json' \
    --data '{"chain":"ids","read":{}}' "https://$1/_bed/identity" | jq -c '.value'
}
# An edge day from this tree: every live plain-text var but the ones deploy-edge.mjs writes itself, then $@.
edge_day() {  # script install-dir extra-args...
  local name=$1 dir=$2; shift 2
  local before; before=$(plain "$name")
  [ -s "$W/$name.before.json" ] || echo "$before" | jq -S 'del(.GRAFTYARD_SITES)' >"$W/$name.before.json"
  local keep=()
  while IFS= read -r kv; do keep+=(--var "$kv"); done < <(echo "$before" | jq -r 'to_entries[]
    | select(.key | test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY|GRAFTYARD_GENESIS.*|OPS_SCRIPT|PLAN|SSH_OPTION|SSH_HOST_KEYS|EDGE_CAP_BYTES|PART_BYTES|HOST)$") | not)
    | "\(.key)=\(.value)"')
  echo "kept as live: $(printf '%s ' "${keep[@]}" | grep -o -- '--var [A-Z_0-9]*' | cut -c7- | tr '\n' ' ')"
  echo "before $(deployment "$name")"
  (unset CARGO_TARGET_DIR; CARGO_INCREMENTAL=0 node tests/m1/integ/deploy-edge.mjs "$dir/sites.json" "$name" --test-faults \
    --anchor "$dir/install.toml" --ops "${name%-edge}-ops" "${keep[@]}" "$@" >"$W/$name.deploy.raw" 2>&1); echo "deploy exit $?"
  grep -E "Current Version|rror" "$W/$name.deploy.raw" | sed 's/\x1b\[[0-9;]*m//g' | tail -4
  plain "$name" | jq -S 'del(.GRAFTYARD_SITES)' >"$W/$name.after.json"
  echo "plain-text diff:"; diff "$W/$name.before.json" "$W/$name.after.json" | grep '^[<>]' | cut -c1-200
  echo "after $(deployment "$name")"
  echo "flags $(live_settings "$name" | jq -c '.result.compatibility_flags')"
}

case $STEP in
state)
  { for n in $FRONT $CELL; do echo "$(deployment $n)"; echo "  vars $(plain $n | jq -c 'del(.GRAFTYARD_SITES, .FORMATS_ENABLED, .GRAFTYARD_CUSTOMER_KEY) | with_entries(.value |= .[0:40])')"; done
    for i in graft-m4a graft-m2b; do [ -s "$W/$i.cost.start" ] || cost $i >"$W/$i.cost.start"; done
    # Each edge's deploy inputs from its own live vars, when the install state is not on this orb: the table it
    # serves and the anchor (`install`, `customer_key`), the only lines deploy-edge.mjs reads from install.toml.
    for i in graft-m4a graft-m2b; do
      d=$HOME/.$i; live=$(live_settings "$i-edge")
      if [ ! -s "$d/sites.json" ]; then mkdir -p "$d"; chmod 700 "$d"
        echo "$live" | jq -r '.result.bindings[] | select(.name == "GRAFTYARD_SITES") | .text' >"$d/sites.json"
        echo "$live" | jq -r '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add
          | "install = \"\(.GRAFTYARD_INSTALL)\"\ncustomer_key = \"\(.GRAFTYARD_CUSTOMER_KEY)\""' >"$d/install.toml"
        echo "$i: sites.json and install.toml written from the live edge"
      fi
      same=$( [ "$(jq -S -c . "$d/sites.json")" = "$(echo "$live" | jq -r '.result.bindings[] | select(.name == "GRAFTYARD_SITES") | .text' | jq -S -c .)" ] && echo yes || echo NO)
      echo "$i: sites.json is the live table: $same"
    done
    for n in $FRONT $CELL; do [ -s "$W/$n.version" ] || deployment $n | jq -r '.versions[0] | split(" ")[0]' >"$W/$n.version"; echo "revert to $n $(cat "$W/$n.version")"; done
    # The Ids read. Every site script in the account: a GRAFTYARD_CELL set anywhere means an Ids group leasing other
    # bits. The code fact beside it: IdsFold::new takes crate::cell_bits(), GRAFTYARD_CELL or 0 when unset
    # (workers/site/src/family.rs, Ids new_fold), and before 98de25c8 it was IdsFold::new(0).
    scripts=$(api /workers/scripts | jq -r '.result[].id | select(test("-site-"))')
    set_on=$(for s in $scripts; do
      live_settings "$s" | jq -r --arg s "$s" '.result.bindings[] | select(.name == "GRAFTYARD_CELL") | "\($s) GRAFTYARD_CELL=\(.text)"'
    done)
    echo "Ids read: $(echo "$scripts" | wc -w) site scripts scanned, $(echo -n "$set_on" | grep -c . ) set GRAFTYARD_CELL"
    [ -n "$set_on" ] && echo "$set_on" | sed 's/^/  /'
    echo "  code: IdsFold::new(crate::cell_bits()), 0 when GRAFTYARD_CELL is unset; IdsFold::new(0) before 98de25c8"
    [ -z "$set_on" ] && echo "  so every Ids group in the account leases cell 0, and bits 1 are unused" \
      || echo "  STOP: a site script sets GRAFTYARD_CELL; check its bits against 1 before the front day"
    [ -n "${M4A_BED:-}" ] && echo "m4a Ids fold: $(ids "$FH" "$M4A_BED")"
    [ -n "${M2B_BED:-}" ] && echo "m2b Ids fold: $(ids "$CH" "$M2B_BED")"
    spend
  } 2>&1 | log ;;
base)
  { python3 tests/m7/bf9/driver.py base "https://$FH" "$O" "${M4A_ID:?M4A_ID}"; } 2>&1 | log ;;
seed)
  { f=$(mktemp); chmod 600 "$f"; python3 -c "import os; print(os.urandom(32).hex(), end='')" >"$f"
    body=$(mktemp); chmod 600 "$body"
    python3 -c "import json,sys; print(json.dumps([{'name': sys.argv[2], 'value': open(sys.argv[1]).read(), 'comment': 'BF-9 front ring seed, delete at revert', 'scopes': ['workers']}]))" "$f" "$SECRET" >"$body"
    rm -f "$f"
    api "/secrets_store/stores/$STORE/secrets" -X POST -H 'content-type: application/json' --data-binary "@$body" | jq -c '{success, errors, name: .result[0]?.name}'
    rm -f "$body"
  } 2>&1 | log ;;
cell)
  { live_guard $CELL   # F297: the live vars below come from the deployed version
    stopped && exit 3
    # m2b's Analytics Engine bindings as they are live (M7-WP12's PAGES and TRAFFIC). SLO_STREAM is left out: its
    # stream was deleted, so sends fail either way, and the revert's rollback brings the binding back.
    ae=()
    while IFS=' ' read -r n d; do ae+=("--$(echo "$n" | tr 'A-Z' 'a-z')" "$d"); done < <(live_settings "$CELL" \
      | jq -r '.result.bindings[] | select(.type == "analytics_engine" and (.name == "PAGES" or .name == "TRAFFIC")) | "\(.name) \(.dataset)"')
    echo "analytics engine kept: ${ae[*]}"
    edge_day $CELL "$HOME/.graft-m2b" --var GRAFTYARD_CELL=0 "${ae[@]}"
    sleep 10; echo "GET /api/v3/meta on m2b: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-bf9/1' "https://$CH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
front)
  { live_guard $FRONT   # F297: the live vars below come from the deployed version
    stopped && exit 3
    [ -d "${WEB:?WEB, the web build}" ] || { echo "no web build at $WEB"; exit 1; }
    # The cell's account is a name no site has. Both installs' sites are in one account, so naming that account
    # would make by_record (graftyard_wire::cell) send every m4a owner to m2b for the whole window.
    cells=$(jq -cn --arg h "$CH" '[{cell: 0, account: "bf9-no-account", host: $h}]')
    edge_day $FRONT "$HOME/.graft-m4a" --web "$WEB" --var GRAFTYARD_CELL=1 --var "GRAFTYARD_CELLS=$cells" --var RATE_LIMITS=on \
      --ring-key "$STORE/$SECRET"
    sleep 10; echo "GET /api/v3/meta on m4a: $(curl -s -o /dev/null -w '%{http_code}' -H 'user-agent: graftyard-bf9/1' "https://$FH/api/v3/meta")"
    spend
  } 2>&1 | log ;;
run)
  { stopped && exit 3
    python3 tests/m7/bf9/driver.py run "https://$FH" "https://$CH" "$O" "${M2B_ID:?M2B_ID}" "${M4A_ID:?M4A_ID}"; echo "driver exit $?"
    spend
  } 2>&1 | log ;;
revert)
  { for n in $FRONT $CELL; do
      v=$(cat "$W/$n.version"); echo "rollback $n to $v"
      (cd tests/m0 && npx wrangler rollback "$v" --name "$n" --message "BF-9 revert" -y >"$W/$n.rollback.raw" 2>&1); echo "rollback exit $?"
      echo "after $(deployment $n)"
      echo "  vars same as before the row: $( [ "$(plain $n | jq -S 'del(.GRAFTYARD_SITES)')" = "$(jq -S . "$W/$n.before.json")" ] && echo yes || echo NO)"
    done
    id=$(api "/secrets_store/stores/$STORE/secrets?search=$SECRET" | jq -r --arg s "$SECRET" '.result[]? | select(.name == $s) | .id')
    [ -n "$id" ] && api "/secrets_store/stores/$STORE/secrets/$id" -X DELETE | jq -c '{deleted: .success}' || echo "no secret $SECRET"
    sleep 10
    python3 tests/m7/bf9/driver.py base "https://$FH" "$O" "${M4A_ID:?M4A_ID}"
    spend
  } 2>&1 | log ;;
*) echo "step: state base seed cell front run revert"; exit 2 ;;
esac
