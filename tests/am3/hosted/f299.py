#!/usr/bin/env python3
"""F299's reader for a fork row (`tests/am3/hosted/fork-row.sh <tag> alarms`): every pointer read the box took as
`Pointer::Unread` (the front answered past POINTER_READ_MS, 2 s, or not 200) and whether the box's next alarm came
within POINTER_TTL (5 s) of that read's end, as `graftyard_git::taskbox::next_alarm` arms it since F299's fix.

The read is paired with the next alarm that **starts** after the read's end, within POINTER_TTL plus 1 s of dispatch
slack, or as the read's alarm ends when that alarm ran past the read's end plus POINTER_TTL. It is not paired by an
alarm that holds the read: the front's invocation and the box's alarm are stamped by two scripts, and fh7's slow reads
ended up to 2.2 s after the alarm that made them (fh6's started 23 ms before its alarm), so "the alarm that holds the
read's end" matched no alarm for two of fh7's three reads (the lead's ruling, 2026-12-04).

A read is excluded, not judged, when no alarm can follow it by design: it came in the task's last alarm (one that
sends the final `PATCH completed|failed|cancelled|timed_out`; a finished box arms none, fh6), or in an alarm that ended
on an error (`graft-controller: alarm: <error>`), whose host arms a `HEARTBEAT` on the error path and never reaches
`next_alarm` (fh7's first read). The read's alarm is the last alarm that started before the read's end.

    python3 tests/am3/hosted/f299.py tests/am3/raw/fork-fh7/f299-events.json

The events file is what `fork-row.sh <tag> alarms` saves from Workers Logs: `alarms` as [start, end] ms, `reads` as
[end, wall ms, status], `finals` and `errors` as the ms of those controller lines.
"""
import json
import sys

POINTER_READ_MS, POINTER_TTL_MS, SLACK_MS = 2000, 5000, 1000


def judge(alarms, reads, finals=(), errors=()):
    """Each Unread read's verdict, and a summary. `alarms` are (start, end) ms; `reads` (end, wall, status)."""
    alarms = sorted(alarms)
    out, n = [], {"PASS": 0, "FAIL": 0, "excluded": 0}
    for end, wall, status in reads:
        if status == 200 and (wall or 0) <= POINTER_READ_MS:
            continue
        own = next((a for a in reversed(alarms) if a[0] <= end), None)
        row = {"unread_end": end, "wall_ms": wall, "status": status, "alarm": own}
        last = own and any(own[0] <= f <= own[1] for f in finals)
        failed = own and any(own[0] <= e <= own[1] for e in errors)
        if last or failed:
            row["f299"] = "excluded: " + ("the task's last alarm, which arms none" if last else
                                          "its alarm ended on an error, which arms a HEARTBEAT")
            n["excluded"] += 1
            out.append(row)
            continue
        due = max(end + POINTER_TTL_MS, own[1] if own else end) + SLACK_MS
        nxt = next((a[0] for a in alarms if a[0] > end), None)
        row["next_alarm_after_read_ms"] = None if nxt is None else nxt - end
        row["f299"] = "PASS" if nxt is not None and nxt <= due else "FAIL"
        n[row["f299"]] += 1
        out.append(row)
    gaps = [c - b for (_, b), (c, _) in zip(alarms, alarms[1:])]
    summary = {"alarms": len(alarms), "pointer_reads": len(reads), "unread": len(out), **n,
               "gaps_le_6s": sum(g <= 6000 for g in gaps), "gaps_29_32s": sum(29000 <= g <= 32000 for g in gaps),
               "gaps_other": sorted(g for g in gaps if not (g <= 6000 or 29000 <= g <= 32000))[:20],
               "max_wall_ms": max((r[1] or 0 for r in reads), default=None)}
    return out, summary


def main():
    d = json.load(open(sys.argv[1]))
    rows, summary = judge(d["alarms"], d["reads"], d.get("finals", ()), d.get("errors", ()))
    for r in rows:
        print(json.dumps(r))
    print(json.dumps({**summary, "full_windows": d.get("full_windows", 0)}))
    sys.exit(1 if summary["FAIL"] else 0)


if __name__ == "__main__":
    main()
