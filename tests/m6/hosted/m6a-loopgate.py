#!/usr/bin/env python3
"""m6a-loopgate.py: graft-m6a's loop gate after a site day, the m3f gate's checks (the Edge thread's
`m3f-loopgate.py`, the lead's rulings of 2026-12-01) with m6a's thresholds, read only from the GraphQL analytics API.

  m6a-loopgate.py gate FROM_ISO [TO_ISO]   FROM is the first whole minute after the last site rolls; TO defaults to
                                           FROM + 15 min. Prints one JSON line; `holds` is true only when every check
                                           passes and `done` (no run still open at the window's end).
  m6a-loopgate.py replay FROM_ISO TO_ISO   the same checks over a baseline with no site day in it: every minute's
                                           reading against the lines, and every run, so a false trip shows.

Per minute, from `durableObjectsInvocationsAdaptiveGroups` on graft-m6a's site and spare scripts:
  1. requests: every Durable Object request, all classes, summed; under CEILING in every minute;
  2. alarms: site a's `Member` alarm invocations (dimension `type` = alarm); at most ALARM_LINE in every minute;
  3. runs end: every run of minutes over RUN_HIGH drops under RUN_LOW within RUN_END_MIN of its first minute ("a loop
     never ends; the sweep does"). A run still open at the window's end leaves `done` false: read again later.
The m3f gate's fourth check (two named objects that looped there stay quiet) has no m6a counterpart.
"""
import json, os, sys, urllib.request
from datetime import datetime, timedelta, timezone

CEILING = int(os.environ.get("CEILING", 4000))
ALARM_LINE = int(os.environ.get("ALARM_LINE", -1))
RUN_HIGH, RUN_LOW, RUN_END_MIN = int(os.environ.get("RUN_HIGH", 2000)), int(os.environ.get("RUN_LOW", 1000)), 20
SCRIPTS = ("graft-m6a-site-", "graft-m6a-spare-")

acct, tok = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
Q = """query($a: String!, $s: Time!, $e: Time!) { viewer { accounts(filter: {accountTag: $a}) {
  d: durableObjectsInvocationsAdaptiveGroups(limit: 10000, filter: {datetime_geq: $s, datetime_lt: $e}) {
    sum { requests } dimensions { scriptName namespaceId type datetimeMinute } } } } }"""


def iso(t):
    return t.strftime("%Y-%m-%dT%H:%M:00Z")


def at(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def member_ns():
    r = urllib.request.Request(
        f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/durable_objects/namespaces?per_page=1000",
        headers={"authorization": f"Bearer {tok}"})
    v = json.load(urllib.request.urlopen(r, timeout=60))
    return {n["id"] for n in v["result"] if n.get("script") == "graft-m6a-site-a" and n.get("class") == "Member"}


def minutes(a, b):
    """{minute: [requests, site-a Member alarms]} over [a, b), one hour a query (a query's 10,000-group limit)."""
    ns, out, t = member_ns(), {}, a
    while t < b:
        u = min(b, t + timedelta(hours=1))
        r = urllib.request.Request("https://api.cloudflare.com/client/v4/graphql",
            data=json.dumps({"query": Q, "variables": {"a": acct, "s": iso(t), "e": iso(u)}}).encode(),
            headers={"authorization": f"Bearer {tok}", "content-type": "application/json"})
        v = json.load(urllib.request.urlopen(r, timeout=120))
        if v.get("errors"):
            sys.exit(json.dumps(v["errors"])[:400])
        rows = v["data"]["viewer"]["accounts"][0]["d"]
        if len(rows) >= 10000:
            sys.exit(f"query full at {iso(t)}")
        m = t
        while m < u:
            out.setdefault(iso(m), [0, 0])
            m += timedelta(minutes=1)
        for x in rows:
            d = x["dimensions"]
            if not (d["scriptName"] or "").startswith(SCRIPTS):
                continue
            k = d["datetimeMinute"].replace(":00Z", ":00Z")
            out.setdefault(k, [0, 0])[0] += x["sum"]["requests"]
            if d["type"] == "alarm" and d["namespaceId"] in ns:
                out[k][1] += x["sum"]["requests"]
        t = u
    return dict(sorted(out.items()))


def runs(per):
    """Each run of minutes over RUN_HIGH: its first minute, its peak, and the minute it dropped under RUN_LOW (None if
    still open at the end), with whether it ended within RUN_END_MIN."""
    keys, out, i = list(per), [], 0
    while i < len(keys):
        if per[keys[i]][0] <= RUN_HIGH:
            i += 1
            continue
        j, peak = i, 0
        while j < len(keys) and per[keys[j]][0] >= RUN_LOW:
            peak = max(peak, per[keys[j]][0])
            j += 1
        end = keys[j] if j < len(keys) else None
        out.append({"from": keys[i], "peak": peak, "under": end, "min": (j - i) if end else None,
                    "ends": end is not None and j - i <= RUN_END_MIN, "open": end is None})
        i = j + 1
    return out


def judge(per, line):
    reqs = [v[0] for v in per.values()]
    alarms = [v[1] for v in per.values()]
    rs = runs(per)
    checks = {
        "ceiling": all(r < CEILING for r in reqs),
        "alarms": all(a <= line for a in alarms),
        "runsEnd": all(r["ends"] for r in rs if not r["open"]),
    }
    done = not any(r["open"] for r in rs)
    return {"minutes": len(per), "ceiling": CEILING, "alarmLine": line, "maxRequests": max(reqs), "maxAlarms": max(alarms),
            "overCeiling": [k for k, v in per.items() if v[0] >= CEILING],
            "overAlarmLine": [k for k, v in per.items() if v[1] > line],
            "runs": len(rs), "runsNotEnding": [r for r in rs if not r["ends"] and not r["open"]],
            "longestRunMin": max([r["min"] for r in rs if r["min"]] or [0]), "checks": checks, "done": done,
            "holds": done and all(checks.values())}


def main():
    mode, a = sys.argv[1], at(sys.argv[2])
    b = at(sys.argv[3]) if len(sys.argv) > 3 else a + timedelta(minutes=15)
    if b > datetime.now(timezone.utc):
        sys.exit("the window ends in the future")
    per = minutes(a, b)
    if mode == "replay":
        base_max = max(v[1] for v in per.values())
        line = ALARM_LINE if ALARM_LINE >= 0 else 2 * base_max
        out = judge(per, line)
        out.update({"mode": "replay", "from": iso(a), "to": iso(b), "baselineMaxAlarms": base_max,
                    "ceilingVsM3fIncident": round(61000 / CEILING, 1)})
    else:
        if ALARM_LINE < 0:
            sys.exit("gate needs ALARM_LINE (from the replay)")
        out = judge(per, ALARM_LINE)
        out.update({"mode": "gate", "from": iso(a), "to": iso(b),
                    "perMinute": {k[11:16]: v for k, v in per.items()}})
    print(json.dumps(out))


if __name__ == "__main__":
    main()
