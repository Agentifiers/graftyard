#!/usr/bin/env bash
# L0-10 at BM-7, hosted (`tests/m7/results/m7-wp7-l010-plan.md`): m7t.sh's precreated vault pair under graft-m7p, with
# l010.mjs's 10,000 replayed agent commits on the source, resolved before the cutoff and after the restore, and F309's
# SSH clone tried through a second Spectrum app on tcp/2222 of the Pro zone (option (a)). One step per call:
#   bash tests/m7/wp7/m7p.sh <step>
# In order: build, push (then set IMG and SIMG in $L/env.sh), ssh-prep, src, src-install, vault, seed-a, l010-setup,
# l010-push, resolve before, cutoff, seed-b, late, resolve late, s3, plan-wait, src-down, dst, apply, check, spectrum,
# resolve after, spend, down. Every m7t.sh step runs through m7t.sh with P=graft-m7p and SSH_DST=1.
# Stops (the lead's GO): $2.5 on the precreate (m7t.sh), $5 on the prefix while `l010-push` and `resolve before` run
# (the push is stopped and what was pushed is resolved), fewer than 5,000 commits 90 minutes into the push, and $9.5
# on the prefix and the vault account together at every step. l010.mjs exits on any status it does not expect.
set -uo pipefail
root=${M7P_ROOT:-$(cd "$(dirname "$0")/../../.." && pwd)}; cd "$root" || exit 1
export P=graft-m7p SSH_DST=1
L=${L:-$HOME/.cache/m7p}; K=${K:-$HOME/.graft-m7p}; export L K
mkdir -p "$L" "$K"; chmod 700 "$K"
# shellcheck disable=SC1091
[ -f "$L/env.sh" ] && . "$L/env.sh"
export IMG=${IMG:-} SIMG=${SIMG:-}
G=${G:-$root/target/release/graftyard}
HOSTNAME_SSH=ssh-m7p.graftyard.dev; PORT=2222
OUT=$K/src/l010
ts() { awk '{ print strftime("%FT%TZ", systime(), 1), $0; fflush() }'; }
log() { tee -a "$L/$1.log" | ts >>"$L/all.log"; }
mark() { echo "$(date -u +%FT%TZ) MARK $*" | tee -a "$L/marks.log"; }
api() { local p=$1; shift; curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "https://api.cloudflare.com/client/v4/accounts/$CLOUDFLARE_ACCOUNT_ID$p" "$@"; }
zone() { curl -s -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" "https://api.cloudflare.com/client/v4/zones/$CF_ZONE_ID$1"; }
sub() { api /workers/subdomain | python3 -c 'import json,sys; print(json.load(sys.stdin)["result"]["subdomain"])'; }
edge() { echo "https://$P-$1-edge.$(sub).workers.dev"; }
m7t() { bash tests/m7/wp7/m7t.sh "$@"; }
# The row's spend: the prefix on the install account plus the source's last read once it is torn down (the prefix
# read drops deleted scripts), plus the prefix on the vault account. Prints dollars.
# One read, retried up to 5 times when the GraphQL answer is not JSON (a transient API error, which once tripped the
# $9.5 gate falsely at 04:17); 99 only when every try failed.
read_cost() { # $1: install|vault
  local o t
  for t in 1 2 3 4 5; do
    if [ "$1" = vault ]; then
      o=$(CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN PREFIX=$P \
        timeout 100 python3 tests/fanout/acctcost.py "$(cat "$L/start.iso")" 2>&1 | head -1)
    else
      o=$(PREFIX=$P timeout 100 python3 tests/fanout/acctcost.py "$(cat "$L/start.iso")" 2>&1 | head -1)
    fi
    echo "$o" | jq -e .prefix_usd >/dev/null 2>&1 && { echo "$o"; return; }
    echo "$1 read $t failed: ${o:0:200}" | ts >>"$L/spend.log"; sleep 10
  done
  echo '{"prefix_usd": 99}'
}
spend() {
  local i v s
  i=$(read_cost install); v=$(read_cost vault)
  s=$(cat "$L/src-last" 2>/dev/null || echo 0)
  echo "install $i" | ts >>"$L/spend.log"; echo "vault $v" | ts >>"$L/spend.log"
  python3 -c 'import json,sys; print(round(json.loads(sys.argv[1])["prefix_usd"] + json.loads(sys.argv[2])["prefix_usd"] + float(sys.argv[3]), 2))' "$i" "$v" "$s" \
    || echo 99
}
over() { python3 -c 'import sys; sys.exit(0 if float(sys.argv[1]) > float(sys.argv[2]) else 1)' "$1" "$2"; }
rowgate() { local s; s=$(spend); echo "row spend \$$s" | log spend; ! over "$s" 9.5 || { mark "GATE: $P past \$9.5 at $1"; exit 3; }; }
pushed() { python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("pushed", 0))' "$OUT/l010.json" 2>/dev/null || echo 0; }
ssh_cmd() { # $1: key; the client orb's dead source ports held back and the dialer as ProxyCommand (F177)
  # shellcheck disable=SC1091
  . tests/m6/hosted/ssh-ports.sh "$L/ssh-ports.txt" >/dev/null
  echo "ssh -i $1 -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=$L/known -o BatchMode=yes -o ConnectTimeout=30 $SSH_DIAL"
}
spectrum_apps() { zone /spectrum/apps | python3 -c 'import json,sys; print(json.dumps([[a["dns"]["name"], a["protocol"]] for a in json.load(sys.stdin)["result"]]))'; }

step=${1:-}
case "$step" in
build|src|vault|seed-a|cutoff|seed-b|s3|plan-wait|dst|apply|check)
  [ "$step" = build ] || rowgate "$step"
  m7t "$step"
  ;;
