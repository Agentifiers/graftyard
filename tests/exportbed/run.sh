#!/usr/bin/env bash
# The change feed end to end in local workerd, on the site script's own build (workers/site, test-faults): one script
# runs as three scripts, one per site, bound to each other's classes as deploy.mjs binds them, with a local EXPORT
# bucket on site 0, local PRSYNC queues and GRAFTYARD_EXPORT=1. `driver.mjs` joins one
# test-register group and commits a put; then the leader's report (`Host::report_commit` to the registry object
# `export`), the cron's round claim (`export_feed::kick`, through wrangler's /__scheduled) and the round's object in
# the bucket are each checked. A second group commits, then every member resets and it never elects again: the round
# must carry it by its probe (the sweep, `decisions/DECISIONS.md`, `export-host`), as m3fx49b's `release` was not. Exits 1 unless the round wrote one `export/` object and the state, a queued round followed
# it, and workerd logged no feed error or undecodable queue message. m3fx49's reports all failed on SQL no native test ran (`commit` as
# a column), and m3fx49b's queued next round arrived as `{}`; this is the binding-level check of that path, including
# the queued round that follows the cron's. Last, the test-faults feed hold: held, a commit reaches no object; released,
# the next round carries it. Needs worker-build and tests/m0's wrangler. Run from the
# repository root.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
P=${P:-8794}; W=${WRANGLER:-$root/tests/m0/node_modules/.bin/wrangler}
[ -x "$W" ] || { echo "no wrangler at $W (npm ci in tests/m0, or WRANGLER=)"; exit 1; }
B=$(mktemp -d); cp "$here/driver.mjs" "$B/"
(cd "$root/workers/site" && worker-build --release --out-dir "$B/out" --features test-faults) >"$B/build.log" 2>&1 \
  || { tail -20 "$B/build.log"; exit 1; }
python3 - "$B" "$root" <<'PY'
import json, sys
b, root = sys.argv[1], sys.argv[2]
sites = json.load(open(f"{root}/tests/m3/finish/sites4.json"))[:3]
for s in sites:
    s["script"] = f"exportbed-{s['id']}"
classes = [("MEMBER", "Member"), ("REGISTRY", "Registry"), ("SHARD", "GitShard"), ("HOOKSEQ", "HookSequencer"),
           ("SEARCH", "SearchShard"), ("INBOX", "Inbox"), ("LOGRELAY", "LogRelay"), ("BROKER", "RunnerBroker")]
# One script per site, as deploy.mjs builds them: each binds its own classes and the other sites' by `script_name`.
# Site 0 is the feed site: the EXPORT bucket and the driver's routes. wrangler dev runs the first config's script as
# the one it serves, and the others beside it.
for s in sites:
    me = s["id"]
    json.dump({
        "name": s["script"], "main": f"{b}/driver.mjs", "compatibility_date": "2026-10-01",
        "vars": {"SITE_ID": str(me), "GRAFTYARD_SITES": json.dumps(sites), "GRAFTYARD_EXPORT": "1"},
        "durable_objects": {"bindings": [
            {"name": f"{n}_{t['id']}", "class_name": c, **({} if t["id"] == me else {"script_name": t["script"]})}
            for n, c in classes for t in sites]},
        "r2_buckets": [{"binding": f"BUCKET_{t['id']}", "bucket_name": f"exportbed-{t['id']}"} for t in sites]
                      + ([{"binding": "EXPORT", "bucket_name": "exportbed-export"}] if me == 0 else []),
        "queues": {"producers": [{"binding": "PRSYNC", "queue": f"exportbed-q{me}"}],
                   "consumers": [{"queue": f"exportbed-q{me}", "max_batch_size": 10, "max_batch_timeout": 0}]},
        "triggers": {"crons": ["*/15 * * * *"]},
        "migrations": [{"tag": "v1", "new_sqlite_classes": [c for _, c in classes]}],
    }, open(f"{b}/wrangler{me}.json", "w"))
