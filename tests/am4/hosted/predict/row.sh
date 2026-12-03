#!/usr/bin/env bash
# LM-4's hosted rerun of L0-05 and L0-06 on the product's predictor (AM4-WP1; the lead's GO of 2026-12-03, $3 stop):
# k = 7 standard-4 shards of `graft-m4p-predict` (shard.js) on one site, the replay network loaded into each, and one
# run of `tests/am4/predictbed` at A1's 4.17 pushes/s with its 60 s leading window. Spend is counted on the `graft-m4p`
# prefix alone (tests/fanout/acctcost.py) from `deploy`.
#
#   M=<checkout of the main commit under test> NET=<netpack dir> WP16=<replay dir> bash row.sh <step>
#   steps: image | deploy | upload | load | check | gate | run | cost | teardown
#
# NET holds pack.pack and shallow from tests/m0/wp16/netpack.sh, WP16 the replay's events.json and truth.json
# (tests/am4/predictbed/run.sh builds both). Logs go to $OUT (tests/am4/raw/m4p by default), with account, subdomain
# and home paths scrubbed.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); REPO=$(cd "$here/../../../.." && pwd)
M=${M:-$REPO}; K=${K:-7}; STOP=${STOP:-3}; GATE=${GATE:-0.5}; HINT=${HINT:-weur}
OUT=${OUT:-$REPO/tests/am4/raw/m4p}; mkdir -p "$OUT"
STEP=${1:?step}
TOKF=$HOME/.m4p-token
W="$M/tests/m0/node_modules/.bin/wrangler"; [ -x "$W" ] || W="$REPO/tests/m0/node_modules/.bin/wrangler"
URL="https://graft-m4p-predict.$CF_WORKERS_SUBDOMAIN.workers.dev"
scrub() { sed "${@}" -e "s/$CLOUDFLARE_ACCOUNT_ID/<install-account>/g" -e "s/$CF_WORKERS_SUBDOMAIN/<sub>/g" -e "s#$HOME/#~/#g"; }
log() { { date -u +%FT%TZ; git -C "$M" rev-parse --short HEAD; cat; } | scrub | tee -a "$OUT/$STEP.log"; }
tok() { cat "$TOKF"; }
call() { curl -sS --max-time "${T:-600}" -H "authorization: Bearer $(tok)" "$@"; }
spend() {
  [ -s "$OUT/cost.from" ] || { echo "row not started"; return 0; }
  local from; from=$(date -u -d @"$(cat "$OUT/cost.from")" +%FT%TZ)
  local u; u=$(PREFIX=graft-m4p python3 "$REPO/tests/fanout/acctcost.py" "$from" | head -1 | jq -r '.prefix_usd // 0')
  echo "row since $from: graft-m4p \$$u (stop \$$STOP)"
  python3 -c "import sys; sys.exit(0 if $u < $STOP else 1)" || echo "STOP: the row passed its \$$STOP stop"
}
past_stop() { spend | tee /dev/stderr | grep -q "^STOP"; }

case $STEP in
image)
  [ -s "$OUT/cost.from" ] || date -u +%s >"$OUT/cost.from"
  T=$(git -C "$M" rev-parse --short HEAD)
  { docker build -q -t "graft-m4p-git:$T" "$M/containers/git" &&
    "$W" containers push "graft-m4p-git:$T" 2>&1 | grep -E "sha256|rror|Pushed|digest" | tail -n 3
    img=$(docker inspect --format '{{join .RepoDigests "\n"}}' "graft-m4p-git:$T" |
      grep "registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/graft-m4p-git@" | head -1)
    [ -n "$img" ] || { echo "STOP: no digest-pinned name in the registry"; exit 1; }
    echo "$img" >"$OUT/image"; echo "image ${img##*/} from $T"; } 2>&1 | log ;;
deploy)
  [ -s "$OUT/image" ] || { echo "run the image step first"; exit 1; }
  [ -s "$TOKF" ] || { head -c 24 /dev/urandom | base64 | tr -d '/+=' >"$TOKF"; chmod 600 "$TOKF"; }
  [ -s "$OUT/cost.from" ] || date -u +%s >"$OUT/cost.from"
  "$W" r2 bucket create graft-m4p-net 2>&1 | tail -n 2
  D=$(mktemp -d); cp "$here/shard.js" "$D/"; sed "s#\"IMAGE\"#\"$(cat "$OUT/image")\"#" "$here/wrangler.jsonc" >"$D/wrangler.jsonc"
  echo "$D" >"$OUT/deploydir"
  (cd "$D" && "$W" deploy 2>&1 | tail -n 12 &&
    tok | "$W" secret put M4P_TOKEN 2>&1 | tail -n 2) | log ;;
