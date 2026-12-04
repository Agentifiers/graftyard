// F310 on graft-m7w4 (`decisions/OPEN-QUESTIONS.md`): which edge routes read a repository's whole tiers. Each route of
// BF-62's split load (`row.mjs split`) is sent ROUNDS times, one request at a time, and every voter's `readsBy` from
// `/stats` is read before and after each request: a route that read the whole tiers moves a `rows:` count (a dump,
// `rows:index:f` on a follower), and one that read narrowly moves only its selector (`rows.write`, `rows.access`,
// `rows.api`). Run with no other load. One JSON line per route to <row>/f310.jsonl, then a table.
//   node tests/m7/wp4/f310.mjs [ROUNDS=3]
import { execFileSync } from "node:child_process";
import { unlinkSync, writeFileSync } from "node:fs";
import { EDGE, ROW, api, log, row, seed, voter } from "./lib.mjs";

const C = `repo:${seed.repo}`, R = seed.name, V3 = `/api/v3/repos/${R}`;
const ROUNDS = Number(process.argv[2] ?? 3);
const cred = `${ROW}/.f310-cred.sh`;
writeFileSync(cred, `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${ROW}/m7w.pat")"\n`, { mode: 0o700 });
const mainSha = execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${cred}`, "ls-remote", `${EDGE}/${R}.git`, "refs/heads/main"],
  { env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, encoding: "utf8" }).split("\t")[0];
unlinkSync(cred);

const readsBy = async () => {
  const out = {};
  for (const s of [0, 1, 2]) {
    const v = (await voter(C, s, "/stats", undefined, 60_000)).v;
    for (const [k, n] of Object.entries(v.readsBy ?? {})) out[`${s}:${k}`] = n;
  }
  return out;
};
const diff = (a, b) => {
  const d = {};
  for (const [k, n] of Object.entries(b)) if (n !== (a[k] ?? 0)) d[k] = n - (a[k] ?? 0);
  return d;
};
// Kinds by selector, all sites together; `rows` alone is a whole-tier dump.
const kinds = (d) => {
  const o = {};
  for (const [k, n] of Object.entries(d)) {
    const kind = k.split(":")[1];
    o[kind] = (o[kind] ?? 0) + n;
  }
  return o;
};

let k = 0;
const tree = async () => (await api("POST", `${V3}/git/trees`, { base_tree: mainSha, tree: [{ path: `f310/${k}.txt`, mode: "100644", type: "blob", content: `${k}\n` }] }));
const routes = {
  "POST issues/{n}/comments": () => api("POST", `${V3}/issues/${4 + k}/comments`, { body: `f310 ${k}` }),
  "POST issues": () => api("POST", `${V3}/issues`, { title: `f310 ${k}`, body: "f310" }),
  "POST releases": () => api("POST", `${V3}/releases`, { tag_name: `f310-${k}-${Date.now()}`, target_commitish: "main", name: `f310 ${k}` }),
  "POST git/refs": () => api("POST", `${V3}/git/refs`, { ref: `refs/heads/f310/r${k}-${Date.now()}`, sha: mainSha }),
  "POST git/trees": tree,
  "POST git/commits": async () => {
    const t = await tree();
    return api("POST", `${V3}/git/commits`, { message: `f310 ${k}`, tree: t.body?.sha ?? mainSha, parents: [mainSha] });
  },
  "PATCH git/refs/{ref}": async () => {
    const b = `f310/p${k}-${Date.now()}`;
    await api("POST", `${V3}/git/refs`, { ref: `refs/heads/${b}`, sha: mainSha });
    return api("PATCH", `${V3}/git/refs/heads/${b}`, { sha: mainSha, force: true });
  },
  "POST pulls": async () => {
    const b = `f310/pr${k}-${Date.now()}`;
    await api("POST", `${V3}/git/refs`, { ref: `refs/heads/${b}`, sha: mainSha });
    return api("POST", `${V3}/pulls`, { title: b, head: b, base: "main" });
  },
  "GET issues/{n}": () => api("GET", `${V3}/issues/1`),
  "GET git/ref/{ref}": () => api("GET", `${V3}/git/ref/heads/main`),
};
const table = [];
for (const [name, send] of Object.entries(routes)) {
  const per = [];
  for (let i = 0; i < ROUNDS; i++, k++) {
    const a = await readsBy();
    const r = await send();
    const d = diff(a, await readsBy());
    per.push({ status: r.status, reads: kinds(d), bySite: d });
  }
  const whole = per.filter((p) => (p.reads.rows ?? 0) > 0).length;
  const v = { route: name, statuses: per.map((p) => p.status), whole: `${whole} of ${per.length}`, reads: per.map((p) => p.reads) };
  row(`${ROW}/f310.jsonl`, { at: new Date().toISOString(), ...v, bySite: per.map((p) => p.bySite) });
  table.push(v);
  log(JSON.stringify(v));
}
