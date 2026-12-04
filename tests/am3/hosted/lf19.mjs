// LF-19 on graft-m4a (`build/BUILD-PLAN.md`, AM3-WP6; plan in `tests/am3/results/am3-wp6.md`, "LF-19 hosted plan"):
// the cells. `tests/am3/hosted/lf19.sh` runs the days, the agents half, the rotation's signed entries and the teardown,
// and calls this for each cell.
//
//   node tests/am3/hosted/lf19.mjs <cell> <out dir> <tag> [args]
//
// Cells:
//   repos      m3org/lf19-<tag> (the row's base), m3org/lf19f-<tag> with `.github/agents/graftyard.yml` `test: exit 1`,
//              and m3org/lf19p-<tag> with `test: true` (the control), each created with a first commit
//   assign     cell 1: on an issue each, `suggestedActors(capabilities: [CAN_BE_ASSIGNED])` then
//              `replaceActorsForAssignable` with `actorLogins: ["graftyard-agent[bot]"]` and an empty `agentAssignment`,
//              over GraphQL with `fetch`; the same two through `gh api graphql` (F190); REST `POST .../assignees`. Each
//              must commit and start a task (the issue's task, read through `GET .../tasks?issue_number=`)
//   task <repo> <label>                 a prompt-only task by m3-admin; prints {id, prefix}
//   hold <repo> <id> | release <repo> <id>   `refs/heads/hold/<id>` on <repo>, created or deleted by m3-admin
//   state <repo> <id>                   the task's state from the API
//   pushes <repo> <id>                  the commits on `refs/heads/graftyard/<id>/work` with their messages
//   tests      cell 4: a task on lf19f (fails its tests) and on lf19p (the control), followed to their ends
//   caps       cell 5: three held tasks on lf19-<tag>; reads every 10 s for 3 minutes that at most two run and the
//              third stays queued, then releases one and waits for the third to start
//   audit <since ms> <task> <session>    cell 3: the R2 sink's `git.push` rows of the row's base since <since>
//   teardown   the row's repositories deleted
//
// No token is printed (`lib.mjs`'s `scan`).
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { EDGE, HOST, Git, api, log, sleep, tokens, secret } from "../../am1/hosted/lib.mjs";

const [cell, out, tag, ...args] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const admin = tokens.admin;
const BASE = `lf19-${tag}`, FAIL = `lf19f-${tag}`, PASS = `lf19p-${tag}`;
const V1 = (r) => `/api/graftyard/v1/repos/m3org/${r}`;
const rows = `${out}/${cell}.jsonl`;
const ev = (v) => { appendFileSync(rows, JSON.stringify({ t: Date.now(), ...v }) + "\n"); log(JSON.stringify(v)); };
const fails = [];
const check = (ok, what, detail = {}) => { ev({ check: what, ok, ...detail }); if (!ok) fails.push(what); };
const verdict = () => { console.log(`VERDICT ${cell} ${fails.length ? "FAIL" : "PASS"} ${fails.join("; ")}`); process.exit(fails.length ? 1 : 0); };
const gql = (query, variables) => api("POST", "/api/graphql", admin, { query, variables });
const short = (v) => JSON.stringify(v ?? null).slice(0, 300);
const FINAL = ["completed", "failed", "cancelled", "timed_out"];

async function state(repo, id) { return (await api("GET", `${V1(repo)}/tasks/${id}`, admin)).body?.state; }
async function until(f, ms, every = 5000) {
  const t = Date.now();
  for (;;) { const v = await f(); if (v) return v; if (Date.now() - t > ms) return null; await sleep(every); }
}
function adminGit(repo) {
  const g = new Git(`m3org/${repo}`).as(admin);
  g.run(["init", "-q", g.wt], g.dir);
  return g;
}
async function task(repo, label) {
  const r = await api("POST", `${V1(repo)}/tasks`, admin, { prompt: `LF-19 ${label}`, summary: `lf19 ${label}` });
  if (r.status !== 201) throw new Error(`task ${label}: ${r.status} ${short(r.body)}`);
  return { id: r.body.id, prefix: r.body.prefix };
}
function hold(repo, id, on) {
  const g = adminGit(repo);
  if (on) {
    const f = g.run(["fetch", "-q", g.url, "refs/heads/main"]);
    const p = g.run(["push", "-q", g.url, `FETCH_HEAD:refs/heads/hold/${id}`]);
    if (!f.ok || !p.ok) throw new Error(`hold ${id}: ${f.out}${p.out}`);
  } else {
    const p = g.run(["push", "-q", g.url, `:refs/heads/hold/${id}`]);
    if (!p.ok) throw new Error(`release ${id}: ${p.out}`);
  }
}
function pushes(repo, id) {
  const g = adminGit(repo);
  const f = g.run(["fetch", "-q", g.url, `+refs/heads/graftyard/${id}/work:refs/w`]);
  if (!f.ok) return [];
  return g.run(["log", "--format=%H %s", "refs/w"]).out.trim().split("\n").filter((l) => l.includes(" by "));
}

