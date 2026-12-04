#!/usr/bin/env python3
"""The site sweeps of a GC-on row on graft-m2b, from Workers Logs (tests/m7/results/gcon2.md). For each site script:
every `sweep {...}` report since `--since` (its clock, cursor, `walled`, F295's `calls` and `cut`, and the row's network's
kinds and done), and how many log lines name the subrequest error, `sweep failed` or `fold audit failed`.

    python3 tests/m7/wp12/sweeplog.py --since 2026-12-04T16:40:00Z [--net 65541]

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
    now = int(time.time() * 1000)
    f = [{"key": "$workers.scriptName", "operation": "eq", "type": "string", "value": script},
         {"key": "$metadata.message", "operation": "includes", "type": "string", "value": grep}]
    body = {"queryId": "gcon2", "timeframe": {"from": since_ms, "to": now}, "view": "events", "limit": 500,
            "parameters": {"filters": f, "limit": 500}}
    req = urllib.request.Request(URL, data=json.dumps(body).encode(), method="POST",
                                 headers={"authorization": f"Bearer {TOK}", "content-type": "application/json"})
    ev = json.load(urllib.request.urlopen(req, timeout=120))["result"].get("events", {}).get("events", [])
    out = []
    for e in sorted(ev, key=lambda e: e["timestamp"]):
        s = e.get("source", {})
        out.append((e["timestamp"], s.get("message") if isinstance(s, dict) else s))
    return out


def hm(ms):
    return time.strftime("%H:%M:%S", time.gmtime(ms / 1000))


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--since", required=True)
    a.add_argument("--net", type=int, default=65541)
    o = a.parse_args()
    since = int(datetime.fromisoformat(o.since.replace("Z", "+00:00")).timestamp() * 1000)
    for site in "abc":
        script = f"graft-m2b-site-{site}"
        for at, m in events(script, since, "sweep {"):
            text = str(m)
            try:
                v = json.loads(text[text.index("{"):])
            except ValueError:
                print(site, hm(at), "unparsed", text[:160])
                continue
            mine = [s for s in v.get("swept", []) if s.get("network") == o.net]
            print(json.dumps({"site": site, "at": hm(at), "now": hm(v.get("now", 0)), "from": v.get("from"),
                              "next": v.get("next"), "walled": v.get("walled"), "calls": v.get("calls"),
                              "cut": v.get("cut"), "networks": len(v.get("swept", [])),
                              "alarms": sum(s.get("alarms", 0) for s in v.get("swept", [])),
                              "net": [{k: s.get(k) for k in ("kinds", "done", "failed", "failures")} for s in mine]}))
        for grep in ("Too many API requests", "sweep failed", "fold audit failed"):
            hits = events(script, since, grep)
            print(json.dumps({"site": site, "grep": grep, "count": len(hits), "at": [hm(t) for t, _ in hits]}))


if __name__ == "__main__":
    main()
