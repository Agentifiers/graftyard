#!/usr/bin/env python3
"""bm6-dorpm.py FROM TO -> graft-m6a site scripts' Durable Object requests per minute over [FROM, TO), per script and
total, from the GraphQL analytics API (read only). The DO invocations dataset is grouped by the script that hosts the
namespace, so site scripts' requests are Member, Registry and GitShard together; Member is the bulk."""
import json, os, sys, urllib.request
from datetime import datetime
a, b = sys.argv[1], sys.argv[2]
acct, tok = os.environ["CLOUDFLARE_ACCOUNT_ID"], os.environ["CLOUDFLARE_API_TOKEN"]
q = """query($a: String!, $s: Time!, $e: Time!) { viewer { accounts(filter: {accountTag: $a}) {
  d: durableObjectsInvocationsAdaptiveGroups(limit: 10000, filter: {datetime_geq: $s, datetime_lt: $e}) {
    sum { requests } dimensions { scriptName } } } } }"""
r = urllib.request.Request("https://api.cloudflare.com/client/v4/graphql",
    data=json.dumps({"query": q, "variables": {"a": acct, "s": a, "e": b}}).encode(),
    headers={"authorization": f"Bearer {tok}", "content-type": "application/json"})
v = json.load(urllib.request.urlopen(r, timeout=120))
if v.get("errors"):
    sys.exit(json.dumps(v["errors"])[:400])
mins = (datetime.fromisoformat(b.replace("Z", "+00:00")) - datetime.fromisoformat(a.replace("Z", "+00:00"))).total_seconds() / 60
per = {}
for x in v["data"]["viewer"]["accounts"][0]["d"]:
    s = x["dimensions"]["scriptName"] or "?"
    if s.startswith("graft-m6a-site") or s.startswith("graft-m6a-spare"):
        per[s] = per.get(s, 0) + x["sum"]["requests"]
print(json.dumps({"from": a, "to": b, "rpm": round(sum(per.values()) / mins, 1),
                  "by": {k: round(n / mins, 1) for k, n in sorted(per.items())}}))
