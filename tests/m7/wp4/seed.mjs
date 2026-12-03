// BF-62's seed on graft-m7w4 (`tests/m7/results/m7-wp4-bf62.md`), through a test-faults edge's `/_bed/identity` as the
// operator, as tests/m7/wp11/seed.mjs does: user `m7w` with a PAT and its repository `m7w/bf62` (REST create, so it
// has settings). Then, through the API as m7w: a first commit on main holding the files the agent refs touch; three
// pre-seed agent refs under `refs/heads/graftyard/<x>/work` (`RUN_PREFIX`: a user's push there is agentish, so it
// writes a `PathSet` once 32.8 and 32.14 are enabled), two overlapping on src/core/, with an open pull request each;
// a webhook on issues, issue_comment and pull_request to the hook sink; `graftyard-insights` installed on the
// repository; and issues #1..#ISSUES, so the seeded comment rows' issues exist. Idempotent where it can be.
// Writes <out>/seed.json and <out>/m7w.pat (0600); never prints a token.
//   node tests/m7/wp4/seed.mjs <edge> <bed token file> <out dir> <hook sink url> <app-ids file> <apps-register.request.json>
import { createHash, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [EDGE, BEDFILE, OUT, SINK, IDS, REG] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const ID = 7400001, LOGIN = "m7w", NAME = "bf62", R = `${LOGIN}/${NAME}`;
const INST = 7490001;
const ISSUES = Number(process.env.ISSUES ?? 200);
const AGENTS = [["a1", "src/core/engine.rs"], ["a2", "src/core/engine.rs"], ["a3", "docs/guide.md"]];

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function token() {
  const A = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  let s = "";
  while (s.length < 30) for (const b of randomBytes(32)) if (b < 248 && s.length < 30) s += A[b % 62];
  let crc = 0xffffffff;
  for (const c of Buffer.from(s)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A[v % 62]; v = Math.floor(v / 62); }
  return `ghp_${s}${tail.join("")}`;
}
async function commit(chain, op, ...allowed) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/_bed/identity`, { method: "POST", headers: { "x-bed-token": BED },
      body: JSON.stringify({ chain, create: /^(names|tokens):/.test(chain), cmd: { cred: OP, op } }), signal: AbortSignal.timeout(120_000) });
    const t = await r.text();
    let v; try { v = JSON.parse(t); } catch { v = null; }
    if (!v?.outcome && i < 3) { await sleep(3000 * (i + 1)); continue; }
    const why = v?.outcome?.refused?.err ?? `${r.status} ${t.slice(0, 300)}`;
    if (!v?.outcome?.ok && !allowed.some((a) => String(why).startsWith(a))) throw new Error(`${chain} ${Object.keys(op)[0]}: ${why}`);
    return v.outcome;
  }
}
mkdirSync(OUT, { recursive: true });
const patPath = `${OUT}/${LOGIN}.pat`;
await commit(`names:${shard("graftyard/names/account/", be64(ID))}`, { PutAccount: { id: ID, suspended: false, sessions_not_before: 0 } });
await commit(`names:${shard("graftyard/names/account/", be64(ID))}`, { InitPlacement: { owner: ID, record: TRI } }, "RecordExists");
await commit(`names:${shard("graftyard/names/login/", Buffer.from(LOGIN))}`, { ClaimLogin: { login: LOGIN, kind: "User", account: ID } }, "Taken");
await commit(`names:${shard("graftyard/names/account/", be64(ID))}`, { SetAccountLogin: { account: ID, login: LOGIN } });
await commit(`authz:${ID}`, { Open: { kind: "User", enterprise: null } }, "AlreadyOpened");
await commit(`identity:${ID}`, { Create: { login: LOGIN, kind: "User", created: Date.now() } }, "AlreadyCreated");
if (!existsSync(patPath)) {
  const text = token();
  const h = createHash("sha256").update("graftyard/token/").update(text.slice(4, 34)).digest();
  await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: ID, scopes: 1, expires: null } });
  await commit(`identity:${ID}`, { AddCredential: { credential: { Token: { hash: [...h], kind: "Pat" } }, title: "bf62 PAT" } });
  writeFileSync(patPath, text, { mode: 0o600 });
}
const PAT = readFileSync(patPath, "utf8").trim();
console.log(`${LOGIN} = ${ID}`);

async function api(method, path, body) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/api/v3${path}`, { method, headers: { authorization: `token ${PAT}`, accept: "application/vnd.github+json",
      "content-type": "application/json", "user-agent": "graftyard-m7w4" }, body: body && JSON.stringify(body), signal: AbortSignal.timeout(120_000) });
    const t = await r.text();
    if (r.status >= 500 && i < 4) { await sleep(3000 * (i + 1)); continue; }
    let b; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 200); }
    return { status: r.status, body: b };
  }
}
let repo = (await api("GET", `/repos/${R}`)).body?.id;
if (!repo) {
  const made = await api("POST", "/user/repos", { name: NAME, private: true });
  if (made.status !== 201) throw new Error(`create: ${made.status} ${JSON.stringify(made.body).slice(0, 200)}`);
  repo = made.body.id;
}
console.log(`${R} = repo:${repo}`);