PY
setsid "$W" dev --port $P -c "$B/wrangler0.json" -c "$B/wrangler1.json" -c "$B/wrangler2.json" --test-scheduled --persist-to "$B/state" >"$B/dev.log" 2>&1 & DEV=$!
trap 's=$?; kill -- -$DEV 2>/dev/null; wait $DEV 2>/dev/null; rm -rf "$B"; exit $s' EXIT
for _ in $(seq 120); do grep -q "Ready on" "$B/dev.log" && break; sleep 1; done
u() { curl -s -m 60 "http://127.0.0.1:$P$1"; }
ok=1
d=$(u "/drive?chain=repo:900001"); echo "drive: $d"
grep -q '"role":"leader"' <<<"$d" && grep -q '"put":200' <<<"$d" || { echo "FAIL: no leader or the put failed"; ok=0; }
# A second group whose leader never reports: it commits, then its leader (site 0, which `/drive` campaigns) is retired
# and the two followers reset, at once, before the leader's alarm (DRAIN_CHECK_MS, 2 s) could report, and nothing
# calls it again, so it never elects. Retiring the leader, not resetting it, holds whether or not a restored leader
# resumes its term (F173's boot resume did; `no-boot-resume` removed it). `repo:900099` is in `MemberRegistry` shard 0, the sweep's
# first slot (site 0's), so the first round probes it (`export::sweep_slots`).
d2=$(u "/drive?chain=repo:900099"); a2=$(u "/abort?chain=repo:900099&retire=0"); echo "drive idle: $d2 abort: $a2"
grep -q '"put":200' <<<"$d2" || { echo "FAIL: the idle group's put failed"; ok=0; }
# The leader reports from its alarm, beside its tick: give it a few ticks.
sleep 5
u "/__scheduled?cron=*/15+*+*+*+*" >/dev/null; sleep 5
objs=$(u "/objects?prefix=export/"); state=$(u "/objects?prefix=export-state")
roles=$(u "/roles?chain=repo:900099"); batches=$(u "/batches")
echo "objects: $objs"; echo "state: $state"; echo "idle roles: $roles"; echo "batches: $batches"
python3 - "$objs" "$roles" "$batches" <<'PY' || ok=0
import json, sys
o = [x for x in json.loads(sys.argv[1]) if x["key"].startswith("export/")]
roles, batches = json.loads(sys.argv[2]), json.loads(sys.argv[3])
print(f"export objects: {len(o)}")
ok = len(o) == 1 and o[0]["size"] > 0
# The idle group stayed leaderless, and the round carried it anyway, each entry once, to its highest member commit.
if any(r["role"] == "leader" for r in roles):
    print("FAIL: repo:900099 elected a leader, so the control does not hold"); ok = False
top = max(r["commit"] or 0 for r in roles)
got = [(e[1], e[2]) for b in batches for e in b["entries"] if e[0] == "repo:900099"]
print(f"repo:900099 commit {top}, carried {got}")
# Carried through its exportable commit (`report-guard`): the followers' commit less a trailing noop (the term's first
# entry, committed before the put reached them), so at least entry 1 and at most the commit.
n = got[0][1] if len(got) == 1 and got[0][0] == 1 else 0
if not 1 <= n <= top:
    print("FAIL: the leaderless chain is not in the feed exactly once, 1..commit"); ok = False
sys.exit(0 if ok else 1)
PY
# The round probed: `Release` and `Ids` have no group here, so only the sweep slot's chains answer.
grep -qE "export feed .*probed=[1-9]" "$B/dev.log" || { echo "FAIL: the round probed no chain"; ok=0; }
[ "$state" != "[]" ] || { echo "FAIL: no feed state written"; ok=0; }
# The round sends the next one as a queue message delayed FEED_EVERY_MS (10 s); with no new commit it logs `idle`.
# m3fx49b's message arrived as `{}` and the consumer read it as a PrSync batch, so no round followed the cron's.
# Each queued round is due FEED_EVERY_MS after the last one's claim (`export::next_round_delay_s`, R37), so idle rounds,
# which take well under a second here, start about 10 s apart: timed as their log lines appear.
end=$(( $(date +%s) + 35 )); seen=0; times=()
while [ "$(date +%s)" -lt "$end" ]; do
  n=$(grep -c "export feed idle" "$B/dev.log")
  while [ "$n" -gt "$seen" ]; do seen=$((seen + 1)); times+=("$(date +%s.%N)"); done
  sleep 0.2
done
[ "$seen" -ge 1 ] || { echo "FAIL: no queued round followed the cron's"; ok=0; }
if [ "$seen" -ge 2 ]; then
  gaps=$(python3 -c "import sys; t=[float(x) for x in sys.argv[1:]]; print(' '.join(f'{b-a:.1f}' for a,b in zip(t,t[1:])))" "${times[@]}")
  echo "idle rounds $seen, gaps s: $gaps"
  python3 -c "import sys; sys.exit(0 if all(9.0 <= float(g) <= 12.5 for g in sys.argv[1:]) else 1)" $gaps \
    || { echo "FAIL: queued rounds are not FEED_EVERY_MS apart"; ok=0; }
else
  echo "FAIL: fewer than two queued rounds in 35 s"; ok=0
