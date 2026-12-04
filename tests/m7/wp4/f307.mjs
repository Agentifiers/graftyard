// F307 on graft-m7w4 (`decisions/OPEN-QUESTIONS.md`; the lead's GO for BF-62's fourth run): the first write after a
// member reset, hosted. The tiers' named-account index lives in memory only, so a new instance's first narrow write
// rebuilds it from every naming table (4.9 s cold in the bed at 451 MB). Each of TIMES rounds resets the leader
// (`/abort`), waits until the group has a leader again, then times three issue comments one after another, and reads
// the leader's `wasmMemMb`. The wait for a leader is logged apart (F302), so the comments' times are the write's own.
// One JSON line per round to <row>/f307.jsonl.
//   node tests/m7/wp4/f307.mjs [TIMES=3]
import { ROW, api, leaderOf, log, row, seed, sleep, voter } from "./lib.mjs";

const C = `repo:${seed.repo}`, V3 = `/api/v3/repos/${seed.name}`;
const TIMES = Number(process.argv[2] ?? 3);
for (let k = 0; k < TIMES; k++) {
  const was = await leaderOf(C);
  const t0 = Date.now();
  const abort = await voter(C, was, "/abort", {}, 15_000).then((r) => r.status, (e) => String(e).slice(0, 120));
  await sleep(2_000);
  // F302: a reset leader may leave the group leaderless until a request arrives; then the first write pays the election.
  const now = await leaderOf(C).catch(() => null);
  const led = now === null ? null : Date.now() - t0;
  const writes = [];
  for (let i = 0; i < 3; i++) {
    const c = await api("POST", `${V3}/issues/1/comments`, { body: `f307 ${k}.${i}` });
    writes.push({ status: c.status, ms: c.ms });
  }
  const mem = await voter(C, now ?? (await leaderOf(C).catch(() => was)), "/stats?summary=1", undefined, 15_000).then((r) => r.v?.wasmMemMb ?? r.v?.summary?.wasmMemMb, () => null);
  const v = { at: new Date().toISOString(), round: k, reset: was, abort, leader: now, ledMs: led, writes, wasmMemMb: mem };
  row(`${ROW}/f307.jsonl`, v);
  log(JSON.stringify(v));
  await sleep(30_000);
}
