// F310 in the bed (`decisions/DECISIONS.md`, "`follower-one-dump`"): BF-62's split mix on a ~430 MB tier, with the
// git data API's writes beside the comments, issues and REST reads, and a stream of whole-tier dumps sent straight to
// the followers by read-index, as an edge route that still reads whole tiers would send them. IN_FLIGHT workers run
// for SECONDS through the bed's edge (`load.mjs`'s mix plus `POST git/trees`, `POST git/blobs` and `PATCH git/refs`)
// while DUMPERS loops each send one dump read to site 1's and site 2's followers (`/m`, a raw member call). Each
// voter's `/stats` is read before and after: `shedBy.answerBytes`, `followerRefused` (a dump declined `notLeader`), and
// the peak wasm memory (`memHigh`). Before the load, each route is sent three times alone and the reads it made counted
// by kind, so a dump is put to its caller. The bed has no git cache shard, so a git data API write ends at the shard call: its
// answer is not counted, only the reads in front of it. Prints one JSON line and fails unless every comment, issue
// and narrow read answered without a 503 from a shed and no follower passed LIMIT MiB (default 70).
//   node tests/f276bed/f310.mjs <front> <bed dir> [SECONDS=60]
import { readFileSync } from "node:fs";
import { request } from "node:http";

const [F, B, S = "60"] = process.argv.slice(2);
const seed = JSON.parse(readFileSync(`${B}/seed.json`, "utf8"));
const IN_FLIGHT = Number(process.env.IN_FLIGHT ?? 32), DUMPERS = Number(process.env.DUMPERS ?? 4);
const LIMIT = Number(process.env.LIMIT ?? 70);
const chain = `repo:${seed.id}`;
const h = { host: "cw.example", authorization: `token ${seed.token}`, "x-cw-edge": "0", "user-agent": "f310bed", accept: "application/vnd.github+json" };
const u = new URL(F);
// Node's fetch drops `host`, which the edge's API routing reads, so requests go through node:http.
const call = (method, path, headers, body) =>
  new Promise((ok) => {
    const r = request({ host: u.hostname, port: u.port, method, path, headers, timeout: 60_000 }, (res) => {
      const parts = [];
      res.on("data", (d) => parts.push(d));
      res.on("end", () => ok({ status: res.statusCode, body: Buffer.concat(parts).toString() }));
    });
    r.on("error", () => ok({ status: 0, body: "" }));
    r.on("timeout", () => r.destroy());
    r.end(body);
  });