if (cell === "repos") {
  for (const [name, test] of [[BASE, null], [FAIL, "exit 1"], [PASS, "true"]]) {
    const r = await api("POST", "/api/v3/orgs/m3org/repos", admin, { name, private: true, auto_init: true });
    ev({ create: name, status: r.status });
    if (r.status !== 201) process.exit(1);
    if (test) {
      // The test file goes on main as m3-admin, a writer: `.github/agents/**` is protected from agents only.
      const g = new Git(`m3org/${name}`).as(admin);
      let c = g.clone();
      for (let i = 0; !c.ok && i < 5; i++) { await sleep(3000); c = g.clone(); }
      mkdirSync(`${g.wt}/.github/agents`, { recursive: true });
      writeFileSync(`${g.wt}/.github/agents/graftyard.yml`, `test: ${test}\n`);
      g.run(["add", "."]); g.run(["commit", "-qm", `LF-19: test: ${test}`]);
      const p = g.run(["push", "-q", "origin", "HEAD:refs/heads/main"]);
      ev({ testfile: name, test, push: p.ok, out: p.ok ? undefined : p.out.slice(-200) });
      if (!p.ok) process.exit(1);
    }
  }
} else if (cell === "task") {
  console.log(JSON.stringify(await task(args[0], args[1])));
} else if (cell === "hold" || cell === "release") {
  hold(args[0], args[1], cell === "hold");
  log(`${cell} hold/${args[1]} on ${args[0]}: ok`);
} else if (cell === "state") {
  console.log(await state(args[0], args[1]));
} else if (cell === "pushes") {
  for (const l of pushes(args[0], args[1])) console.log(l);
} else if (cell === "assign") {
  // Three issues, one per path. Each assignment must commit and start the issue's task: the controller hears
  // `issues.assigned` and creates it (A3 step 3).
  const issue = async (title) => {
    const r = await api("POST", `/api/v3/repos/m3org/${BASE}/issues`, admin, { title, body: "LF-19 cell 1" });
    if (r.status !== 201) throw new Error(`issue: ${r.status} ${short(r.body)}`);
    return { number: r.body.number, node: r.body.node_id };
  };
  const repoId = (await gql(`query { repository(owner: "m3org", name: "${BASE}") { id } }`)).body?.data?.repository?.id;
  const SUGGEST = `query($o: String!, $n: String!) { repository(owner: $o, name: $n) {
    suggestedActors(capabilities: [CAN_BE_ASSIGNED], first: 10) { nodes { __typename login } } } }`;
  const REPLACE = `mutation($i: ReplaceActorsForAssignableInput!) { replaceActorsForAssignable(input: $i) {
    assignable { ... on Issue { number assignedActors(first: 5) { nodes { __typename ... on Bot { login } ... on User { login } } } } } } }`;
  const taskOf = (n) => until(async () => {
    const r = await api("GET", `${V1(BASE)}/tasks?issue_number=${n}`, admin);
    return Array.isArray(r.body) && r.body.length ? r.body[0] : null;
  }, 180_000);
  const results = {};
  // 1. A stock GraphQL client: fetch with the documented query and mutation.
  {
    const s = await gql(SUGGEST, { o: "m3org", n: BASE });
    const nodes = s.body?.data?.repository?.suggestedActors?.nodes ?? [];
    check(nodes.some((x) => x.__typename === "Bot" && /^graftyard-agent/.test(x.login)), "graphql: suggestedActors lists graftyard-agent",
      { status: s.status, nodes: nodes.map((x) => `${x.__typename}:${x.login}`), errors: s.body?.errors });
    const i = await issue("LF-19 assign over GraphQL");
    const r = await gql(REPLACE, { i: { assignableId: i.node, actorLogins: ["graftyard-agent[bot]"], agentAssignment: {} } });
    const got = r.body?.data?.replaceActorsForAssignable?.assignable?.assignedActors?.nodes ?? [];
    check(r.status === 200 && !r.body?.errors && got.some((x) => /^graftyard-agent/.test(x.login ?? "")),
      "graphql: replaceActorsForAssignable assigns the agent", { status: r.status, assigned: got, errors: r.body?.errors });
    const t = await taskOf(i.number);
    check(!!t, "graphql: the assignment starts a task", { issue: i.number, task: t?.id, state: t?.state, requester: t?.requester?.login });
    results.graphql = { issue: i.number, task: t?.id };
  }
  // 2. `gh api graphql` (F190, the lead's ruling): stock gh against the install's host, the token in GH_ENTERPRISE_TOKEN.
  {
    const gh = (q, vars) => {
      const argv = ["api", "graphql", "--hostname", HOST, "-f", `query=${q}`];
      for (const [k, v] of Object.entries(vars)) argv.push(typeof v === "string" ? "-f" : "-F", `${k}=${v}`);
      try {
        return { ok: true, v: JSON.parse(execFileSync("/usr/bin/gh", argv, { env: { ...process.env, GH_ENTERPRISE_TOKEN: admin, GH_HOST: HOST,
          GH_TOKEN: "", GITHUB_TOKEN: "" }, stdio: ["ignore", "pipe", "pipe"], timeout: 60_000 }).toString()) };
      } catch (e) { return { ok: false, v: `${e.stdout ?? ""}${e.stderr ?? ""}`.slice(0, 400) }; }
    };
    const s = gh(SUGGEST, { o: "m3org", n: BASE });
    const nodes = s.v?.data?.repository?.suggestedActors?.nodes ?? [];
    check(s.ok && nodes.some((x) => x.__typename === "Bot" && /^graftyard-agent/.test(x.login)), "gh: suggestedActors lists graftyard-agent",
      { ok: s.ok, nodes: nodes.map((x) => `${x.__typename}:${x.login}`), out: s.ok ? undefined : s.v });
    const i = await issue("LF-19 assign with gh");
    const M = `mutation($id: ID!) { replaceActorsForAssignable(input: {assignableId: $id, actorLogins: ["graftyard-agent[bot]"],
      agentAssignment: {}}) { assignable { ... on Issue { number } } } }`;
    const r = gh(M, { id: i.node });
    check(r.ok && !r.v?.errors, "gh: replaceActorsForAssignable", { ok: r.ok, out: r.ok ? r.v?.data : r.v });
    const t = await taskOf(i.number);
    check(!!t, "gh: the assignment starts a task", { issue: i.number, task: t?.id, state: t?.state });
    results.gh = { issue: i.number, task: t?.id };
  }
  // 3. REST.
  {
    const i = await issue("LF-19 assign over REST");
    const r = await api("POST", `/api/v3/repos/m3org/${BASE}/issues/${i.number}/assignees`, admin, { assignees: ["graftyard-agent[bot]"] });
    check(r.status === 201 && (r.body?.assignees ?? []).some((a) => /^graftyard-agent/.test(a.login)), "rest: POST assignees assigns the agent",
      { status: r.status, assignees: (r.body?.assignees ?? []).map((a) => a.login) });
    const t = await taskOf(i.number);
    check(!!t, "rest: the assignment starts a task", { issue: i.number, task: t?.id, state: t?.state });
    results.rest = { issue: i.number, task: t?.id };
  }
  writeFileSync(`${out}/assign.json`, JSON.stringify({ repo: repoId, ...results }, null, 1));
  verdict();
} else if (cell === "tests") {
  // Cell 4: the harness tests each commit with the base's `test:` command and reports it; the box refuses an untested
  // or failed push. On lf19f no ref under the task's prefix may move; on lf19p the control pushes.
  const f = await task(FAIL, "failing tests");
  const p = await task(PASS, "passing tests");
  ev({ tasks: { fail: f.id, pass: p.id } });
  const fend = await until(async () => { const s = await state(FAIL, f.id); return FINAL.includes(s) ? s : null; }, 15 * 60_000, 10_000);
  const fp = pushes(FAIL, f.id);
  check(fp.length === 0, "the failing task's push is refused: no ref under its prefix moved", { state: fend, commits: fp.length });
  check(fend === "failed", "the failing task ends failed", { state: fend });
  const pp = await until(async () => { const c = pushes(PASS, p.id); return c.length ? c : null; }, 15 * 60_000, 10_000);
  check(!!pp, "the control (test: true) pushes", { commits: pp?.length ?? 0 });
  writeFileSync(`${out}/tests.json`, JSON.stringify({ fail: f, pass: p, failEnd: fend, controlCommits: pp?.length ?? 0 }));
  verdict();
} else if (cell === "caps") {
  // Cell 5: three held tasks on an org capped at 2. Hold before the box starts so no task ends early.
  const ts = [];
  for (const l of ["A", "B", "C"]) {
    const t = await task(BASE, `cap ${l}`);
    hold(BASE, t.id, true);
    ts.push({ label: l, ...t });
    ev({ created: l, id: t.id });
  }
  const read = async () => Promise.all(ts.map(async (t) => [t.label, await state(BASE, t.id)]));
  let maxRun = 0, sawTwo = false, queued = null;
  for (let i = 0; i < 24; i++) {
    const s = await read();
    const run = s.filter(([, x]) => x === "in_progress").length;
    maxRun = Math.max(maxRun, run);
    if (run === 2) { sawTwo = true; queued = s.find(([, x]) => x === "queued")?.[0] ?? queued; }
    ev({ read: i, states: Object.fromEntries(s) });
    await sleep(10_000);
  }
  check(sawTwo, "two of three run", { maxRun });
  check(maxRun <= 2, "at no read do three run", { maxRun });
  check(!!queued, "the third stays queued", { queued });
  // Release one running task; the queued one must then start.
  const s = await read();
  const done = ts.find((t) => s.find(([l, x]) => l === t.label && x === "in_progress"));
  hold(BASE, done.id, false);
  ev({ released: done.label });
  const third = ts.find((t) => t.label === queued);
  let after = maxRun;
  const started = await until(async () => {
    const r = await read();
    after = Math.max(after, r.filter(([, x]) => x === "in_progress").length);
    ev({ after: Object.fromEntries(r) });
    return r.find(([l, x]) => l === queued && x === "in_progress") ? true : null;
  }, 6 * 60_000, 10_000);
  check(!!started, "the queued task starts once one is released", { third: third?.id });
  check(after <= 2, "still never three running", { maxAfter: after });
  writeFileSync(`${out}/caps.json`, JSON.stringify(ts));
  // Every hold released at the end, so the next cell has the org's two slots.
  for (const t of ts) { try { hold(BASE, t.id, false); } catch {} }
  verdict();
} else if (cell === "audit") {
  // Cell 3: the sink's rows for the base's pushes since <since>; the held task's push must carry the four fields.
  const [since, taskId, session] = args;
  const BUCKET = "graft-m4a-audit";
  const read = new Map();
  const wrangler = (...a) => execFileSync("npx", ["--prefix", "tests/m0", "wrangler", ...a], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 1 << 30 });
  const sinkRows = async () => {
    const list = await fetch(`https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets/${BUCKET}/objects?prefix=audit/&per_page=1000`,
      { headers: { authorization: `Bearer ${process.env.CLOUDFLARE_API_TOKEN}` } }).then((r) => r.json());
    const rs = [];
    for (const o of (list.result ?? []).filter((o) => Date.parse(o.last_modified) >= Number(since) - 60_000)) {
      if (!read.has(o.key)) read.set(o.key, wrangler("r2", "object", "get", `${BUCKET}/${o.key}`, "--remote", "--pipe"));
      for (const l of read.get(o.key).split("\n").filter(Boolean)) rs.push(JSON.parse(l));
    }
    return rs;
  };
  const ref = `refs/heads/graftyard/${taskId}/work`;
  let got = [];
  for (let i = 0; i < 30; i++) {
    const rs = await sinkRows();
    got = rs.filter((r) => r.action === "git.push" && (r.fields?.refs ?? []).includes(ref));
    log(`sink: ${rs.length} rows since the start, ${got.length} git.push rows on ${ref}`);
    if (got.length) break;
    await sleep(20_000);
  }
  for (const r of got) ev({ row: r });
  const r = got[0]?.fields ?? {};
  check(got.length > 0, "a git.push row for the task's push", { rows: got.length });
  check(r.actor_is_agent === true, "actor_is_agent true", { v: r.actor_is_agent });
  check(r.actor_is_bot === true, "actor_is_bot true", { v: r.actor_is_bot });
  check(r.agent_session_id === session, "agent_session_id is the task's session", { v: r.agent_session_id, want: session });
  check(r.programmatic_access_type === "GitHub App server-to-server token", "programmatic_access_type", { v: r.programmatic_access_type });
  verdict();
} else if (cell === "teardown") {
  for (const name of [BASE, FAIL, PASS]) {
    const d = await api("DELETE", `/api/v3/repos/m3org/${name}`, admin);
    ev({ delete: name, status: d.status });
  }
} else {
  console.error("cell: repos assign task hold release state pushes tests caps audit teardown");
  process.exit(2);
}
