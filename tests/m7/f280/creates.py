#!/usr/bin/env python3
"""F321's line for the residency rerun (`tests/m7/results/f280-residency-hosted.md`, "Group creates that never
finish"): every repository group the row created finished, from Workers Logs. A create that finished logs one
`placement of repo:<id>` on its leader (`workers/site/src/member.rs`, the near check); a create left with a configless
member logs `repo:<id>#...: no config` from the finisher's audit every pass, as graft-m2b's `repo:17235970` did for 34
minutes. For each repository id given, prints its placement lines and its `no config` lines on the three sites, then
`CREATES PASS` when each has a placement and no `no config` after it, else `CREATES FAIL`.

    python3 tests/m7/f280/creates.py --since 2026-12-05T01:12:00Z 17498112 17498113 ...

Needs CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN (Workers Observability read); the token goes only in a header.
"""
import argparse
import json
import os
import time
import urllib.request
from datetime import datetime

ACCT, TOK = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
URL = f"https://api.cloudflare.com/client/v4/accounts/{ACCT}/workers/observability/telemetry/query"


def events(script, since_ms, grep):
    f = [{"key": "$workers.scriptName", "operation": "eq", "type": "string", "value": script},
         {"key": "$metadata.message", "operation": "includes", "type": "string", "value": grep}]
    body = {"queryId": "f280creates", "timeframe": {"from": since_ms, "to": int(time.time() * 1000)}, "view": "events",
            "limit": 500, "parameters": {"filters": f, "limit": 500}}
    req = urllib.request.Request(URL, data=json.dumps(body).encode(), method="POST",
                                 headers={"authorization": f"Bearer {TOK}", "content-type": "application/json"})
    ev = json.load(urllib.request.urlopen(req, timeout=120))["result"].get("events", {}).get("events", [])
    out = []
    for e in ev:
        s = e.get("source", {})
        out.append((e["timestamp"], str(s.get("message") if isinstance(s, dict) else s)))
    return sorted(out)


def hm(ms):
    return time.strftime("%H:%M:%S", time.gmtime(ms / 1000))


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--since", required=True)
    a.add_argument("repos", nargs="+", type=int)
    o = a.parse_args()
    since = int(datetime.fromisoformat(o.since.replace("Z", "+00:00")).timestamp() * 1000)
    bad = []
    for r in o.repos:
        placed, stuck = [], []
        for site in "abc":
            script = f"graft-m2b-site-{site}"
            placed += [(t, site, m) for t, m in events(script, since, f"placement of repo:{r}:")]
            stuck += [(t, site, m) for t, m in events(script, since, f"repo:{r}#") if "no config" in m]
        last = max((t for t, *_ in placed), default=None)
        after = [s for s in stuck if last is None or s[0] > last]
        print(json.dumps({"repo": r, "placed": [f"{hm(t)} {s}" for t, s, _ in placed],
                          "no_config": len(stuck), "no_config_after_placement": len(after),
                          "first_no_config": stuck[0][2][:200] if stuck else None}))
        if not placed or after:
            bad.append(r)
    print(f"CREATES {'FAIL ' + ','.join(map(str, bad)) if bad else 'PASS'}")
    return 1 if bad else 0


if __name__ == "__main__":
    raise SystemExit(main())
