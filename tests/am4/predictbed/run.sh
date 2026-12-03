#!/usr/bin/env bash
# AM4-WP1's predictor bed (`tests/am4/predictbed/src/main.rs`): LM-4's rerun of L0-05 and L0-06 on the product's own
# predictor, `crates/git/src/predict.rs` choosing the pairs and `containers/git/server`'s `/predict` running them, on
# M0-WP16's linux replay at A1's 4.17 pushes/s. Local only, $0: K shard servers on this machine, each with network 1
# holding linux from v6.16 (any shallow boundary older than v7.0-rc4 works).
#
#   LINUX=<bare linux clone> bash tests/am4/predictbed/run.sh            # K=2 shard servers at A1's rate
#   LINUX=... K=1 RATE=2.085 bash tests/am4/predictbed/run.sh             # one 4-vCPU shard at A1's rate over k = 2
#
# Builds the replay (`tests/m0/wp16/topics.py`, `replay.py`) and the oracle (`truth.py`) into $OUT unless they are there,
# starts the servers with GRAFT_DATA under $OUT, copies the clone's packs into each server's network, and runs the bed.
# The bed's JSON lands in $OUT/predictbed-k$K.json. Needs git, go, python3, cargo.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../../.." && pwd)
: "${LINUX:?a bare clone of torvalds/linux reaching back past v7.0-rc4}"
K=${K:-2}; OUT=${OUT:-$(mktemp -d)}; P=${P:-18100}
V71=8cd9520d35a6c38db6567e97dd93b1f11f185dc6 V73=c03c1a14507dfaf8b856c2608f9ac216021fc222
mkdir -p "$OUT"
if [ ! -f "$OUT/events.json" ]; then
  git -C "$LINUX" log --merges --format='%H %ct' $V71..$V73 > "$OUT/merges.txt"
  python3 "$root/tests/m0/wp16/topics.py" --repo "$LINUX" --from $V71 --to $V73 --out "$OUT/topics.json"
  python3 "$root/tests/m0/wp16/replay.py" --repo "$LINUX" --topics "$OUT/topics.json" --merges "$OUT/merges.txt" \
    --from 2026-07-01 --to 2026-08-16 --out "$OUT/events.json"
fi
[ -f "$OUT/truth.json" ] || python3 "$here/truth.py" --repo "$LINUX" --events "$OUT/events.json" --out "$OUT/truth.json"
(cd "$root/containers/git/server" && go build -o "$OUT/shard-server" .)
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$OUT/target} cargo build -q --release --manifest-path "$here/Cargo.toml"
bed=${CARGO_TARGET_DIR:-$OUT/target}/release/predictbed
pids=(); urls=()
trap 'kill "${pids[@]}" 2>/dev/null || true' EXIT
for s in $(seq 0 $((K - 1))); do
  d="$OUT/shard$s"; port=$((P + s))
  mkdir -p "$d"
  GRAFT_DATA="$d" GRAFT_LISTEN="127.0.0.1:$port" "$OUT/shard-server" >"$d.log" 2>&1 & pids+=($!)
  until curl -s "http://127.0.0.1:$port/health" >/dev/null; do sleep 0.2; done
  curl -s -X POST "http://127.0.0.1:$port/init?net=1" >/dev/null
  # The network's objects: the clone's packs and its shallow boundary, as a shard's catch-up would leave them.
  rp="$d/1.git"
  cp -l "$LINUX"/objects/pack/*.pack "$LINUX"/objects/pack/*.idx "$rp/objects/pack/" 2>/dev/null \
    || cp "$LINUX"/objects/pack/*.pack "$LINUX"/objects/pack/*.idx "$rp/objects/pack/"
  cp "$LINUX/shallow" "$rp/shallow"
  urls+=("http://127.0.0.1:$port")
done
PREDICTBED_PIDS=$(IFS=,; echo "${pids[*]}") PREDICTBED_RATE=${RATE:-4.17} "$bed" "$OUT/events.json" "$OUT/truth.json" "$OUT/predictbed-k$K.json" "${urls[@]}"