push)
  # Both images, then IMG and SIMG pinned by the digests the pushes printed.
  m7t push || exit 1
  for c in gitshard:IMG sshfront:SIMG; do
    d=$(awk -v r="/$P-${c%%:*}]" 'index($0, "The push refers to repository") { on = index($0, r) > 0 }
      on && match($0, /digest: sha256:[0-9a-f]+/) { d = substr($0, RSTART + 8, RLENGTH - 8) } END { print d }' "$L/build.log")
    [ -n "$d" ] || { echo "no digest for ${c%%:*}"; exit 1; }
    sed -i "/^export ${c#*:}=/d" "$L/env.sh" 2>/dev/null
    echo "export ${c#*:}=\"registry.cloudflare.com/\$CLOUDFLARE_ACCOUNT_ID/$P-${c%%:*}@$d\"" >>"$L/env.sh"
  done
  ;;
src-install)
  rowgate "$step"; m7t src-install; rc=$?
  [ $rc = 3 ] && bash "$0" down
  exit $rc
  ;;
ssh-prep)
  # The store holding SSH_HOST_KEY_A and B, and the public host keys graft-m3f's edge serves (R60: read only, never
  # hostkeys.mjs, never a secret write).
  st=${CF_SECRETS_STORE_ID:-$(api /secrets_store/stores | jq -r '.result[0].id')}
  api /workers/scripts/graft-m3f-edge/settings | jq -r '.result.bindings[] | select(.name == "SSH_HOST_KEYS") | .text' >"$K/hostkeys.json"
  jq -e 'length > 0' "$K/hostkeys.json" >/dev/null || { echo "no SSH_HOST_KEYS on graft-m3f-edge"; exit 1; }
  grep -q '^export STORE=' "$L/env.sh" 2>/dev/null || echo "export STORE=$st" >>"$L/env.sh"
  echo "store and host keys ready" | log src
  ;;
