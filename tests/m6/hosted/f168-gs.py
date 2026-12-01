#!/usr/bin/env python3
"""f168-gs.py SCRIPT FROM_ISO TO_ISO OUT.jsonl: every `GitShard` invocation of one graft-m6a site script over a window,
from Workers Logs (the telemetry query API), read only, by `tests/m6/raw/m6a/f168/README.md`'s method: filters
`$workers.scriptName` = SCRIPT and `$workers.entrypoint` = `GitShard`, 60 s windows of at most 2,000 events, one line
per event: the time, the Durable Object id (first 16 hex), the event type (`fetch` or `alarm`), the path, the `warm`
query, the status, and the first 160 characters of the message. Prints the event count, the windows that hit the
limit, and each object's last invocation. Needs CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN (a header only).
"""
import json, os, sys, time, urllib.parse, urllib.request
from datetime import datetime, timezone

acct, tok = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
URL = f"https://api.cloudflare.com/client/v4/accounts/{acct}/workers/observability/telemetry/query"
H = {"authorization": f"Bearer {tok}", "content-type": "application/json"}
ms = lambda s: int(datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp() * 1000)
iso = lambda m: datetime.fromtimestamp(m / 1000, timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + f"{m % 1000:03d}Z"


def post(body):
    for i in range(5):
        try:
            req = urllib.request.Request(URL, data=json.dumps(body).encode(), method="POST", headers=H)
            return json.load(urllib.request.urlopen(req, timeout=120))
        except Exception as e:
            print("retry", i, e, file=sys.stderr)
            time.sleep(3 + 3 * i)
    raise SystemExit("query failed")


def main():
    script, a, b, out = sys.argv[1], ms(sys.argv[2]), ms(sys.argv[3]), sys.argv[4]
    filters = [{"key": "$workers.scriptName", "operation": "eq", "type": "string", "value": script},
               {"key": "$workers.entrypoint", "operation": "eq", "type": "string", "value": "GitShard"}]
    rows, full, t = [], [], a
    while t < b:
        body = {"queryId": "f168", "timeframe": {"from": t, "to": min(b, t + 60_000)}, "view": "events", "limit": 2000,
                "parameters": {"filters": filters, "limit": 2000}}
        ev = post(body)["result"].get("events", {}).get("events", [])
        if len(ev) >= 2000:
            full.append(iso(t))
        for e in ev:
            w = e.get("$workers", {})
            event = w.get("event") or {}
            req = event.get("request") or {}
            url = req.get("url") if isinstance(req, dict) else None
            q = urllib.parse.parse_qs(urllib.parse.urlparse(url).query) if url else {}
            resp = event.get("response") or {}
            msg = e.get("$metadata", {}).get("message") or ""
            rows.append({"at": iso(e["timestamp"]), "do": (w.get("durableObjectId") or "")[:16], "type": w.get("eventType"),
                         "path": urllib.parse.urlparse(url).path if url else None, "warm": (q.get("warm") or [None])[0],
                         "status": resp.get("status") if isinstance(resp, dict) else None, "msg": str(msg)[:160]})
        t += 60_000
    rows.sort(key=lambda r: r["at"])
    with open(out, "w") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")
    last = {}
    for r in rows:
        last[r["do"]] = r["at"]
    print(json.dumps({"script": script, "events": len(rows), "objects": len(last), "fullWindows": full,
                      "lastByObject": dict(sorted(last.items(), key=lambda kv: kv[1]))}))


if __name__ == "__main__":
    main()
