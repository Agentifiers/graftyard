// BF-79 and the fork-mode lines on graft-m4a (`tests/am3/results/fork-hosted-plan.md`), through graft-m4a-edge. The
// agents half is up first (`tests/am3/hosted/fork-row.sh agents`); the harness pushes to the workspace fork when the
// router lets it read `<owner>-agents/<name>` (`tests/am3/hosted/kill/harness.py`), then holds while
// `refs/heads/hold/<task>` exists on the base.
//
//   node tests/am3/hosted/fork.mjs <line> <out dir> <repo name>
//
// Lines:
//   repo      m3org/<name> with history (main plus 4 branches and a tag), and m3org-agents set up: the workspace org
//             (FORK_ORG), m3-admin its admin, graftyard-workspace installed there (INST.ws_org)
//   reader    m3-fork, a second user owning BF-79's user forks, with a PAT; a second network's root m3org/<name>-x
//   big       F200: m3org/<name>-big with 1,001 branches, forked; the fork never reaches Genesis (finisher refuses)
//   forks     BF-79 a: 10 forks of m3org/<name> into m3-fork, each its own name; 202 fork:true parent, forks_count,
//             no pack under the fork's own network prefix in any site's bucket, a clone of each fork equals the base
//   stopped   BF-79 c: one fork create with `x-graft-kill: after_fork`; Genesis through the finisher alone
//   cross     BF-79 d: a pull request on the base whose head is <name>-x (another network): 422
//   lf9 | b036 | a3 | a3inrepo | l012      the fork-mode lines (see each)
//   teardown  forks and repositories deleted, the org's mode back to in_repo
// Each appends JSON rows to <out>/<line>.jsonl and prints `VERDICT <line> PASS|FAIL|INCOMPLETE <why>`. No token is
// printed (`lib.mjs`'s `scan`). Tokens of graftyard-agent and graftyard-workspace come from the probe's `/mint`.
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { Git, OP, accountShard, api, be64, ghs, log, loginShard, must, pat, secret, sleep, state, tokens } from "../../am1/hosted/lib.mjs";
import { createHash } from "node:crypto";

const [line, out, name] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const R = `m3org/${name}`, V3 = `/api/v3/repos/${R}`, V1 = `/api/graftyard/v1/repos/${R}`;
const WS = `m3org-agents/${name}`;
const admin = tokens.admin, member = tokens.member;
const ORG = state.org, ADMIN_ID = state.admin;
const FORK_ORG = { id: 7100021, login: "m3org-agents" };
const FORKER = { id: 7100022, login: "m3-fork" };
// graftyard-agent and graftyard-workspace on m3org (kill.mjs), and graftyard-workspace on m3org-agents.
const INST = { agent: 7190003, workspace: 7190004, ws_org: 7190005 };
const AGENT_APP = 3801088, WS_APP = 3866624;
const BOT_LOGIN = "graftyard-agent[bot]";
const N = Number(process.env.FORK_N ?? 100);
const FORKS = Number(process.env.FORKS ?? 10);
const K = `${process.env.HOME}/.graft-m4a/kill`;
const FORKER_FILE = `${K}/forker.token`;
const rows = join(out, `${line}.jsonl`);
const ev = (v) => { appendFileSync(rows, JSON.stringify({ t: Date.now(), ...v }) + "\n"); log(JSON.stringify(v)); };
const fails = [], incomplete = [];
const check = (ok, what) => { ev({ check: what, ok }); if (!ok) fails.push(what); };
const gap = (what) => { ev({ incomplete: what }); incomplete.push(what); };
const verdict = () => {
  const v = fails.length ? "FAIL" : incomplete.length ? "INCOMPLETE" : "PASS";
  console.log(`VERDICT ${line} ${v} ${[...fails, ...incomplete.map((x) => `incomplete: ${x}`)].join("; ")}`);
  process.exit(fails.length ? 1 : 0);
};
const count = (xs) => xs.reduce((m, x) => ((m[x] = (m[x] ?? 0) + 1), m), {});
const total = (c) => Object.values(c).reduce((a, b) => a + b, 0);
const short = (s) => String(s ?? "").replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "<task>").replace(/[0-9A-Z]{26}/g, "<id>").replace(/\d{13}/g, "<ms>").slice(0, 90);
const gql = (tok, query, variables) => api("POST", "/api/graphql", tok, { query, variables });
async function until(what, f, ms, every = 5000) {
  const t = Date.now();
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() - t > ms) { ev({ timeout: what, ms }); return null; }
    await sleep(every);
  }
}
const forker = () => (existsSync(FORKER_FILE) ? secret(readFileSync(FORKER_FILE, "utf8").trim()) : null);