fi
# The test-faults feed hold (`lifeboat-turns`): held, a new commit reaches no object while queued rounds and a cron
# kick come and go; released, the next round carries it.
h=$(u "/hold?hold=1"); echo "hold: $h"
grep -q '"held":true' <<<"$h" || { echo "FAIL: the hold did not take"; ok=0; }
before=$(u "/objects?prefix=export/" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))')
d3=$(u "/drive?chain=repo:900002"); echo "drive held: $d3"
sleep 5; u "/__scheduled?cron=*/15+*+*+*+*" >/dev/null; sleep 14
held=$(u "/objects?prefix=export/" | python3 -c 'import json,sys; print(len(json.load(sys.stdin)))')
[ "$held" = "$before" ] && echo "ok    held: $held objects, none new" || { echo "FAIL: a held feed wrote $((held - before)) objects"; ok=0; }
u "/hold?hold=0" >/dev/null; u "/__scheduled?cron=*/15+*+*+*+*" >/dev/null; sleep 5
got=$(u "/batches" | python3 -c 'import json,sys; print(sum(1 for b in json.load(sys.stdin) for e in b["entries"] if e[0] == "repo:900002"))')
[ "$got" -ge 1 ] && echo "ok    released: repo:900002 carried" || { echo "FAIL: the released feed did not carry repo:900002"; ok=0; }
# `feed-retired` (a): a chain whose leader reported, then every member retired before a round read its tail, as a
# purge before this fix left them. Its report is planned and no source answers; the round proves it retired and drops
# the report, logging the entries never exported. A live chain committed beside it is carried and keeps its report.
u "/hold?hold=1" >/dev/null
r1=$(u "/drive?chain=repo:900003"); sleep 5
r2=$(u "/drive?chain=repo:900004"); sleep 5
echo "retired-to-be: $r1 live: $r2"
rp=$(u "/reports"); echo "reports held: $rp"
grep -q '"repo:900003"' <<<"$rp" || { echo "FAIL: repo:900003's leader never reported, so the control does not hold"; ok=0; }
ret=$(u "/retire?chain=repo:900003"); echo "retire repo:900003: $ret"
u "/hold?hold=0" >/dev/null; u "/__scheduled?cron=*/15+*+*+*+*" >/dev/null; sleep 25
rp=$(u "/reports"); echo "reports after: $rp"
grep -q '"repo:900003"' <<<"$rp" && { echo "FAIL: the retired chain's report is still held"; ok=0; } || echo "ok    retired: repo:900003's report dropped"
grep -q '"repo:900004"' <<<"$rp" && echo "ok    live: repo:900004's report kept" || { echo "FAIL: the live chain's report was dropped"; ok=0; }
grep -q "repo:900003 retired with entries .* never exported" "$B/dev.log" && echo "ok    the unexported tail is logged" \
  || { echo "FAIL: no unexported-entries line for repo:900003"; ok=0; }
got4=$(u "/batches" | python3 -c 'import json,sys; print(sum(1 for b in json.load(sys.stdin) for e in b["entries"] if e[0] == "repo:900004"))')
[ "$got4" -ge 1 ] && echo "ok    live: repo:900004 carried" || { echo "FAIL: the live chain was not carried"; ok=0; }
# `report-guard` (`decisions/DECISIONS.md`). (1) The report answer names `held` beside `newer`. (2) A lost report is
# carried with no probe: repo:900104 commits and its report is acked; with reports refused and rounds held (`hold=2`) it
# commits again, its leader's report fails, and every member resets before reports are taken again. Every member
# restores a follower and nothing calls the chain, so no leader is elected (`no-boot-resume`); the member that owes the
# report keeps its stored row and alarm, knows no leader, and reports its own commit after its backoff, and the next
# round carries the chain to that commit. The checks judge the member that reported or owes, whatever its role.
# `repo:900104` is in `MemberRegistry` shard 62, which no sweep slot reaches in this bed's few minutes, so no probe can
# carry it; before the guard the reset member's one post-reset report was refused and nothing re-armed.
r=$(u "/report?chain=repo:900001&commit=1"); echo "report answer: $r"
python3 -c 'import json,sys; a=json.loads(sys.argv[1]); sys.exit(0 if a.get("newer") is False and a.get("held", 0) >= 3 else 1)' "$r" \
  && echo "ok    the answer names held, the higher index the object holds" \
  || { echo "FAIL: the report answer does not name held at or above 3"; ok=0; }
