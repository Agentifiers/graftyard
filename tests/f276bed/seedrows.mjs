// F276 bed: tests/m7/wp4/seedrows.mjs against the local bed's `/m` (one raw member call), same batches and rows.
//   node seedrows.mjs <front> <chain> [TARGET]
import { appendFileSync, existsSync, readFileSync } from "node:fs";

const [F, chain, T] = process.argv.slice(2);
const TARGET = Number(T ?? 422_000_000);
const BATCH = 10_000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (m) => console.log(`${new Date().toISOString()} ${m}`);
async function member(s, path, body) {
  const r = await fetch(`${F}/m?site=${s}&chain=${chain}&path=${path}`, { method: "POST", body: JSON.stringify(body), headers: { "content-type": "application/json" }, signal: AbortSignal.timeout(300_000) });
  const t = await r.text();
  if (!r.ok) throw new Error(`${r.status} ${t.slice(0, 200)}`);
  return JSON.parse(t);
}
const file = (s) => `seedrows.${s}`;
const lines = (s) => (existsSync(file(s)) ? readFileSync(file(s), "utf8").trim().split("\n").filter(Boolean).map((l) => l.split(" ")) : []);
const st = await Promise.all([0, 1, 2].map((s) => member(s, "/bench_seed", { b030: { size: true } })));
const WRITTEN = Math.min(...st.map((v) => v.applied));
log(`applied ${st.map((v) => v.applied)}, written ${WRITTEN}`);
for (const s of [0, 1, 2]) log(`hold ${s}: ${JSON.stringify(await member(s, "/bench_seed", { snap: "hold" }))}`);
async function run(s) {
  const done = lines(s);
  let start = done.reduce((m, l) => Math.max(m, +l[0] + +l[1]), 0);
  let db = done.length ? +done.at(-1)[3] : 0;
  while (db < TARGET) {
    const t = Date.now();
    const v = await member(s, "/bench_seed", { start, n: BATCH, bytes: 1800, written: WRITTEN });
    if (!v?.digest) { log(`site ${s} ${JSON.stringify(v).slice(0, 200)}`); await sleep(2000); continue; }
    db = v.dbBytes;
    appendFileSync(file(s), `${start} ${BATCH} ${Date.now() - t} ${db} ${v.digest}\n`);
    start += BATCH;
    if ((start / BATCH) % 5 === 0) log(`site ${s} ${start} rows, db ${(db / 1e6).toFixed(0)} MB`);
  }
  return start;
}
const ends = await Promise.all([0, 1, 2].map(run));
log(`ends ${ends}`);
for (const s of [0, 1, 2]) log(`release ${s}: ${JSON.stringify(await member(s, "/bench_seed", { snap: "release" }))}`);
log(`digests ${[0, 1, 2].map((s) => lines(s).at(-1)[4].slice(0, 12))}`);