// git with a credential helper reading a 0600 file.
const dir = mkdtempSync(join(tmpdir(), "m7w4-git-"));
writeFileSync(join(dir, ".tok"), PAT, { mode: 0o600 });
writeFileSync(join(dir, ".cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${dir}/.tok")"\n`, { mode: 0o700 });
const wt = join(dir, "wt");
const git = (args, cwd = wt) => execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${dir}/.cred.sh`,
  "-c", "user.name=m7w", "-c", "user.email=m7w@bf62.example", ...args], { cwd, stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, GIT_TERMINAL_PROMPT: "0" } }).toString();
const url = `${EDGE}/${R}.git`;
const heads = git(["ls-remote", url], dir);
if (!heads.includes("refs/heads/main")) {
  git(["init", "-q", "-b", "main", wt], dir);
  for (const [, f] of AGENTS) { mkdirSync(join(wt, f, ".."), { recursive: true }); writeFileSync(join(wt, f), `// ${f}\n`); }
  writeFileSync(join(wt, "README.md"), "BF-62 scaled split\n");
  git(["add", "-A"]); git(["commit", "-q", "-m", "BF-62 base"]); git(["push", "-q", url, "main"]);
} else git(["clone", "-q", url, wt], dir);
console.log("main pushed");

const agents = {};
for (const [x, f] of AGENTS) {
  const ref = `graftyard/${x}/work`;
  if (!heads.includes(`refs/heads/${ref}`)) {
    git(["checkout", "-q", "-B", x, "main"]);
    writeFileSync(join(wt, f), `// ${f}\n// ${x}'s change\n`);
    git(["commit", "-q", "-am", `${x}: ${f}`]); git(["push", "-q", url, `HEAD:refs/heads/${ref}`]);
  }
  const open = (await api("GET", `/repos/${R}/pulls?state=open&head=${LOGIN}:${encodeURIComponent(ref)}`)).body;
  let n = Array.isArray(open) && open[0]?.number;
  if (!n) {
    const p = await api("POST", `/repos/${R}/pulls`, { title: `${x}: ${f}`, head: ref, base: "main" });
    if (p.status !== 201) throw new Error(`PR ${ref}: ${p.status} ${JSON.stringify(p.body).slice(0, 200)}`);
    n = p.body.number;
  }
  agents[x] = { ref: `refs/heads/${ref}`, file: f, pr: n };
  console.log(`${ref}: PR #${n}`);
}

const hooks = (await api("GET", `/repos/${R}/hooks`)).body;
let hook = Array.isArray(hooks) && hooks.find((h) => h.config?.url?.startsWith(SINK))?.id;
if (!hook) {
  const h = await api("POST", `/repos/${R}/hooks`, { config: { url: `${SINK}/h/1`, content_type: "json" }, events: ["issues", "issue_comment", "pull_request"] });
  if (h.status !== 201) throw new Error(`hook: ${h.status} ${JSON.stringify(h.body).slice(0, 200)}`);
  hook = h.body.id;
}
console.log(`hook ${hook}`);

const app = Number(/graftyard-insights (\d+)/.exec(readFileSync(IDS, "utf8"))?.[1]);
const perms = JSON.parse(readFileSync(REG, "utf8")).find((r) => r.op.startsWith("PutApp") && r.cmd.op.PutApp.record.id === app).cmd.op.PutApp.record.permissions;
await commit(`names:${shard("graftyard/names/installation/", be64(INST))}`, { RegisterInstallation: { id: INST, app, owner: ID } }, "Exists", "Taken");
await commit(`authz:${ID}`, { Install: { id: INST, row: { app, repos: { Selected: [repo] }, permissions: perms }, app_owner: 1 } }, "Exists");
console.log(`graftyard-insights ${app} installed as ${INST}`);

// Issues up to #ISSUES (the agent PRs took the first numbers).
let have = Math.max(...Object.values(agents).map((a) => a.pr));
const last = (await api("GET", `/repos/${R}/issues?state=all&per_page=1`)).body;
if (Array.isArray(last) && last[0]) have = Math.max(have, last[0].number);
for (let n = have + 1; n <= ISSUES; n++) {
  const r = await api("POST", `/repos/${R}/issues`, { title: `issue ${n}`, body: `seeded issue ${n}` });
  if (r.status !== 201) throw new Error(`issue ${n}: ${r.status} ${JSON.stringify(r.body).slice(0, 200)}`);
  if (n % 50 === 0) console.log(`issue #${r.body.number}`);
}
writeFileSync(`${OUT}/seed.json`, JSON.stringify({ login: LOGIN, account: ID, repo, name: R, agents, hook, app, installation: INST, issues: ISSUES }, null, 1), { mode: 0o600 });
console.log(`seeded ${R}`);
