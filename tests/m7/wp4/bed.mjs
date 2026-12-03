// M7-WP4's hosted BF-62 row on graft-m7w4 (`tests/m7/results/m7-wp4-bf62.md`): commits a request file's commands, or
// one command, through a test-faults edge's `/_bed/identity` as the operator. Names and Tokens shards are created on
// first use (`"create": true`), since the row's install stops `install`'s precreate loop.
//   node tests/m7/wp4/bed.mjs <edge> <bed token file> file <requests.json> [allowed refusal ...]
// Prints each request's op and outcome; with `claims`' files, the answered App id.
import { readFileSync } from "node:fs";

const [EDGE, BEDFILE, mode, path, ...allowed] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
export async function commit(chain, cmd) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/_bed/identity`, {
      method: "POST", headers: { "x-bed-token": BED },
      body: JSON.stringify({ chain, create: chain.startsWith("names:") || chain.startsWith("tokens:"), cmd }),
      signal: AbortSignal.timeout(120_000),
    });
    const t = await r.text();
    let v; try { v = JSON.parse(t); } catch { v = null; }
    if (!v?.outcome && i < 3) { await new Promise((ok) => setTimeout(ok, 3000 * (i + 1))); continue; }
    return v?.outcome ?? { error: `${r.status} ${t.slice(0, 300)}` };
  }
}
if (mode === "file") {
  for (const q of JSON.parse(readFileSync(path, "utf8"))) {
    const o = await commit(q.chain, q.cmd);
    const why = o?.refused?.err ?? o?.error;
    console.log(`${q.op} on ${q.chain}: ${o?.ok ? "ok" : why} ${JSON.stringify(o?.ok?.out ?? "").slice(0, 120)}`);
    if (!o?.ok && !allowed.some((a) => String(why).startsWith(a))) process.exit(1);
  }
}