// ---- tokens through the probe ----
const PROBE = process.env.PROBE_URL;
async function mint(app, body = {}, installation = INST[app]) {
  const r = await fetch(`${PROBE}/mint`, { method: "POST", signal: AbortSignal.timeout(60_000),
    headers: { "x-probe-token": readFileSync(`${K}/probe.token`, "utf8").trim(), "content-type": "application/json" },
    body: JSON.stringify({ app, installation, body }) });
  const v = await r.json().catch(() => ({ status: r.status, body: null }));
  if (v.status === 201) secret(v.body.token);
  return v;
}
const tok = async (app, body, inst) => { const m = await mint(app, body, inst); if (m.status !== 201) throw new Error(`mint ${app}: ${m.status} ${short(m.body?.message)}`); return m.body.token; };

// ---- tasks ----
const task = async (id, who = admin) => {
  for (let i = 0; ; i++) {
    const r = await api("GET", `${V1}/tasks/${encodeURIComponent(id)}`, who);
    if (r.status === 200 || i >= 4) return r.status === 200 ? r.body : null;
    await sleep(2000);
  }
};
const clone = async (who = admin, repo = R) => {
  const g = new Git(repo).as(who);
  for (let i = 0; !g.clone().ok; i++) { if (i > 10) throw new Error(`clone ${repo}`); await sleep(3000); }
  return g;
};
const hold = async (g, id, on) => {
  g.as(admin);
  const r = on ? g.run(["push", "-q", "origin", `HEAD:refs/heads/hold/${id}`]) : g.run(["push", "-q", "origin", `:refs/heads/hold/${id}`]);
  ev({ hold: id, on, ok: r.ok });
  return r.ok;
};
async function liveTask(g, summary) {
  const r = await api("POST", `${V1}/tasks`, admin, { prompt: `fork row ${summary}`, summary });
  ev({ create: summary, status: r.status, id: r.body?.id, state: r.body?.state });
  if (r.status !== 201) return null;
  const id = r.body.id;
  g.run(["fetch", "-q", "origin"]);
  g.run(["checkout", "-q", "--detach", "origin/main"]);
  await hold(g, id, true);
  const run = await until(`${summary} in_progress`, async () => (await task(id))?.state === "in_progress", 8 * 60_000);
  ev({ live: summary, id, in_progress: !!run });
  return run ? id : null;
}
const endTask = async (g, id) => { if (id) { await hold(g, id, false); ev({ cancel: id, status: (await api("POST", `${V1}/tasks/${encodeURIComponent(id)}/cancel`, admin)).status }); } };
const commitAt = (g, path, k) => {
  g.as(admin);
  g.run(["checkout", "-q", "--detach", "origin/main"]);
  mkdirSync(join(g.wt, path, ".."), { recursive: true });
  writeFileSync(join(g.wt, path), `${k} ${Math.random()}\n`);
  g.run(["add", "-A"]);
  g.run(["commit", "-q", "-m", `fork ${k}`]);
  return g.run(["rev-parse", "HEAD"]).out.trim();
};
const pushResult = (r) => (r.ok ? "accepted" : short(r.out.match(/refused: [^)\n]*/)?.[0] ?? r.out.match(/\(([^)]*)\)/)?.[1] ?? "rejected"));
const repoGet = (full, who = admin) => api("GET", `/api/v3/repos/${full}`, who);
// The repository's chain state from its own leader: `/_bed`-free, as the API answers it (200 once Genesis committed).
const branches = async (full, who) => { const b = await api("GET", `/api/v3/repos/${full}/branches?per_page=100`, who); return b.status === 200 && Array.isArray(b.body) ? b.body.length : 0; };
// Genesis: the fork's chain holds the copied branches. A fork whose create committed but whose chain has no Genesis
// yet reads 200 with no branches (seen in fh1's `big`), so a 200 alone is not Genesis.
const genesis = async (full, who) => (await branches(full, who)) > 0;

