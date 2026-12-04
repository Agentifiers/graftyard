#!/bin/bash
# BF-85's site day and edge day on graft-m2b (tests/m7/results/bf85.md), on the lead's GO with a $3 stop. Both keep
# what the live scripts hold and add only what BF-85 needs:
# - the site day ships this main's site build (it reads 32.45, 32.46 and 0x12.18), keeps SHARD_INSTANCE and every
#   live plain-text var, and sets GRAFTYARD_AUDIT=1, so the `Audit` finisher runs the undelete's and the account
#   row's owed steps; the git shard image is rebuilt, since containers/ changed after graft-m2b's last day (e77c3a08);
# - the edge day carries every live plain-text var and appends 18.11, 32.17, 32.45, 32.46 and 18.18 to
#   FORMATS_ENABLED (32.13 is already on). This is the edge var, not a Release-group `FormatsEnable` (F124).
#
#   bash tests/m7/wp13/days.sh image|site|edge|check
#
# Logs go to tests/m7/raw/bf85/, scrubbed of the account, the subdomain and the home directory.
set -uo pipefail
PH=${1:?image|site|edge|check}
REPO=$(cd "$(dirname "$0")/../../.." && pwd)
O=$REPO/tests/m7/raw/bf85; mkdir -p "$O"
W=$HOME/.graft-m2b
B="https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID"
api() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "$B$1" "${@:2}"; }
source "${REPO}/tests/fanout/live.sh"
# The install's customer key (public, but kept out of the logs with the rest): its first 8 hex from the live edge.
CK=$(live_settings graft-m2b-edge | jq -r '.result.bindings[] | select(.name == "GRAFTYARD_CUSTOMER_KEY") | .text' | cut -c1-8)
scrub() { sed -E -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s#$HOME/#~/#g" \
  -e "s/${CK:-x^}[0-9a-f]*(\.\.\.)?/<customer-key>/g"; }
log() { { date -u +%FT%TZ; git -C "$REPO" rev-parse --short HEAD; cat; } | scrub >"$O/day-$PH.log"; cat "$O/day-$PH.log"; }
deployment() { api "/workers/scripts/$1/deployments" | jq -c --arg n "$1" '.result.deployments[0] | {script: $n, created_on, versions: [.versions[]? | "\(.version_id[0:8]) \(.percentage)"]}'; }
plain() { live_settings "$1" | jq -c '[.result.bindings[] | select(.type == "plain_text") | {(.name): .text}] | add'; }
SITES="graft-m2b-site-a graft-m2b-site-b graft-m2b-site-c"
ADD=18.11,32.17,32.45,32.46,18.18
export PATH=$HOME/.cargo/bin:$PATH CARGO_INCREMENTAL=0

case $PH in
image)
  # The orb's user is not in the docker group; passwordless sudo reaches the daemon, and wrangler's push goes through
  # a wrapper named by WRANGLER_DOCKER_BIN (tests/m4/wp4/image.sh).
  { bin=$(mktemp -d); printf '#!/bin/sh\nexec sudo -n docker "$@"\n' >"$bin/docker"; chmod +x "$bin/docker"
    cd "$REPO" && sudo -n docker build -q -t graft-m1-site-gitshard-git:bf85 containers/git && \
      (cd tests/m0 && WRANGLER_DOCKER_BIN="$bin/docker" npx wrangler containers push graft-m1-site-gitshard-git:bf85); echo "push exit $?"
    sudo -n docker inspect --format '{{join .RepoDigests "\n"}}' graft-m1-site-gitshard-git:bf85 | grep -E '^registry.cloudflare.com/' | head -1 | tee "$O/image.txt"
    rm -rf "$bin"
  } 2>&1 | log ;;