d4=$(u "/drive?chain=repo:900104"); sleep 5
r4=$(u "/roles?chain=repo:900104"); echo "lost-report first: $d4 roles: $r4"
u "/hold?hold=2" >/dev/null
d5=$(u "/drive?chain=repo:900104"); sleep 12
r5=$(u "/roles?chain=repo:900104"); echo "lost-report second: $d5 roles: $r5"
# Reports stay refused across the reset until the owed member's first try after it (armed at restore,
# `arm_owed_report`, REPORT_EVERY_MS later) has failed too: from then on only the guard's re-arm after a failed try can
# deliver the report. Its report count restarts at the reset, so a count of 1 or more is that try.
a5=$(u "/abort?chain=repo:900104")
for _ in $(seq 12); do
  sleep 5
  r6=$(u "/roles?chain=repo:900104")
  python3 -c 'import json,sys; sys.exit(0 if any(r["acked"] is not None and (r["reports"] or 0) >= 1 for r in json.loads(sys.argv[1])) else 1)' "$r6" && break
done
sleep 1; r6=$(u "/roles?chain=repo:900104"); echo "lost-report after reset: $a5 roles: $r6"
python3 - "$r4" "$r5" "$r6" <<'PY' || ok=0
import json, sys
r4, r5, r6 = (json.loads(a) for a in sys.argv[1:])
# The member that reported: only a reporter stores an `export_acked` row, and the row survives a reset. Exactly one.
def owner(rs, when):
    o = [r for r in rs if r["acked"] is not None]
    if len(o) != 1:
        print(f"FAIL: {len(o)} members of repo:900104 hold an ack {when}, want the one that reported")
    return o[0] if len(o) == 1 else None
ok = True
l4, l5, l6 = owner(r4, "after the first report"), owner(r5, "after the refused one"), owner(r6, "after the reset")
if not (l4 and l4["acked"] == l4["exportable"]):
    print("FAIL: the first report was not acked at its member's exportable commit"); ok = False
# The second report (due FEED_EVERY_MS after the first) was sent and refused: two tries, the ack unmoved, armed.
elif not (l5 and l5["site"] == l4["site"] and l5["exportable"] > l4["exportable"] and l5["acked"] == l4["acked"]
          and l5["reports"] >= 2 and l5["armedAt"]):
    print("FAIL: the refused report left no armed, owed member"); ok = False
# Restored as a follower with no leader elected, it tried again and was refused again: its row is still the old ack,
# and its alarm is armed for the next try.
elif not (l6 and l6["site"] == l4["site"] and l6["acked"] == l4["acked"] and l6["exportable"] >= l5["exportable"]
          and (l6["reports"] or 0) >= 1 and l6["armedAt"]):
    print("FAIL: after the reset the member owing the report did not try, or is not armed after its refused try"); ok = False
print(f"ok    a refused report leaves its member owed and armed across a reset (site {l6['site']}, now {l6['role']})" if ok else "", end="")
sys.exit(0 if ok else 1)
PY
echo
# Reports are taken again. Nothing calls repo:900104: only its alarm, re-armed after the refused try and backing off
# from REPORT_EVERY_MS, can report the refused commit. Wait for its ack (each try is up to REPORT_BACKOFF_MAX_MS apart; the bed's few tries are
# 10, 20 and 40 s), then kick a round, which plans the chain from that report alone.
lost=$(python3 -c 'import json,sys; print(max(r["exportable"] for r in json.loads(sys.argv[1]) if r["acked"] is not None))' "$r5")
u "/hold?hold=0" >/dev/null; acked=0
for _ in $(seq 30); do
  sleep 5
  r7=$(u "/roles?chain=repo:900104")
  acked=$(python3 -c 'import json,sys; print(max(r["acked"] or 0 for r in json.loads(sys.argv[1])))' "$r7")
  [ "$acked" -ge "$lost" ] && break
done
echo "lost-report after release: $r7"
u "/__scheduled?cron=*/15+*+*+*+*" >/dev/null; got4=0
for _ in $(seq 6); do
  sleep 5
  got4=$(u "/batches" | python3 -c 'import json,sys; print(max([c[1] for b in json.load(sys.stdin) for c in b["chains"] if c[0] == "repo:900104"] or [0]))')
  [ "$got4" -ge "$lost" ] && break
done
[ "$acked" -ge "$lost" ] && [ "$got4" -ge "$lost" ] && echo "ok    lost report: acked $acked, repo:900104 carried to $got4 >= $lost with no probe" \
  || { echo "FAIL: the refused report of $lost was not re-sent and carried (acked $acked, carried $got4)"; ok=0; }