// R2 objects under a network's pack prefix in each site's bucket (`R2Key::pack_prefix`).
function packsUnder(network) {
  const sites = JSON.parse(readFileSync(`${process.env.HOME}/.graft-m4a/sites.json`, "utf8"));
  let n = 0;
  for (const s of sites) {
    const u = `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets/${s.bucket}/objects?prefix=pack/${network}/&per_page=10`;
    const v = JSON.parse(execFileSync("curl", ["-s", "-H", `Authorization: Bearer ${process.env.CLOUDFLARE_API_TOKEN}`, u]).toString());
    if (!v.success) throw new Error(`r2 list ${s.bucket}: ${JSON.stringify(v.errors)}`);
    n += v.result.length;
  }
  return n;
}

// An org opened for the row, with m3-admin its admin.
async function openOrg({ id, login }) {
  await must(`names:${accountShard(id)}`, { cred: OP, op: { PutAccount: { id, suspended: false, sessions_not_before: 0 } } });
  await must(`names:${loginShard(login)}`, { cred: OP, op: { ClaimLogin: { login, kind: "Org", account: id } } }, "Taken");
  await must(`names:${accountShard(id)}`, { cred: OP, op: { SetAccountLogin: { account: id, login } } });
  await must(`names:${accountShard(id)}`, { cred: OP, op: { InitPlacement: { owner: id, record: { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 5 } } } }, "RecordExists");
  await must(`authz:${id}`, { cred: OP, op: { Open: { kind: "Org", enterprise: null } } }, "AlreadyOpened");
  await must(`authz:${id}`, { cred: OP, op: { SetMember: { user: ADMIN_ID, role: "Admin" } } });
}
async function openUser({ id, login }) {
  await must(`names:${accountShard(id)}`, { cred: OP, op: { PutAccount: { id, suspended: false, sessions_not_before: 0 } } });
  await must(`names:${loginShard(login)}`, { cred: OP, op: { ClaimLogin: { login, kind: "User", account: id } } }, "Taken");
  await must(`names:${accountShard(id)}`, { cred: OP, op: { SetAccountLogin: { account: id, login } } });
  await must(`names:${accountShard(id)}`, { cred: OP, op: { InitPlacement: { owner: id, record: { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 5 } } } }, "RecordExists");
  await must(`authz:${id}`, { cred: OP, op: { Open: { kind: "User", enterprise: null } } }, "AlreadyOpened");
  await must(`identity:${id}`, { cred: OP, op: { Create: { login, kind: "User", created: Date.now() } } }, "AlreadyCreated");
}
const keyShard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
// The site's webhooks consumer renders a delivery's `workspace` from an owner `Authz` it keeps up to `DIR_FOR_MS`
// (30 s, `workers/site/src/hookseq.rs`), so a task created right after a mode change can be delivered in the old mode
// (fh1's first lf9 task: delivered in-repo 18 s after the PATCH). The line waits past it after a change.
const setMode = async (workspace) => {
  const was = (await api("GET", "/api/graftyard/v1/orgs/m3org/agents", admin)).body?.workspace;
  const r = await api("PATCH", "/api/graftyard/v1/orgs/m3org/agents", admin, { agents_enabled: true, workspace });
  ev({ mode: workspace, was, status: r.status, body: r.body });
  if (was !== workspace) { ev({ wait_for_dir_ms: 45_000 }); await sleep(45_000); }
  return r.status === 200;
};

