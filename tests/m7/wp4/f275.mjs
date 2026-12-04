// F275's routes on graft-m7w4 (`tests/m7/results/m7-wp4-bf62.md`): each route that answered 503 on the 422 MB tier in
// the first run, TRIES times in a row through the edge as m7w, with each try's status and time. Appends one line per
// route to <row>/f275.jsonl, tagged with LABEL (such as `small` or `seeded`).
//   node tests/m7/wp4/f275.mjs <label> [TRIES=5]
import { execFileSync } from "node:child_process";
import { unlinkSync, writeFileSync } from "node:fs";
import { EDGE, ROW, api, log, row, seed } from "./lib.mjs";

const [label, n] = process.argv.slice(2);
const TRIES = Number(n ?? 5);
const R = seed.name, V3 = `/api/v3/repos/${R}`, V1 = `/api/graftyard/v1/repos/${R}`;
// The shas through git's ref advertisement, since `GET git/ref` itself is one of the routes probed.
const cred = `${ROW}/.f275-cred.sh`;
writeFileSync(cred, `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${ROW}/m7w.pat")"\n`, { mode: 0o700 });
const refs = Object.fromEntries(execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${cred}`, "ls-remote", `${EDGE}/${R}.git`],
  { env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, encoding: "utf8" }).trim().split("\n").map((l) => l.split("\t").reverse()));
unlinkSync(cred);
const head = refs[seed.agents.a1.ref], main = refs["refs/heads/main"];
const tag = `${label}-${Date.now().toString(36)}`;
const routes = [
  ["POST issues/{n}/comments", (i) => api("POST", `${V3}/issues/5/comments`, { body: `f275 ${tag} ${i}` })],
  ["POST issues", (i) => api("POST", `${V3}/issues`, { title: `f275 ${tag} ${i}` })],
  ["POST releases", (i) => api("POST", `${V3}/releases`, { tag_name: `f275-${tag}-${i}`, target_commitish: "main", name: `f275 ${tag} ${i}` })],
  ["POST git/refs", (i) => api("POST", `${V3}/git/refs`, { ref: `refs/heads/f275/${tag}-${i}`, sha: main })],
  ["GET git/ref/{ref}", () => api("GET", `${V3}/git/ref/heads/main`)],
  ["GET activity", () => api("GET", `${V1}/activity?wait=0`)],
  ["GET issues/{n}", () => api("GET", `${V3}/issues/5`)],
  ["GET issues/{n}/labels", () => api("GET", `${V3}/issues/1/labels`)],
  ["GET commits/{sha}/check-runs", () => api("GET", `${V3}/commits/${head}/check-runs`)],
  ["GET overlaps", () => api("GET", `${V1}/overlaps?paths=${encodeURIComponent("src/**")}`)],
];
for (const [route, call] of routes) {
  const tries = [];
  for (let i = 0; i < TRIES; i++) {
    const r = await call(i);
    tries.push({ status: r.status, ms: r.ms, ...(r.status >= 400 || r.status === 0 ? { msg: String(r.body?.message ?? r.body).slice(0, 240) } : {}) });
  }
  const ms = tries.filter((t) => t.status > 0 && t.status < 400).map((t) => t.ms).sort((a, b) => a - b);
  const v = { label, at: new Date().toISOString(), route, statuses: tries.map((t) => t.status), ok: ms.length, of: TRIES,
    medianMs: ms.length ? ms[Math.floor((ms.length - 1) / 2)] : null, maxMs: ms.at(-1) ?? null, errors: tries.filter((t) => t.msg).map((t) => t.msg) };
  row(`${ROW}/f275.jsonl`, v);
  log(`${route}: ${v.statuses.join(" ")} median ${v.medianMs} ms max ${v.maxMs} ms ${v.errors[0] ?? ""}`);
}