upload)
  sha256sum "$NET/pack.pack" | cut -d' ' -f1 >"$NET/sha256"
  for f in shallow sha256; do call -X POST --data-binary @"$NET/$f" "$URL/put?key=net/linux/$f"; echo; done | log
  key=net/linux/pack.pack; size=$(stat -c %s "$NET/pack.pack"); part=$((25 << 20)); n=$(((size + part - 1) / part))
  up=$(call -X POST "$URL/mpu/start?key=$key" | jq -r .uploadId); enc=$(jq -rn --arg u "$up" '$u|@uri')
  parts="["
  for i in $(seq 1 "$n"); do
    for try in 1 2 3 4 5; do
      r=$(dd if="$NET/pack.pack" bs=$part skip=$((i - 1)) count=1 status=none |
        call -X POST --data-binary @- "$URL/mpu/part?key=$key&uploadId=$enc&n=$i") && echo "$r" | jq -e .etag >/dev/null && break
      sleep 2
    done
    parts="$parts$([ "$i" -gt 1 ] && echo ,)$r"
  done
  call -X POST --data-binary "$parts]" "$URL/mpu/done?key=$key&uploadId=$enc" | log ;;
load)
  past_stop && { echo "not run: past the stop"; exit 3; }
  for s in $(seq 0 $((K - 1))); do (T=900 call -X POST "$URL/s/$s/load?hint=$HINT&net=linux"; echo " shard $s") & done | log
  wait ;;
check)
  # Every shard's container is up and holds network 1: an empty predict answers 200 with no verdicts.
  ok=0
  for s in $(seq 0 $((K - 1))); do
    r=$(call -o /dev/null -w '%{http_code}' -X POST "$URL/s/$s/predict" \
      -d '{"base":"f338e77383789c0cae23ca3d48adcc5e9e137e3c","head":"f338e77383789c0cae23ca3d48adcc5e9e137e3c","against":[]}')
    echo "shard $s: $r"; [ "$r" = 200 ] && ok=$((ok + 1))
  done | log
  [ "$(grep -c ': 200$' "$OUT/check.log" | tail -n 1)" -ge 1 ] ;;
gate)
  # The lead's first gate: verdicts arriving, and the prefix under $GATE, 10 minutes into the run.
  spend | log
  grep "^progress" "$OUT/run.err" | tail -n 3 | log ;;
run)
  past_stop && { echo "not run: past the stop"; exit 3; }
  urls=(); for s in $(seq 0 $((K - 1))); do urls+=("$URL/s/$s"); done
  (cd "$REPO" && CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$OUT/target} cargo build -q --release --manifest-path tests/am4/predictbed/Cargo.toml)
  PREDICTBED_TOKEN=$(tok) PREDICTBED_RATE=${RATE:-4.17} "${CARGO_TARGET_DIR:-$OUT/target}/release/predictbed" \
    "$WP16/events.json" "$WP16/truth.json" "$OUT/predictbed-m4p.json" "${urls[@]}" 2> >(scrub -u >"$OUT/run.err") | scrub >"$OUT/run.log"
  echo "run exit $?" | log ;;
cost) spend | log ;;
teardown)
  for s in $(seq 0 $((K - 1))); do call -X POST "$URL/s/$s/stop"; echo " shard $s"; done | log
  for k in pack.pack shallow sha256; do call -X POST "$URL/del?key=net/linux/$k"; echo; done | log
  "$W" delete graft-m4p-predict --force 2>&1 | tail -n 3 | log
  "$W" r2 bucket delete graft-m4p-net 2>&1 | tail -n 2 | log
  app=$("$W" containers list --json 2>/dev/null | jq -r '.[] | select(.name | startswith("graft-m4p")) | .id')
  [ -n "$app" ] && "$W" containers delete "$app" 2>&1 | tail -n 2 | log
  spend | log ;;
*) echo "unknown step $STEP"; exit 2 ;;
esac