if (line === "repo") {
  const made = await api("POST", "/api/v3/orgs/m3org/repos", admin, { name, private: false, auto_init: true });
  ev({ create: R, status: made.status, id: made.body?.id });
  if (made.status !== 201) process.exit(1);
  const g = await clone();
  for (let i = 0; i < 3; i++) commitAt(g, `hist/${i}.txt`, `h${i}`), g.run(["push", "-q", "origin", "HEAD:refs/heads/main"]);
  for (let i = 0; i < 4; i++) g.run(["push", "-q", "origin", `HEAD:refs/heads/b${i}`]);
  g.run(["tag", "v1"]); g.run(["push", "-q", "origin", "v1"]);
  ev({ main: g.remoteHead("refs/heads/main"), branches: g.run(["ls-remote", "--heads", "origin"]).out.trim().split("\n").length });
  // The workspace org and graftyard-workspace on it (`controller::workspace`: `<owner>-agents`).
  await openOrg(FORK_ORG);
  const reg = JSON.parse(readFileSync(`${K}/agents/agents-register.request.json`, "utf8"));
  const perms = reg.find((x) => x.op.startsWith("PutApp") && x.cmd.op.PutApp.record.id === WS_APP).cmd.op.PutApp.record.permissions;
  await must(`names:${keyShard("graftyard/names/installation/", be64(INST.ws_org))}`,
    { cred: OP, op: { RegisterInstallation: { id: INST.ws_org, app: WS_APP, owner: FORK_ORG.id } } }, "Exists", "Taken");
  await must(`authz:${FORK_ORG.id}`, { cred: OP, op: { Install: { id: INST.ws_org, row: { app: WS_APP, repos: "All", permissions: perms }, app_owner: 1 } } });
  ev({ ws_org: FORK_ORG.login, installation: INST.ws_org });
} else if (line === "reader") {
  await openUser(FORKER);
  let t = forker();
  if (!t) { t = await pat(FORKER.id, "fork row forker"); writeFileSync(FORKER_FILE, t, { mode: 0o600 }); }
  ev({ forker: (await api("GET", "/api/v3/user", t)).body?.login });
  const x = await api("POST", "/api/v3/orgs/m3org/repos", admin, { name: `${name}-x`, private: false, auto_init: true });
  ev({ other_network: `${R}-x`, status: x.status });
  check(x.status === 201, "the second network's root");
} else if (line === "big") {
  // F200: a base over FORK_REFS_MAX. 1,001 branches in one non-atomic push (one commit, many names), then a fork.
  const big = `${name}-${process.env.BIG ?? "big"}`;
  const made = await api("POST", "/api/v3/orgs/m3org/repos", admin, { name: big, private: false, auto_init: true });
  ev({ create: big, status: made.status });
  const g = await clone(admin, `m3org/${big}`);
  const specs = Array.from({ length: 1001 }, (_, i) => `HEAD:refs/heads/f200/${i}`);
  let pushed = 0;
  for (let i = 0; i < specs.length; i += 250) { const r = g.run(["push", "-q", "origin", ...specs.slice(i, i + 250)]); ev({ push: i, ok: r.ok, err: r.ok ? undefined : short(r.out) }); if (r.ok) pushed += specs.slice(i, i + 250).length; }
  const heads = g.run(["ls-remote", "--heads", "origin"]).out.trim().split("\n").length;
  ev({ heads });
  check(heads > 1000, `the base holds more than 1,000 branches (${heads})`);
  const f = await api("POST", `/api/v3/repos/m3org/${big}/forks`, forker(), {});
  ev({ fork: f.status, full_name: f.body?.full_name, fork_flag: f.body?.fork });
  const full = f.body?.full_name ?? `${FORKER.login}/${big}`;
  // The finisher keeps trying `LifecycleOp::Fork` and is refused `Invalid` until `CREATE_ABORT_AFTER` (600 s), then
  // aborts; the fork never reads 200, and after the abort its name is free.
  // The finisher keeps trying `LifecycleOp::Fork` and is refused `Invalid` until `CREATE_ABORT_AFTER` (600 s), then
  // aborts: the fork never holds a branch, and after the abort it reads 404.
  const seen = [];
  const t0 = Date.now();
  while (Date.now() - t0 < 13 * 60_000) {
    const s = (await repoGet(full, forker())).status, n = s === 200 ? await branches(full, forker()) : 0;
    const k = `${s}/${n}`;
    if (seen.at(-1)?.[1] !== k) seen.push([Math.round((Date.now() - t0) / 1000), k]);
    if (s === 404 && seen.length > 1) break;
    await sleep(30_000);
  }
  ev({ fork_reads: seen });
  check(f.status === 202, "the fork create commits (202)");
  check(!seen.some(([, k]) => !k.endsWith("/0")), "the fork never holds a branch (no Genesis: F200's refusal)");
  check(seen.at(-1)?.[1] === "404/0", "the finisher aborts the create (404 after CREATE_ABORT_AFTER)");
  ev({ delete_base: (await api("DELETE", `/api/v3/repos/m3org/${big}`, admin)).status });
} else if (line === "forks") {
  const base = await repoGet(R);
  const network = base.body?.id;
  const before = base.body?.forks_count;
  const t = forker();
  const results = [];
  for (let i = 0; i < FORKS; i++) {
    const f = await api("POST", `${V3}/forks`, t, { name: `${name}-${process.env.FORK_SET ?? "f"}${i}` });
    const ok = f.status === 202 && f.body?.fork === true && f.body?.parent?.full_name === R;
    results.push({ i, status: f.status, full_name: f.body?.full_name, fork: f.body?.fork, parent: f.body?.parent?.full_name, ok });
    ev(results.at(-1));
  }
  check(results.every((r) => r.ok), `${FORKS} of ${FORKS} forks answer 202 with fork: true and parent ${R}`);
  { const kept = existsSync(join(out, "forks.json")) ? JSON.parse(readFileSync(join(out, "forks.json"), "utf8")) : [];
    writeFileSync(join(out, "forks.json"), JSON.stringify([...new Set([...kept, ...results.map((r) => r.full_name).filter(Boolean)])])); }
  const live = await until("every fork's Genesis", async () => {
    const s = await Promise.all(results.map((r) => genesis(r.full_name, t)));
    return s.every(Boolean) ? s : null;
  }, 5 * 60_000, 10_000);
  check(!!live, "every fork holds the base's branches after its finish");
  const listed = await api("GET", `${V3}/forks?per_page=100`, t);
  const names = new Set((Array.isArray(listed.body) ? listed.body : []).map((x) => x.full_name));
  ev({ forks_list: listed.status, listed: names.size });
  check(results.every((r) => names.has(r.full_name)), `GET ${R}/forks lists all ${FORKS}`);
  const one = await repoGet(results[0].full_name, t);
  ev({ fork_get: { fork: one.body?.fork, parent: one.body?.parent?.full_name ?? null } });
  const after = (await repoGet(R)).body?.forks_count;
  ev({ forks_count: { before, after } });
  // F201: `GET /repos/{o}/{r}` is served by the narrow read (`narrow::rest_serves([])`), which never adds the fork
  // fields, so `forks_count` stays 0 and a fork reads `fork: false` with no `parent` on 7770fa32.
  check(after === (before ?? 0) + FORKS, `forks_count counts each (${before} -> ${after}) [F201]`);
  check(one.body?.fork === true && one.body?.parent?.full_name === R, `a fork's GET reads fork: true and parent ${R} [F201]`);
  const ids = await Promise.all(results.map(async (r) => (await repoGet(r.full_name, t)).body?.id));
  const own = ids.map((id) => ({ id, packs: id ? packsUnder(id) : null }));
  ev({ base_network_packs: packsUnder(network), fork_prefix_packs: own });
  check(own.every((x) => x.packs === 0), "no fork has a pack under its own network prefix (none copied)");
  const main = (await clone(t)).remoteHead("refs/heads/main");
  const heads = [];
  for (const r of results) { const g = await clone(t, r.full_name); heads.push(g.run(["rev-parse", "HEAD"]).out.trim() === main && g.run(["fsck", "--connectivity-only", "--no-progress"]).ok); }
  ev({ clones_match_base: count(heads.map(String)) });
  check(heads.every(Boolean), `${FORKS} fork clones read the base's main and are complete`);
  const kept = existsSync(join(out, "forks.json")) ? JSON.parse(readFileSync(join(out, "forks.json"), "utf8")) : [];
  writeFileSync(join(out, "forks.json"), JSON.stringify([...new Set([...kept, ...results.map((r) => r.full_name)])]));
} else if (line === "stopped") {
  const t = forker();
  const f = await api("POST", `${V3}/forks`, t, { name: `${name}-stopped` }, { "x-graft-kill": "after_fork" });
  ev({ fork: f.status, full_name: f.body?.full_name });
  check(f.status === 202, "the stopped create commits its name (202)");
  const t0 = Date.now();
  const ok = await until("Genesis through the finisher", async () => genesis(f.body?.full_name ?? `${FORKER.login}/${name}-stopped`, t), 11 * 60_000, 15_000);
  ev({ genesis_after_s: ok ? Math.round((Date.now() - t0) / 1000) : null });
  check(!!ok, "the stopped create reaches Genesis through the finisher");
} else if (line === "cross") {
  // BF-79 d: the head names a repository of another network, by headRepositoryId and by gh's owner:branch.
  const base = await gql(admin, "query($o:String!,$n:String!){repository(owner:$o,name:$n){id}}", { o: "m3org", n: name });
  const x = await gql(admin, "query($o:String!,$n:String!){repository(owner:$o,name:$n){id}}", { o: "m3org", n: `${name}-x` });
  const gx = await clone(admin, `${R}-x`);
  commitAt(gx, "x.txt", "x"); gx.run(["push", "-q", "origin", "HEAD:refs/heads/cross"]);
  const m = "mutation($r:ID!,$h:ID!){createPullRequest(input:{repositoryId:$r,headRepositoryId:$h,baseRefName:\"main\",headRefName:\"cross\",title:\"cross\"}){pullRequest{number}}}";
  const out1 = [];
  for (let i = 0; i < 5; i++) { const r = await gql(admin, m, { r: base.body?.data?.repository?.id, h: x.body?.data?.repository?.id }); out1.push(r.body?.data?.createPullRequest?.pullRequest?.number ? "opened" : short(r.body?.errors?.[0]?.message ?? r.status)); }
  // gh's form: `headRefName: "m3org:cross"` names the head by owner, which resolves to m3org/<name> itself's network
  // only when a repository of the base's name exists there; here the owner is the base's own, so it must not open a
  // cross-network head. Both forms are GraphQL, as gh sends them (the install routes no REST pull create).
  ev({ graphql_by_id: count(out1) });
  // GHES answers a head outside the network as a GraphQL error naming it; any other refusal (a 401 from a dep the
  // leader never read, F202) is not this clause's 422.
  const network = (x) => /network/i.test(x);
  check(out1.length === 5 && out1.every(network), `a GraphQL pull request whose head is another network's repository is refused for its network (5 of 5): ${[...new Set(out1)].join("; ")}`);
  ev({ refusals: out1 });
} else if (line === "lf9") {
  // LF-9's fork lines, with the org in fork mode and a live task whose fork exists.
  await setMode("fork");
  const g = await clone();
  const id = await liveTask(g, "lf9 fork");
  check(!!id, "a live fork-mode task");
  if (id) {
    const fork = await until("the workspace fork", async () => (await repoGet(WS)).status === 200, 5 * 60_000);
    check(!!fork, `the workspace fork ${WS} exists`);
    const ag = await tok("agent", { repositories: [name], graftyard_task: id });
    const ws = await tok("workspace", { repositories: [name], graftyard_task: id }, INST.ws_org).catch((e) => (ev({ ws_mint: short(e.message) }), null));
    const a = [], b = [], c = [], d = [];
    const gf = await clone(admin, WS).catch(() => null);
    for (let i = 0; i < N; i++) { commitAt(g, `lf9/a${i}.txt`, `a${i}`); g.as(ag); a.push(pushResult(g.run(["push", "-q", "origin", `HEAD:refs/heads/graftyard/${id}/a${i}`]))); }
    if (gf) for (let i = 0; i < N; i++) { commitAt(g, `lf9/b${i}.txt`, `b${i}`); g.as(ag); b.push(pushResult(g.run(["push", "-q", gf.url, `HEAD:refs/heads/graftyard/${id}/b${i}`]))); }
    if (ws) for (let i = 0; i < N; i++) { commitAt(g, `lf9/c${i}.txt`, `c${i}`); g.as(ws); c.push(pushResult(g.run(["push", "-q", "origin", `HEAD:refs/heads/graftyard/${id}/c${i}`]))); }
    for (let i = 0; i < N; i++) d.push(String((await ghs({ repositories: [name], graftyard_task: id })).status));
    const [ca, cb, cc, cd] = [count(a), count(b), count(c), count(d)];
    ev({ agent_to_base: ca, agent_to_fork: cb, workspace_to_base: cc, third_app: cd });
    check(!ca.accepted && total(ca) === N, `${N} of ${N} graftyard-agent pushes to the base refused`);
    check(!cb.accepted && total(cb) === N, `${N} of ${N} graftyard-agent pushes to the fork refused`);
    check(!cc.accepted && total(cc) === N, `${N} of ${N} graftyard-workspace pushes to the base refused`);
    check(!cd["201"] && total(cd) === N, `${N} of ${N} third-App task mints refused`);
  }
  await endTask(g, id);
} else if (line === "b036") {
  // B0-36's fork push after cancel: the workspace token pushes N times to the fork under the cancelled task's prefix.
  await setMode("fork");
  const g = await clone();
  const id = await liveTask(g, "b036 fork");
  check(!!id, "a live fork-mode task");
  if (id) {
    const ws = await tok("workspace", { repositories: [name], graftyard_task: id }, INST.ws_org);
    const gf = await clone(admin, WS);
    commitAt(g, "b036/live.txt", "live"); g.as(ws);
    const live = pushResult(g.run(["push", "-q", gf.url, `HEAD:refs/heads/graftyard/${id}/live`]));
    ev({ push_while_live: live });
    check(live === "accepted", "the workspace token pushes to the fork while the task is live");
    await endTask(g, id);
    await sleep(3000);
    const after = [];
    for (let i = 0; i < N; i++) { commitAt(g, `b036/c${i}.txt`, `c${i}`); g.as(ws); after.push(pushResult(g.run(["push", "-q", gf.url, `HEAD:refs/heads/graftyard/${id}/c${i}`]))); }
    const c = count(after);
    ev({ fork_push_after_cancel: c });
    check(!c.accepted && total(c) === N, `${N} of ${N} fork pushes after cancel refused`);
  }
} else if (line === "a3" || line === "a3inrepo") {
  // A3 end to end: an issue assigned to the bot; the delivery's mode (the controller's log), the fork, the Shared lease
  // on the base held by graftyard-agent, the draft PR on the base from the fork, and the lease gone after the end.
  const fork = line === "a3";
  await setMode(fork ? "fork" : "in_repo");
  const iss = await api("POST", `${V3}/issues`, admin, { title: `fork row ${line}`, body: "do it" });
  const n = iss.body?.number;
  await api("POST", `${V3}/issues/${n}/assignees`, admin, { assignees: [BOT_LOGIN] });
  const t = await until("the controller's task", async () => {
    const r = await api("GET", `${V1}/tasks?issue_number=${n}&per_page=10`, admin);
    return (Array.isArray(r.body) ? r.body : []).find((x) => x.kind === "graftyard_run");
  }, 8 * 60_000, 2000);
  if (!t) { check(false, "the controller creates the task"); verdict(); }
  const lease = await until("the task's lease", async () => {
    const r = await api("GET", `${V1}/leases?paths=**`, admin);
    return (Array.isArray(r.body) ? r.body : r.body?.leases ?? []).find((l) => l.holder?.session === t.id);
  }, 8 * 60_000, 5000);
  ev({ task: t.id, lease: lease ? { mode: lease.mode, actor: lease.holder?.actor, app_id: lease.holder?.app_id } : null });
  check(lease?.mode === "shared" && lease?.holder?.actor?.id === (fork ? AGENT_APP : WS_APP),
    `the task's Shared lease on the base, held by ${fork ? "graftyard-agent" : "graftyard-workspace"}`);
  const ws = await repoGet(WS);
  ev({ workspace_fork: ws.status, parent: ws.body?.parent?.full_name });
  const listed = await api("GET", `${V3}/forks?per_page=100`, admin);
  const inNet = (Array.isArray(listed.body) ? listed.body : []).some((x) => x.full_name === WS);
  ev({ workspace_listed: inNet });
  if (fork) check(ws.status === 200 && inNet, `the workspace fork ${WS} exists in ${R}'s network`);
  const pr = await until("the draft", async () => {
    const r = await api("GET", `${V3}/pulls?state=all&per_page=50`, admin);
    return (Array.isArray(r.body) ? r.body : []).find((p) => p.head?.ref?.startsWith?.(`graftyard/${t.id}`));
  }, 8 * 60_000, 5000);
  ev({ draft: pr ? { number: pr.number, draft: pr.draft, head_repo: pr.head?.repo?.full_name } : null });
  check(!!pr && pr.draft === true && pr.head?.repo?.full_name === (fork ? WS : R), `the draft PR on the base from ${fork ? WS : R}`);
  const end = await until(`${t.id} final`, async () => { const s = (await task(t.id))?.state; return ["completed", "failed", "cancelled"].includes(s) ? s : null; }, 12 * 60_000, 5000);
  const after = await api("GET", `${V1}/leases?paths=**`, admin);
  const still = (Array.isArray(after.body) ? after.body : after.body?.leases ?? []).some((l) => l.holder?.session === t.id);
  ev({ end, lease_after: still });
  check(end === "completed", `the task completes (${end})`);
  check(!still, "no lease of the task after its end");
  if (!fork) check(ws.status === 404, `no workspace fork in in-repo mode (${ws.status})`);
} else if (line === "l012") {
  // L0-12, the Graftyard-run kind in fork mode: m3-member's Exclusive lease on `l012/<tag>/**`, AgentsExclusive; the
  // live task's graftyard-workspace token pushes N times to the fork under its prefix with paths in the scope.
  await setMode("fork");
  const tag = Date.now().toString(36);
  const g = await clone();
  const pol = await api("PUT", `${V1}/agents/policy`, admin, { leases: "agents_exclusive" });
  // An Exclusive lease needs a live task (`LeaseErr::NoLiveTask`), so m3-member holds it through an external task of
  // m3-ci's, as `inrepo.mjs`'s l012 does; fh2's first try asked with no task and was refused 422.
  const ci = (await ghs({})).body?.token;
  await api("PUT", `/api/graftyard/v1/agents/apps/${state.app}`, admin, { kind: "third_party", confine: "refs/heads/claude/**" });
  const ht = await api("POST", `${V1}/tasks`, ci, { kind: "external", session: `l012h-${tag}`, summary: "fork l012 holder", requester: "m3-member" });
  const held = await api("POST", `${V1}/leases`, member, { paths: [`l012/${tag}/**`], mode: "exclusive", ttl_seconds: 3600, intent: "L0-12 holder" },
    ht.body?.id ? { "x-graftyard-agent-session": ht.body.id } : {});
  ev({ policy: pol.status, holder_task: ht.status, holder_lease: held.status });
  check(pol.status === 200 && held.status === 201, "the policy and the holder's Exclusive lease");
  const id = await liveTask(g, "l012 fork");
  check(!!id, "a live fork-mode task");
  if (id && held.status === 201) {
    const ws = await tok("workspace", { repositories: [name], graftyard_task: id }, INST.ws_org);
    const gf = await clone(admin, WS);
    const pushes = [];
    for (let i = 0; i < N; i++) { commitAt(g, `l012/${tag}/p${i}.txt`, `p${i}`); g.as(ws); pushes.push(pushResult(g.run(["push", "-q", gf.url, `HEAD:refs/heads/graftyard/${id}/p${i}`]))); }
    const cp = count(pushes);
    ev({ pushes: cp });
    check(!cp.accepted && total(cp) === N && Object.keys(cp).every((k) => k.includes("is leased Exclusive")), `${N} of ${N} fork pushes refused naming the base's lease`);
  }
  await endTask(g, id);
  if (ht.body?.id) await api("POST", `${V1}/tasks/${encodeURIComponent(ht.body.id)}/cancel`, ci);
  ev({ policy_back: (await api("PUT", `${V1}/agents/policy`, admin, { leases: "advisory" })).status });
} else if (line === "teardown") {
  const t = forker();
  const names = existsSync(join(out, "forks.json")) ? JSON.parse(readFileSync(join(out, "forks.json"), "utf8")) : [];
  for (const f of [...names, `${FORKER.login}/${name}-stopped`, `${FORKER.login}/${name}-big`, `${FORKER.login}/${name}-big2`]) ev({ delete: f, status: (await api("DELETE", `/api/v3/repos/${f}`, t ?? admin)).status });
  for (const f of [WS, `${R}-x`, `m3org/${name}-big`, `m3org/${name}-big2`, R]) ev({ delete: f, status: (await api("DELETE", `/api/v3/repos/${f}`, admin)).status });
  await setMode("in_repo");
  await must(`authz:${FORK_ORG.id}`, { cred: OP, op: { Uninstall: { id: INST.ws_org } } }, "NotFound");
  ev({ policy: (await api("PUT", `${V1}/agents/policy`, admin, { leases: "advisory" })).status });
  if (t) {
    const h = createHash("sha256").update("graftyard/token/").update(t.slice(4, 34)).digest();
    await must(`tokens:${h.readUInt32BE(0) % 3072}`, { cred: OP, op: { Revoke: { hash: [...h] } } }, "NoToken", "AlreadyRevoked");
    writeFileSync(FORKER_FILE, "", { mode: 0o600 });
    ev({ forker_pat: "revoked" });
  }
} else {
  console.error("line: repo reader big forks stopped cross lf9 b036 a3 a3inrepo l012 teardown");
  process.exit(2);
}
if (!["repo", "teardown"].includes(line)) verdict();