site)
  { live_guard $SITES   # F297: the live vars below come from the deployed version
    IMG=$(cat "$O/image.txt"); [ -n "$IMG" ] || { echo "no image: run the image phase"; exit 1; }
    for n in $SITES; do echo "before $(deployment $n) $(plain $n | jq -c 'del(.GRAFTYARD_INSTALL, .GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)')"; done
    # Every live plain-text var of site a but the ones deploy.mjs writes itself, then GRAFTYARD_AUDIT=1.
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(plain graft-m2b-site-a | jq -r \
      'to_entries[] | select(.key | test("^(SITE_ID|GRAFTYARD_INSTALL|GRAFTYARD_SITES|GRAFTYARD_CUSTOMER_KEY)$") | not) | "\(.key)=\(.value)"')
    keep+=(--var GRAFTYARD_AUDIT=1)
    echo "vars: ${keep[*]}"
    (cd "$REPO" && BED_TOKEN_FILE=$W/bed.token node workers/site/deploy.mjs "$W/sites.json" --test-faults --anchor "$W/install.toml" \
      --image "$IMG" "${keep[@]}" >"$O/site-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$O/site-deploy.raw" | tail -6
    for n in $SITES; do echo "after $(deployment $n) $(plain $n | jq -c 'del(.GRAFTYARD_INSTALL, .GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)')"; api "/workers/scripts/$n/schedules" | jq -c --arg n $n '{($n): [.result.schedules[]?.cron]}'; done
    scrub <"$O/site-deploy.raw" >"$O/site-deploy.tmp" && mv "$O/site-deploy.tmp" "$O/site-deploy.raw"
  } 2>&1 | log ;;
edge)
  { live_guard graft-m2b-edge   # F297: the live vars below come from the deployed version
    before=$(plain graft-m2b-edge); echo "$before" | jq -S 'del(.GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)' >"$O/edge-before.json"
    fmt=$(echo "$before" | jq -r .FORMATS_ENABLED); new=$fmt
    for f in ${ADD//,/ }; do echo ",$new," | grep -q ",$f," || new=$new,$f; done
    echo "FORMATS_ENABLED adds: ${new#"$fmt"}"
    keep=()
    while IFS= read -r kv; do keep+=(--var "$kv"); done < <(echo "$before" | jq -r --arg f "$new" '. + {FORMATS_ENABLED: $f}
      | to_entries[] | select(.key | test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY)$") | not) | "\(.key)=\(.value)"')
    echo "carried: $(echo "$before" | jq -r 'keys | map(select(test("^(GRAFTYARD_SITES|GRAFTYARD_INSTALL|GRAFTYARD_CUSTOMER_KEY)$") | not)) | join(",")')"
    echo "before $(deployment graft-m2b-edge)"
    (cd "$REPO" && node tests/m1/integ/deploy-edge.mjs "$W/sites.json" graft-m2b-edge --test-faults --anchor "$W/install.toml" \
      --ops graft-m2b-ops "${keep[@]}" >"$O/edge-deploy.raw" 2>&1); echo "deploy exit $?"
    grep -E "Current Version|rror" "$O/edge-deploy.raw" | tail -4
    plain graft-m2b-edge | jq -S 'del(.GRAFTYARD_SITES, .GRAFTYARD_CUSTOMER_KEY)' >"$O/edge-after.json"
    echo "binding diff (plain text; only FORMATS_ENABLED may change):"; diff "$O/edge-before.json" "$O/edge-after.json" | grep '^[<>]' | cut -c1-200
    echo "after $(deployment graft-m2b-edge)"
    (cd "$REPO" && python3 tests/fanout/edgever.py "$O/edge-deploy.raw" graft-m2b-edge); echo "edgever exit $?"
    for f in edge-deploy.raw edge-before.json edge-after.json; do scrub <"$O/$f" >"$O/$f.tmp" && mv "$O/$f.tmp" "$O/$f"; done
  } 2>&1 | log ;;
check)
  { for n in $SITES graft-m2b-edge graft-m2b-ops; do echo "$(deployment $n) $(plain $n | jq -c '{FORMATS_ENABLED, SHARD_INSTANCE, GRAFTYARD_AUDIT}')"; done
  } 2>&1 | log ;;
*) echo "phase: image site edge check"; exit 2 ;;
esac
