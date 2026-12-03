// BF-62's metadata seed on graft-m7w4, as tests/am1/b030/seed.mjs seeded B0-30: `/bench_seed {"start","n","bytes":
// 1800,"written"}` puts comment rows of 1,800 bytes on issue `1 + k % 200000` (keys 2^40 + k), the same rows on all
// three members, until each member's SQLite passes TARGET bytes. The rows come from no entry and need no issue of
// their own (the split moves their text by key). Snapshots are held while it runs and released at the end.
// Resumable from <row>/seedrows.<site>. Ends by checking that the members' metadata digests are equal.
//   node tests/m7/wp4/seedrows.mjs [TARGET=400000000]
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { ROW, log, seed, sleep, voter as member } from "./lib.mjs";

const chain = `repo:${seed.repo}`;
const TARGET = Number(process.argv[2] ?? 400_000_000);
const BATCH = 10_000;
const file = (s) => `${ROW}/seedrows.${s}`;
const lines = (s) => (existsSync(file(s)) ? readFileSync(file(s), "utf8").trim().split("\n").filter(Boolean).map((l) => l.split(" ")) : []);
// `written` must be at or below each member's applied index: the applied index of the slowest member now.
const st = await Promise.all([0, 1, 2].map((s) => member(chain, s, "/bench_seed", { b030: { size: true } }, 60_000)));
const WRITTEN = Math.min(...st.map((r) => r.v.applied));
log(`applied ${st.map((r) => r.v.applied)}, dbBytes ${st.map((r) => r.v.dbBytes)}, written ${WRITTEN}`);
for (const s of [0, 1, 2]) log(`hold ${s}: ${JSON.stringify((await member(chain, s, "/bench_seed", { snap: "hold" })).v)}`);

async function run(s) {
  const done = lines(s);
  let start = done.reduce((m, l) => Math.max(m, +l[0] + +l[1]), 0);
  let db = done.length ? +done.at(-1)[3] : 0;
  let fails = 0;
  while (db < TARGET) {
    const t = Date.now();
    let v;
    try {
      v = (await member(chain, s, "/bench_seed", { start, n: BATCH, bytes: 1800, written: WRITTEN }, 55_000)).v;
      if (!v?.digest) throw new Error(JSON.stringify(v).slice(0, 200));
    } catch (e) {
      fails++;
      log(`site ${s} start ${start} failed (${fails}): ${String(e).slice(0, 200)}`);
      if (String(e).includes("a snapshot is running") && fails >= 3) log(`site ${s} abort: ${JSON.stringify((await member(chain, s, "/bench_seed", { snap: "abort" })).v)}`);
      if (fails > 30) throw e;
      await sleep(Math.min(60_000, 5_000 * fails));
      continue;
    }
    fails = 0;
    db = v.dbBytes;
    appendFileSync(file(s), `${start} ${BATCH} ${Date.now() - t} ${db} ${v.digest}\n`);
    start += BATCH;
    if ((start / BATCH) % 5 === 0) log(`site ${s} ${start} rows, db ${(db / 1e6).toFixed(0)} MB`);
  }
  return start;
}
const ends = await Promise.all([0, 1, 2].map(run));
const rows = Math.max(...ends);
for (const s of [0, 1, 2]) {
  let start = ends[s];
  while (start < rows) {
    const v = (await member(chain, s, "/bench_seed", { start, n: BATCH, bytes: 1800, written: WRITTEN }, 55_000)).v;
    if (!v?.digest) { await sleep(5_000); continue; }
    appendFileSync(file(s), `${start} ${BATCH} 0 ${v.dbBytes} ${v.digest}\n`);
    start += BATCH;
  }
}
const digests = [0, 1, 2].map((s) => lines(s).at(-1)[4]);
const db = [0, 1, 2].map((s) => +lines(s).at(-1)[3]);
for (const s of [0, 1, 2]) log(`release ${s}: ${JSON.stringify((await member(chain, s, "/bench_seed", { snap: "release" })).v)}`);
const out = { chain, rows, bytesPerRow: 1800, written: WRITTEN, dbBytes: db, digests, equal: new Set(digests).size === 1, at: new Date().toISOString() };
writeFileSync(`${ROW}/seedrows.json`, JSON.stringify(out) + "\n");
log(`seeded ${JSON.stringify(out)}`);
