// F276 bed: the window under load. IN_FLIGHT workers send BF-62's mix (`tests/m7/wp4/row.mjs`) for SECONDS through the
// bed's edge: issue comments and issue opens, REST reads (the repository, an issue, `git/ref/heads/main`), and git
// advertisements. At AT seconds it arms one thrown import in site 0's isolate (`/f276throw`, `glue.mjs` INJECT).
// Prints each answer's status by second relative to the throw, and the totals before, around and after it.
//   node tests/f276bed/load.mjs <front> <bed dir> [SECONDS=40] [AT=15]
import { readFileSync } from "node:fs";
import { request } from "node:http";

const [F, B, S = "40", AT = "15"] = process.argv.slice(2);
const seed = JSON.parse(readFileSync(`${B}/seed.json`, "utf8"));
const IN_FLIGHT = Number(process.env.IN_FLIGHT ?? 32);
const h = { host: "cw.example", authorization: `token ${seed.token}`, "x-cw-edge": "0", "user-agent": "f276bed", accept: "application/vnd.github+json" };
const basic = "Basic " + Buffer.from(`x:${seed.token}`).toString("base64");
// Node's fetch drops `host`, which the edge's API routing reads, so requests go through node:http.
const u = new URL(F);
const call = (method, path, headers, body) =>
  new Promise((ok) => {
    const r = request({ host: u.hostname, port: u.port, method, path, headers, timeout: 60_000 }, (res) => {
      res.resume();
      res.on("end", () => ok({ status: res.statusCode }));
    });
    r.on("error", () => ok({ status: 0 }));
    r.on("timeout", () => r.destroy());
    r.end(body);
  });
const apiPath = `/api/v3/repos/${seed.login}/${seed.repo}`;
const json = { ...h, "content-type": "application/json" };
const ops = [
  () => call("POST", `${apiPath}/issues/1/comments`, json, JSON.stringify({ body: "f276 load" })),
  () => call("POST", `${apiPath}/issues`, json, JSON.stringify({ title: "f276", body: "b" })),
  () => call("GET", apiPath, h),
  () => call("GET", `${apiPath}/issues/1`, h),
  () => call("GET", `${apiPath}/git/ref/heads/main`, h),
  () => call("GET", `/${seed.login}/${seed.repo}.git/info/refs?service=git-upload-pack`, { authorization: basic, "x-cw-edge": "0", "user-agent": "git/2.43.0" }),
];
// Issue 1 for the comments.
await ops[1]();
const t0 = Date.now(), end = t0 + Number(S) * 1000, at = t0 + Number(AT) * 1000;
let armed = false;
const rows = [];
async function worker(w) {
  for (let i = w; Date.now() < end; i++) {
    if (!armed && Date.now() >= at) {
      armed = true;
      await fetch(`${F}/f276throw?n=1`);
    }
    const s = Date.now();
    let status;
    try {
      status = (await ops[i % ops.length]()).status;
    } catch {
      status = 0;
    }
    rows.push({ t: Math.floor((s - at) / 1000), status, op: i % ops.length });
  }
}
await Promise.all(Array.from({ length: IN_FLIGHT }, (_, w) => worker(w)));
const by = new Map();
for (const r of rows) {
  const k = by.get(r.t) ?? {};
  k[r.status] = (k[r.status] ?? 0) + 1;
  by.set(r.t, k);
}
for (const t of [...by.keys()].sort((a, b) => a - b)) console.log(`t${t >= 0 ? "+" : ""}${t}s ${JSON.stringify(by.get(t))}`);
const tot = (f) => rows.filter(f).reduce((m, r) => ((m[r.status] = (m[r.status] ?? 0) + 1), m), {});
console.log(`before ${JSON.stringify(tot((r) => r.t < 0))}`);
console.log(`from the throw ${JSON.stringify(tot((r) => r.t >= 0))}`);
const names = ["comment", "issue", "repo", "issue 1", "git/ref", "advertisement"];
for (let o = 0; o < ops.length; o++) console.log(`${names[o]} ${JSON.stringify(tot((r) => r.op === o))}`);
console.log(`5xx from the throw ${rows.filter((r) => r.t >= 0 && r.status >= 500).length} of ${rows.filter((r) => r.t >= 0).length}`);
