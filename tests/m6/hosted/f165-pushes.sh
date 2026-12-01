#!/usr/bin/env bash
# F165's hosted cell on graft-m6a (the orchestrator's ruling, 2026-12-01): real `git push`es to bm6's main through the
# edge, one every E seconds for S seconds, each answer and tip to <raw>/pushes.jsonl, as `bm6.sh pushes` does for
# BM-6's span. The PAT reaches git only through a credential helper.
#   bash tests/m6/hosted/f165-pushes.sh <raw folder> <seconds> [every_s]
set -uo pipefail
R=${1:?raw folder}; S=${2:?seconds}; E=${3:-20}
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
source "$ROOT/tests/m6/hosted/bf50.sh" >/dev/null 2>&1
PAT=$W/bf50/bm6.probe.pat
gitc() { git -c credential.helper= -c "credential.helper=!f() { echo username=x; echo password=\$(cat $1); }; f" \
  -c user.name=bm6 -c user.email=bm6@graftyard.test "${@:2}"; }
url="$EDGE/$(jq -r .full_name "$ROOT/tests/m6/raw/m6a/bm6/probe-seed.json").git"
wt=$(mktemp -d); trap 'rm -rf "$wt"' EXIT
end=$(($(date +%s) + S)); n=0
gitc "$PAT" clone -q "$url" "$wt/bm6" || { echo "clone failed"; exit 1; }
while [ "$(date +%s)" -lt "$end" ]; do
  n=$((n + 1)); f="f165-$(date -u +%H%M%S)-$n.bin"; bytes=$(( n % 3 == 0 ? 3 << 20 : 4000 ))
  head -c $bytes /dev/urandom >"$wt/bm6/$f"; git -C "$wt/bm6" add "$f"; gitc "$PAT" -C "$wt/bm6" commit -q -m "f165 $f"
  t0=$(date +%s%3N)
  if gitc "$PAT" -C "$wt/bm6" push -q origin HEAD:refs/heads/main 2>"$wt/err"; then ok=true; else ok=false
    gitc "$PAT" -C "$wt/bm6" fetch -q origin main 2>/dev/null && git -C "$wt/bm6" reset -q --hard origin/main; fi
  jq -nc --argjson n $n --argjson b $bytes --argjson ok $ok --argjson ms $(($(date +%s%3N) - t0)) \
    --arg tip "$(git -C "$wt/bm6" rev-parse HEAD)" --arg err "$(head -c 200 "$wt/err")" \
    '{at: (now | todate), n: $n, bytes: $b, ok: $ok, ms: $ms, tip: $tip, err: $err}' | scrub | tee -a "$R/pushes.jsonl"
  sleep "$E"
done