l010-setup) rowgate "$step"; node tests/m7/wp7/l010.mjs setup "$(edge src)" "$K/src/bed.token" "$OUT" 2>&1 | log l010 ;;
l010-push)
  rowgate "$step"
  [ -f "$L/push-start" ] || date +%s >"$L/push-start"
  # L010_PAR sessions at once (8). A stop sends SIGTERM, which drains: no new session starts, and the ones in flight
  # push to their end, so every acknowledged commit is expected. At 60 minutes, under 5,000 commits with no admission
  # 429 after at least 5 minutes at 8, the driver is raised to 16 sessions (`$OUT/par`).
  L010_PAR=${L010_PAR:-8} node tests/m7/wp7/l010.mjs push "$(edge src)" "$OUT" 10000 > >(log l010) 2>&1 &
  pid=$!; next=$(( ($(pushed) / 1000 + 1) * 1000 )); ps=$(date +%s)
  while kill -0 $pid 2>/dev/null; do
    sleep 20; n=$(pushed); el=$(( $(date +%s) - $(cat "$L/push-start") ))
    if [ "$n" -ge "$next" ]; then
      s=$(spend); echo "push gate at $n commits: \$$s" | log spend; next=$(( (n / 1000 + 1) * 1000 ))
      over "$s" 5 && { mark "GATE: \$5 at $n commits, push draining"; kill $pid; wait $pid; mark "drained at $(pushed)"; exit 3; }
    fi
    if [ $el -ge 3600 ] && [ $(( $(date +%s) - ps )) -ge 300 ] && [ ! -f "$OUT/par" ] && [ "$n" -lt 5000 ] && [ "$(jq '.admission // 0' "$OUT/l010.json")" = 0 ]; then
      echo 16 >"$OUT/par"; mark "60 minutes: $n commits, no admission 429s, sessions at once raised to 16"
    fi
    if [ $el -ge 5400 ] && [ "$n" -lt 5000 ]; then
      mark "STOP: $n commits after 90 minutes, push draining"; kill $pid; wait $pid; mark "drained at $(pushed)"; exit 4
    fi
  done
  wait $pid; rc=$?; mark "push exit $rc at $(pushed) commits"; exit $rc
  ;;
late) rowgate "$step"; node tests/m7/wp7/l010.mjs late "$(edge src)" "$OUT" 2>&1 | log l010 ;;
resolve)
  label=${2:?before|late|after}; rowgate "resolve $label"
  side=src; [ "$label" = after ] && side=dst
  lim=9.5; [ "$label" = before ] && lim=5
  if [ "$label" = after ]; then export LATE_ABSENT=1; fi
  node tests/m7/wp7/l010.mjs resolve "$(edge $side)" "$OUT" "$label" > >(log l010) 2>&1 &
  pid=$!; t=$(date +%s)
  while kill -0 $pid 2>/dev/null; do
    sleep 20
    if [ $(( $(date +%s) - t )) -ge 300 ]; then
      t=$(date +%s); s=$(spend); echo "resolve $label: \$$s" | log spend
      over "$s" "$lim" && { mark "GATE: \$$lim during resolve $label"; [ "$label" = before ] || { kill $pid; wait $pid; exit 3; }; }
    fi
  done
  wait $pid; rc=$?; mark "resolve $label exit $rc"; exit $rc
  ;;
src-down)
  PREFIX=$P timeout 100 python3 tests/fanout/acctcost.py "$(cat "$L/start.iso")" 2>&1 | head -1 | tee -a "$L/spend.log" |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["prefix_usd"])' >"$L/src-last" || exit 1
  echo "source's last read: \$$(cat "$L/src-last")" | log spend
  m7t src-down
  ;;
spectrum)
  # F309 (a): a Worker-origin app on tcp/2222 for the destination's edge, five minutes to clone through it with
  # m7ra's kept key and to be refused with the key removed after the cutoff; then the app is deleted.
  rowgate "$step"; mark "spectrum try start"
  echo "apps before: $(spectrum_apps)" | log spectrum
  out=$("$G" ssh spectrum --account "$CLOUDFLARE_ACCOUNT_ID" --zone "$CF_ZONE_ID" --hostname "$HOSTNAME_SSH" \
    --edge "$P-dst-edge" --port $PORT 2>&1); rc=$?
  echo "create: rc $rc $out" | log spectrum
  if [ $rc = 0 ]; then
    repo=$(jq -r '.repos.own.full' "$K/src/seed/seed.json")
    keep=$(ssh_cmd "$K/src/seed/keep.key"); late=$(ssh_cmd "$K/src/seed/late.key")
    w=$(mktemp -d); t0=$(date +%s); ok=""
    while [ $(( $(date +%s) - t0 )) -lt 300 ]; do
      rm -rf "$w/c"
      if out=$(GIT_SSH_COMMAND="$keep" GIT_TERMINAL_PROMPT=0 timeout 120 git clone -q "ssh://git@$HOSTNAME_SSH:$PORT/$repo.git" "$w/c" 2>&1); then
        ok=1; break
      fi
      echo "clone (kept key) not yet: $(echo "$out" | tr '\n' ' ' | cut -c1-300)" | log spectrum; sleep 20
    done
    if [ -n "$ok" ]; then
      echo "clone (kept key): ok, head $(git -C "$w/c" rev-parse HEAD), fsck $(git -C "$w/c" fsck --strict -q 2>&1 && echo clean)" | log spectrum
      echo "source's own heads: $(jq -c '.repos.own.heads' "$K/src/seed/seed.json")" | log spectrum
      rm -rf "$w/r"
      out=$(GIT_SSH_COMMAND="$late" GIT_TERMINAL_PROMPT=0 timeout 120 git clone -q "ssh://git@$HOSTNAME_SSH:$PORT/$repo.git" "$w/r" 2>&1)
      echo "clone (removed key): rc $? $(echo "$out" | tr '\n' ' ' | cut -c1-300)" | log spectrum
    else
      echo "clone (kept key): no success in 5 minutes" | log spectrum
    fi
    rm -rf "$w"
  fi
  "$G" ssh spectrum --account "$CLOUDFLARE_ACCOUNT_ID" --zone "$CF_ZONE_ID" --hostname "$HOSTNAME_SSH" \
    --edge "$P-dst-edge" --port $PORT --delete 2>&1 | log spectrum
  echo "apps after: $(spectrum_apps)" | log spectrum
  mark "spectrum try end"
  ;;
