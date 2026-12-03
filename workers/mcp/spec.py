#!/usr/bin/env python3
"""Writes `workers/mcp/src/ghes-3.22-repos.json`, the spec Code Mode's `search()` reads (`design/AGENT-LAYER.md`,
Shape, `CodeMode.spec`; `decisions/DECISIONS.md`, "`codemode-own-lane`").

It keeps the operations of GitHub's published GHES 3.22 OpenAPI description (github/rest-api-description, pinned
below) under `/repos/{owner}/{repo}`, the only paths `codemode.request()` takes, and for each keeps its method, path,
operation id, summary, tags, parameters other than `owner` and `repo`, and the JSON body's properties and required
ones. Run from the repository root; it needs the network once and writes the file byte for byte the same for the pin:

    python3 workers/mcp/spec.py
"""
import json
import os
import urllib.request

PIN = "102218dd3a61ac1f77d8df13b283560be9c91145"
URL = f"https://raw.githubusercontent.com/github/rest-api-description/{PIN}/descriptions/ghes-3.22/ghes-3.22.json"
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "src", "ghes-3.22-repos.json")
METHODS = ("get", "post", "put", "patch", "delete")


def main():
    with urllib.request.urlopen(URL, timeout=120) as r:
        d = json.load(r)
    shared = d["components"]["parameters"]
    ops = []
    for path in sorted(p for p in d["paths"] if p.startswith("/repos/{owner}/{repo}")):
        for method in METHODS:
            op = d["paths"][path].get(method)
            if op is None:
                continue
            params = []
            for p in op.get("parameters", []):
                p = shared.get(p["$ref"].rsplit("/", 1)[-1], {}) if "$ref" in p else p
                if p.get("in") == "path" and p.get("name") in ("owner", "repo"):
                    continue
                params.append({"name": p.get("name"), "in": p.get("in"), "required": bool(p.get("required"))})
            schema = op.get("requestBody", {}).get("content", {}).get("application/json", {}).get("schema", {})
            row = {"method": method.upper(), "path": path, "operationId": op.get("operationId"),
                   "summary": op.get("summary"), "tags": op.get("tags", []), "parameters": params}
            if "properties" in schema:
                row["body"] = sorted(schema["properties"])
                row["bodyRequired"] = sorted(schema.get("required", []))
            ops.append(row)
    spec = {"source": URL, "version": d["info"].get("version"), "prefix": "/api/v3", "operations": ops}
    with open(OUT, "w") as f:
        json.dump(spec, f, separators=(",", ":"), sort_keys=True)
        f.write("\n")
    print(f"{OUT}: {len(ops)} operations")


if __name__ == "__main__":
    main()
