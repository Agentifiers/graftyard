#!/usr/bin/env bash
# F314: `graftyard slo query --since`'s SQL runs in DataFusion, the engine Basin SQL is built on, over an SLO table of
# the edge's schema (tests/m7/wp12/slo-schema.json). Basin refused main's `to_unix_timestamp` with DataFusion's own
# planner error ("Invalid function 'to_unix_timestamp'. Did you mean 'to_timestamp'?", tests/m7/results/gcon.md).
# The query comes from the CLI's own `bad_minutes` (`graftyard slo sql --since`), so a drift between the two fails here.
# Rows: two isolates' rows for one minute, 1 of 30 and 2 of 10 bad (3 of 40, 7.5%: a bad minute only once summed);
# a clean minute, 1 of 40; and a minute before `--since`, all bad. Expects exactly one bad minute for `read`.
# Needs uv. Run from the repository root.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
q=$(cd "$root" && cargo run -q -p graftyard -- slo sql --since 2026-12-01)
echo "query: $q"
uv run --quiet --with 'datafusion==55.0.0' python3 - "$q" <<'PY'
import sys, datafusion, pyarrow as pa
ctx = datafusion.SessionContext()
ctx.sql("CREATE SCHEMA graftyard").collect()
day = 1796083200000  # 2026-12-01T00:00:00Z
t = pa.table({
    "minute": pa.array([day + 60_000, day + 60_000, day + 120_000, day - 60_000], pa.int64()),
    "journey": ["read"] * 4, "region": ["enam", "weur", "enam", "enam"],
    "total": pa.array([30, 10, 40, 5], pa.int64()), "bad": pa.array([1, 2, 1, 5], pa.int64())})
ctx.register_record_batches("graftyard.slo", [t.to_batches()])
got = ctx.sql(sys.argv[1]).to_pylist()
print("rows:", got)
if got != [{"journey": "read", "bad_minutes": 1}]:
    sys.exit("FAIL: want one bad minute for read")
print("PASS")
PY