# (3) An idle, caught-up chain arms nothing: repo:900001 has not been called for minutes, the member that reported it
# (whatever its role now) is acked at its exportable commit, and no member of it holds an armed alarm. (4) graft-m3f d2's loop: a new leader of that idle chain appends a noop,
# which commits and moves nothing the feed exports, so the chain sends no report and arms nothing for it, and no round
# plans it (`export::exportable`). The new leader's own Raft alarm stays armed while it is within DRAIN_IDLE_MS of the
# campaign, so the check waits that out (60 s) before reading `armedAt`.
ro=$(u "/roles?chain=repo:900001"); echo "idle roles: $ro"
python3 - "$ro" <<'PY' || ok=0
import json, sys
roles = json.loads(sys.argv[1])
acked = [r for r in roles if r["acked"] is not None]
ok = bool(acked) and all(r["acked"] == r["exportable"] for r in acked) and all(not r["armedAt"] for r in roles)
print("ok    idle chain: acked at its exportable commit, no alarm armed" if ok else "FAIL: the idle chain is not acked, or arms an alarm")
sys.exit(0 if ok else 1)
PY
# `/stats` and `/stats?summary=1` carry `/status`'s export fields: on repo:900104's owed member before its reset, whose
# acked (3), exportable (4), reports (2) and alarm all differ, and on the idle chain. The driver reads the three routes
# back to back; armedAt only moves when an alarm runs, so it is compared as armed or not.
python3 - "$r5" "$ro" <<'PY' || ok=0
import json, sys
rows = [r for a in sys.argv[1:] for r in json.loads(a)]
want = lambda r: {"exportAcked": r["acked"], "exportable": r["exportable"], "exportReports": r["reports"], "armed": bool(r["armedAt"])}
got = lambda x: x and {**{k: x[k] for k in ("exportAcked", "exportable", "exportReports")}, "armed": bool(x["armedAt"])}
bad = [(r["site"], k) for r in rows for k in ("stats", "summary") if got(r[k]) != want(r)]
ok = not bad and any(r["reports"] and r["armedAt"] for r in rows)
print("ok    /stats and /stats?summary=1 carry /status's export fields" if ok else f"FAIL: /stats export differs from /status at {bad}")
sys.exit(0 if ok else 1)
PY
before1=$(u "/batches" | python3 -c 'import json,sys; print(sum(1 for b in json.load(sys.stdin) for c in b["chains"] if c[0] == "repo:900001"))')
c1=$(u "/campaign?chain=repo:900001&site=1"); echo "campaign site 1: $c1"
sleep 12; u "/__scheduled?cron=*/15+*+*+*+*" >/dev/null; sleep 60
rn=$(u "/roles?chain=repo:900001"); echo "idle roles after a noop term: $rn"
after1=$(u "/batches" | python3 -c 'import json,sys; print(sum(1 for b in json.load(sys.stdin) for c in b["chains"] if c[0] == "repo:900001"))')
python3 - "$ro" "$rn" "$before1" "$after1" <<'PY' || ok=0
import json, sys
ro, rn = json.loads(sys.argv[1]), json.loads(sys.argv[2])
before, after = int(sys.argv[3]), int(sys.argv[4])
# The chain's furthest member before and after, whatever its role: with no leader before the campaign, the old commit
# is the highest any member holds.
top = lambda rs: max(rs, key=lambda r: (r["commit"] or 0, r["role"] == "leader"))
old, new = top(ro), top(rn)
sent = {r["site"]: r["reports"] or 0 for r in ro}
ok = True
# The control: the campaign raised the term at least once (whoever leads now), so the chain committed noops alone.
if not ((new["commit"] or 0) > (old["commit"] or 0) and new["exportable"] == old["exportable"]):
    print("FAIL: no new term committed noops alone, so the control does not hold"); ok = False
elif any((r["reports"] or 0) > sent.get(r["site"], 0) for r in rn):
    print("FAIL: the noop term sent export reports"); ok = False
elif any(r["armedAt"] for r in rn):
    print("FAIL: a member of the idle chain is armed after a noop term"); ok = False
elif after != before:
    print("FAIL: a round planned the noop-only chain"); ok = False
print("ok    noop term: no report, no alarm, no round" if ok else "", end="")
sys.exit(0 if ok else 1)
PY
echo
grep -E "export (feed|report)|does not decode" "$B/dev.log" | sed 's/^/log: /' | head -8
if grep -qE "export report .*Error|round claim failed|export feed round failed|does not decode|report was not dropped" "$B/dev.log"; then
  echo "FAIL: the feed logged an error"; ok=0
fi
n=$(grep -c 'out of bounds\|RuntimeError' "$B/dev.log"); echo "wasm traps: $n"; [ "$n" = 0 ] || ok=0
[ $ok = 1 ] && echo PASS || { echo FAIL; exit 1; }