const member = async (site, path, body) => {
  const q = `/m?site=${site}&chain=${encodeURIComponent(chain)}&path=${encodeURIComponent(path)}`;
  const r = await call(body ? "POST" : "GET", q, { "content-type": "application/json" }, body);
  try {
    return JSON.parse(r.body);
  } catch {
    return { status: r.status };
  }
};
// The full view's counters, and the summary's memory: `wasmMemMb` now and `memHigh`, the peak wasm memory with the
// answers in flight at it.
const stats = async () => {
  const out = {};
  for (const s of [0, 1, 2]) {
    const v = await member(s, "/stats");
    const m = await member(s, "/stats?summary=1");
    out[s] = { role: m.role, answerBytes: v.shedBy?.answerBytes ?? 0, refused: v.followerRefused ?? 0, readsBy: v.readsBy ?? {},
      wasmMemMb: m.wasmMemMb, peakMb: m.memHigh?.wasmMb, peakAnswers: m.memHigh?.answers, heapPeak: m.memSplit?.heapPeak };
  }
  return out;
};
// Whole-tier dumps (`rows`) and narrow reads by kind that one request made, over all three members.
const kinds = (a, b) => {
  const o = {};
  for (const s of [0, 1, 2])
    for (const [k, n] of Object.entries(b[s].readsBy)) {
      const d = n - (a[s].readsBy[k] ?? 0);
      if (d) o[k.split(":")[0]] = (o[k.split(":")[0]] ?? 0) + d;
    }
  return o;
};
const api = `/api/v3/repos/${seed.login}/${seed.repo}`;
const json = { ...h, "content-type": "application/json" };
const main = (await call("GET", `${api}/git/ref/heads/main`, h)).body;
const sha = JSON.parse(main || "{}").object?.sha ?? "0".repeat(40);
let k = 0;
const ops = {
  comment: () => call("POST", `${api}/issues/1/comments`, json, JSON.stringify({ body: `f310 ${k++}` })),
  issue: () => call("POST", `${api}/issues`, json, JSON.stringify({ title: `f310 ${k++}`, body: "b" })),
  "get issue": () => call("GET", `${api}/issues/1`, h),
  "git/ref": () => call("GET", `${api}/git/ref/heads/main`, h),
  "POST git/trees": () => call("POST", `${api}/git/trees`, json, JSON.stringify({ base_tree: sha, tree: [{ path: `f310/${k++}`, mode: "100644", type: "blob", content: "x" }] })),
  "POST git/blobs": () => call("POST", `${api}/git/blobs`, json, JSON.stringify({ content: `f310 ${k++}` })),
  "PATCH git/refs": () => call("PATCH", `${api}/git/refs/heads/main`, json, JSON.stringify({ sha, force: false })),
};
const names = Object.keys(ops);
// The route map, one request at a time with no other load (as `tests/m7/wp4/f310.mjs` ran it hosted): which kinds of
// read each route made. A `rows` count is a whole-tier dump.
const map = {};
for (const name of names) {
  map[name] = [];
  for (let i = 0; i < 3; i++) {
    const a = await stats();
    const r = await ops[name]();
    map[name].push({ status: r.status, reads: kinds(a, await stats()) });
  }
}
const mapDumps = Object.fromEntries(names.map((n) => [n, map[n].filter((x) => (x.reads.rows ?? 0) > 0).length]));
const before = await stats();
const t0 = Date.now(), end = t0 + Number(S) * 1000;
const rows = [];
let dumps = { served: 0, declined: 0, shed: 0, other: 0 };
async function worker(w) {
  for (let i = w; Date.now() < end; i++) {
    const name = names[i % names.length];
    const r = await ops[name]();
    rows.push({ name, status: r.status, shed: r.status === 503 && /shed|overloaded/.test(r.body) });
  }
}
// A dump by read-index straight to a follower, as `read_spread` sends one.
async function dumper(d) {
  const site = 1 + (d % 2);
  const body = JSON.stringify({ q: { rows: true, ranges: true, packed: true }, index: true });
  while (Date.now() < end) {
    const v = await member(site, "/read", body);
    if (v.value !== undefined) dumps.served++;
    else if (v.error?.notLeader) dumps.declined++;
    else if (v.overloaded || v.busy) dumps.shed++;
    else dumps.other++;
  }
}
await Promise.all([...Array.from({ length: IN_FLIGHT }, (_, w) => worker(w)), ...Array.from({ length: DUMPERS }, (_, d) => dumper(d))]);
const after = await stats();
const by = {};
for (const r of rows) {
  const o = (by[r.name] ??= {});
  o[r.status] = (o[r.status] ?? 0) + 1;
  if (r.shed) o.shed = (o.shed ?? 0) + 1;
}
const narrow = ["comment", "issue", "get issue", "git/ref"];
const narrowShed = rows.filter((r) => narrow.includes(r.name) && r.shed).length;
const followers = [1, 2].map((s) => ({
  site: s, role: after[s].role, answerBytesSheds: after[s].answerBytes - before[s].answerBytes,
  dumpsDeclined: after[s].refused - before[s].refused, wasmMemMb: after[s].wasmMemMb, peakMb: after[s].peakMb,
  peakAnswers: after[s].peakAnswers, heapPeak: after[s].heapPeak,
}));
const maxMem = Math.max(...followers.map((f) => Number(f.peakMb ?? f.wasmMemMb ?? Infinity)));
const pass = narrowShed === 0 && maxMem <= LIMIT && followers.every((f) => f.answerBytesSheds === 0);
console.log(JSON.stringify({ mapDumps, map }));
console.log(JSON.stringify({ seconds: Number(S), inFlight: IN_FLIGHT, dumpers: DUMPERS, by, narrowShed, dumps, followers, maxMem, limit: LIMIT }));
console.log(pass ? "PASS" : "FAIL");
process.exit(pass ? 0 : 1);
