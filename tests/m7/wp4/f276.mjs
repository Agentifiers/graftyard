// F276's trace on graft-m7w4 (`tests/m7/results/m7-wp4-bf62.md`; the lead's GO for BF-62's rerun asks for one trapping
// member's reads and memory): every EVERY ms, each voter's `/status` (role, leader, term, applied) and `/stats?summary=1`
// (`wasmMemMb`, `heapLive`, `heapPeak`, `memSplit`'s fold and in-flight bytes, shed reads, dump builds), one JSON line per
// voter to <row>/f276.jsonl, for SECONDS. A voter whose isolate restarted shows as a fall in `heapPeak`.
//   node tests/m7/wp4/f276.mjs [SECONDS=180]
import { ROW, log, member, row, seed, sleep, voters } from "./lib.mjs";

const C = `repo:${seed.repo}`;
const SECONDS = Number(process.argv[2] ?? 180), EVERY = Number(process.env.EVERY ?? 5_000);
const pick = (v) => v && {
  wasmMemMb: v.wasmMemMb ?? v.summary?.wasmMemMb, heapLive: v.memSplit?.heapLive, heapPeak: v.memSplit?.heapPeak,
  fold: v.memSplit?.fold && { rows: v.memSplit.fold.rows, rowBytes: v.memSplit.fold.rowBytes, memoBytes: v.memSplit.fold.memoBytes,
    caches: v.memSplit.fold.caches },
  log: v.memSplit?.log, open: v.memSplit?.open, inFlight: v.memSplit?.inFlight,
  shedReads: v.shedReads ?? v.summary?.shedReads, shedBy: v.shedBy ?? v.summary?.shedBy, dumpBuilds: v.dumpBuilds ?? v.summary?.dumpBuilds,
  waitedReads: v.waitedReads ?? v.summary?.waitedReads, inbound: v.inbound ?? v.summary?.inbound,
};
const end = Date.now() + SECONDS * 1000;
while (Date.now() < end) {
  const names = await voters(C, true).catch(() => ({}));
  await Promise.all([0, 1, 2].map(async (s) => {
    const [st, mem] = await Promise.all([
      member(C, s, "/status", undefined, 10_000, names[s]).then((r) => r.v, (e) => ({ error: String(e).slice(0, 160) })),
      member(C, s, "/stats?summary=1", undefined, 10_000, names[s]).then((r) => r.v, (e) => ({ error: String(e).slice(0, 160) })),
    ]);
    const v = { at: new Date().toISOString(), site: s, do: names[s] ?? null, role: st?.role, leader: st?.leader, term: st?.term,
      applied: st?.applied, statusErr: st?.error, statsErr: mem?.error, mem: mem?.error ? null : pick(mem) };
    row(`${ROW}/f276.jsonl`, v);
    if (s === 0) log(JSON.stringify({ site: s, role: v.role, leader: v.leader, applied: v.applied, mem: v.mem && { wasmMemMb: v.mem.wasmMemMb, heapLive: v.mem.heapLive, heapPeak: v.mem.heapPeak } }));
  }));
  await sleep(EVERY);
}