spend) echo "row spend \$$(spend) (install prefix + source's last read + vault prefix)" | log spend; tail -2 "$L/spend.log" ;;
down)
  "$G" ssh spectrum --account "$CLOUDFLARE_ACCOUNT_ID" --zone "$CF_ZONE_ID" --hostname "$HOSTNAME_SSH" \
    --edge "$P-dst-edge" --port $PORT --delete 2>&1 | log teardown
  [ -f "$L/src-last" ] || bash "$0" src-down
  m7t down
  echo "spectrum apps left: $(spectrum_apps)" | log teardown
  api "/tokens?per_page=100" | python3 -c 'import json,sys; print("tokens left:", [t["name"] for t in json.load(sys.stdin)["result"] if t["name"].startswith(sys.argv[1])])' "$P" | log teardown
  CLOUDFLARE_ACCOUNT_ID=$CLOUDFLARE_VAULT_ACCOUNT_ID CLOUDFLARE_API_TOKEN=$CLOUDFLARE_VAULT_API_TOKEN api "/tokens?per_page=100" |
    python3 -c 'import json,sys; print("vault tokens left:", [t["name"] for t in json.load(sys.stdin)["result"] if t["name"].startswith(sys.argv[1])])' "$P" | log teardown
  tail -12 "$L/teardown.log"
  ;;
chain)
  # The steps named after it, in order (`resolve:<label>` for a resolve), each into $L/<step>.out; stops at the first
  # that fails. A tripped push gate (3) or wall-clock stop (4) still resolves what was pushed, then stops.
  # Each step runs from a copy of this script taken now, so an edit to it during the run changes no step.
  shift; run=$L/m7p-run-$$.sh; cp "$0" "$run"
  for s in "$@"; do
    mark "chain: $s"; M7P_ROOT=$root bash "$run" ${s/:/ } >"$L/${s/:/-}.out" 2>&1 &
    pid=$!; t=$(date +%s)
    # The row's $9.5 read every 5 minutes inside each step (down excepted).
    while kill -0 $pid 2>/dev/null; do
      sleep 15
      if [ "$s" != down ] && [ $(( $(date +%s) - t )) -ge 300 ]; then
        t=$(date +%s); sp=$(spend); echo "chain $s: row \$$sp" | log spend
        over "$sp" 9.5 && { mark "GATE: \$9.5 during $s"; pkill -TERM -P $pid; kill $pid; wait $pid; echo "exit 3" >>"$L/${s/:/-}.out"; exit 3; }
      fi
    done
    wait $pid; rc=$?; echo "exit $rc" >>"$L/${s/:/-}.out"
    [ $rc = 0 ] && continue
    mark "chain: $s exit $rc"
    if [ "$s" = l010-push ] && { [ $rc = 3 ] || [ $rc = 4 ]; }; then
      M7P_ROOT=$root bash "$run" resolve before >"$L/resolve-before.out" 2>&1; echo "exit $?" >>"$L/resolve-before.out"
    fi
    exit $rc
  done
  mark "chain: done"; exit 0
  ;;
*) echo "usage: m7p.sh build|push|ssh-prep|src|src-install|vault|seed-a|l010-setup|l010-push|resolve <label>|cutoff|seed-b|late|s3|plan-wait|src-down|dst|apply|check|spectrum|spend|down"; exit 1 ;;
esac
