// The residency rerun's reread (`tests/m7/results/f280-residency-rerun.md`): after the cases, once the forks' archive
// promotions have had time to run, each listed fork's `fork` and `parent` read again, and every object under a network's
// pack, marker and upload prefixes listed by key, size and upload time in each of the three buckets. Appends one JSON row
// per check to <raw>/recheck.jsonl. Reads the PAT from <out>/<P>tri.pat and never prints it.
//   P=f281 node tests/m7/f280/recheck.mjs <edge url> <out dir> <raw dir> <owner/name=parent>... --net <id>...
import { appendFileSync, readFileSync } from "node:fs";
import { join } from "node:path";

const [EDGE, OUT, RAW, ...rest] = process.argv.slice(2);
const P = process.env.P ?? "f280";
const TOK = readFileSync(`${OUT}/${P}tri.pat`, "utf8").trim();
const SITES = JSON.parse(readFileSync(`${process.env.HOME}/.graft-m2b/sites.json`, "utf8"));
const i = rest.indexOf("--net");
const forks = (i < 0 ? rest : rest.slice(0, i)).map((s) => s.split("="));
const nets = i < 0 ? [] : rest.slice(i + 1);
const ev = (v) => { const r = { t: new Date().toISOString(), ...v }; appendFileSync(join(RAW, "recheck.jsonl"), JSON.stringify(r) + "\n"); console.log(JSON.stringify(r)); };
let bad = 0;

for (const [full, parent] of forks) {
  const r = await fetch(`${EDGE}/api/v3/repos/${full}`, { headers: { authorization: `token ${TOK}`, "user-agent": "graftyard-f280/1" } });
  const b = await r.json();
  const ok = r.status === 200 && b.fork === true && b.parent?.full_name === parent;
  if (!ok) bad++;
  ev({ check: `${full} fork:true, parent ${parent}`, ok, status: r.status, id: b.id, fork: b.fork, parent: b.parent?.full_name });
}
for (const n of nets) {
  for (const [s, site] of SITES.entries()) {
    const objs = [];
    for (const p of [`pack/${n}/`, `committed/pack/${n}/`, `upload/${n}/`]) {
      const u = `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets/${site.bucket}/objects?prefix=${encodeURIComponent(p)}&per_page=1000`;
      const v = await (await fetch(u, { headers: { authorization: `Bearer ${process.env.CLOUDFLARE_API_TOKEN}` } })).json();
      if (!v.success) throw new Error(`r2 list ${site.bucket} ${p}: ${JSON.stringify(v.errors)}`);
      objs.push(...v.result.map((o) => ({ key: o.key, size: o.size, at: o.last_modified })));
    }
    if (s === 0 && objs.length) bad++;
    ev({ network: Number(n), site: s, objects: objs.length, keys: objs });
  }
}
console.log(`RECHECK ${bad ? "FAIL" : "PASS"}`);
process.exit(bad ? 1 : 0);
