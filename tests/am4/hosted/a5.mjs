// AM4's combined hosted row on graft-m4a (`build/BUILD-PLAN.md`, AM4-WP2 and AM4-WP4): LF-11's MCP and A5 insights
// flows on an install whose insights key lives only in the install account, and LM-4's A5 and A6 on a seeded
// repository. `tests/am4/hosted/a5-row.sh` runs the days, the Apps and the agents half first.
//
//   node tests/am4/hosted/a5.mjs <line> <out dir> <repo name> [ctrl token file] [controller url]
//
// Lines:
//   install   graftyard-insights (the App `graftyard apps init` registered, ids from <out>/../app-ids or A5_APPS)
//             installed on m3org for <repo name> only, as `RegisterInstallation` and `Install` (kill.mjs's way)
//   repo      m3org/<repo name>, created with a first commit holding pkg/auth/session.go
//   a5        A5: X is a Graftyard-run task whose harness rewrites pkg/auth/session.go on each push and is held live;
//             Y is m3-ci flagged `third_party` with `confine` refs/heads/y/**, an `External` task with its own
//             session, a Shared lease on pkg/auth/**, and a push of the same file on refs/heads/y/a5. The checks:
//             the `graftyard/overlap` check run on Y's head before Y has a pull request, its `external_id`, `/overlaps`'
//             `verdict`, `coordination.overlaps` through graft-mcp, the feed's `verdict`, then Y's pull request with
//             `graftyard_overlaps` under the agent media type and the `agent:` and `overlap:` labels, and X's box: the
//             verdicts delivered to it (`/_controller/box/{task}/status`) and read by its harness
//   a6        A6, after `a5` (its seed file): X's hold released, its session log pushed with a `graftyard/verdict` step
//             (`GET .../tasks/{id}/log`), `provenance.why` and `/provenance` of Y's line naming Y's session, the
//             `graftyard/provenance` check run, and `/_graftyard/sessions/<id>` as JSON
//   teardown  the hold released, X cancelled, m3-ci unflagged, the repository deleted, graftyard-insights uninstalled
//
// Each line appends JSON rows to <out>/<line>.jsonl and prints `VERDICT <line> PASS|FAIL|INCOMPLETE <why>`. No token is
// printed (`lib.mjs`'s `scan`).
import { appendFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { EDGE, Git, OP, api, be64, ghs, log, must, secret, sleep, state, tokens } from "../../am1/hosted/lib.mjs";

const [line, out, name, ctrlFile, ctrlUrl] = process.argv.slice(2);
mkdirSync(out, { recursive: true });
const R = `m3org/${name}`, V3 = `/api/v3/repos/${R}`, V1 = `/api/graftyard/v1/repos/${R}`;
const admin = tokens.admin;
const ORG = 7100001;
// graftyard-insights' installation on m3org: the next id after the agents rows' 7190005 (fork mode's m3org-agents).
const INSIGHTS_INST = 7190006;
const FILE = "pkg/auth/session.go";
const YREF = "refs/heads/y/a5";
const AGENT_MT = "application/vnd.graftyard.agent+json";
const SEED = join(out, "seed.json");
const rows = join(out, `${line}.jsonl`);
const ev = (v) => { appendFileSync(rows, JSON.stringify({ t: Date.now(), ...v }) + "\n"); log(JSON.stringify(v)); };
const fails = [], incomplete = [];
const check = (ok, what, detail = {}) => { ev({ check: what, ok, ...detail }); if (!ok) fails.push(what); };
const gap = (what) => { ev({ incomplete: what }); incomplete.push(what); };
const verdict = () => {
  const v = fails.length ? "FAIL" : incomplete.length ? "INCOMPLETE" : "PASS";
  console.log(`VERDICT ${line} ${v} ${[...fails, ...incomplete.map((x) => `incomplete: ${x}`)].join("; ")}`);
  process.exit(fails.length ? 1 : 0);
};
const keyShard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const short = (s) => String(s ?? "").slice(0, 160);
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
const clone = async (who = admin) => {
  const g = new Git(R).as(who);
  for (let i = 0; !g.clone().ok; i++) { if (i > 10) throw new Error("clone"); await sleep(3000); }
  return g;
};
const hold = (g, id, on) => {
  g.as(admin);
  const r = g.run(["push", "-q", "origin", on ? `HEAD:refs/heads/hold/${id}` : `:refs/heads/hold/${id}`]);
  ev({ hold: id, on, ok: r.ok });
  return r.ok;
};
const box = async (id) => {
  const r = await fetch(`${ctrlUrl}/_controller/box/${id}/status`,
    { headers: { "x-controller-token": secret(readFileSync(ctrlFile, "utf8").trim()) }, signal: AbortSignal.timeout(60_000) });
  return r.json().catch(() => null);
};
const checkRuns = async (sha) => (await api("GET", `${V3}/commits/${sha}/check-runs`, admin)).body?.check_runs ?? [];
const run = (runs, n) => runs.find((c) => c.name === n);

/** One `tools/call` through graft-mcp on a `write:read` grant for the row's repository: `{isError, value}`. */
async function tool(name_, args) {
  // mcp.mjs reads the grant's repository from AM2_REPO when it loads.
  process.env.AM2_REPO = R;
  const { login, mcpCall } = await import("../../am2/hosted/mcp.mjs");
  let t;
  try { t = await login("write:read tools:coordination,provenance"); } catch (e) { return { isError: true, value: { login: short(e.message) } }; }
  const r = await mcpCall(t.access_token, "tools/call", { name: name_, arguments: { owner: "m3org", repo: name, ...args } });
  let body = null, value = null;
  try { body = JSON.parse(r.text); } catch { /* left null */ }
  try { value = JSON.parse(body?.result?.content?.[0]?.text ?? "null"); } catch { value = body?.result?.content?.[0]?.text ?? null; }
  return { isError: !!body?.result?.isError, value, status: r.status };
}

if (line === "install") {
  const ids = readFileSync(process.env.A5_APPS ?? join(out, "..", "app-ids"), "utf8");
  const app = Number(/graftyard-insights (\d+)/.exec(ids)?.[1]);
  if (!app) throw new Error("no graftyard-insights id");
  const reg = JSON.parse(readFileSync(process.env.A5_REGISTER, "utf8"));
  const perms = reg.find((r) => r.op.startsWith("PutApp") && r.cmd.op.PutApp.record.id === app).cmd.op.PutApp.record.permissions;
  const repo = (await api("GET", V3, admin)).body?.id;
  if (!repo) throw new Error(`no ${R}`);
  await must(`names:${keyShard("graftyard/names/installation/", be64(INSIGHTS_INST))}`,
    { cred: OP, op: { RegisterInstallation: { id: INSIGHTS_INST, app, owner: ORG } } }, "Exists", "Taken");
  await must(`authz:${ORG}`, { cred: OP, op: { Install: { id: INSIGHTS_INST, row: { app, repos: { Selected: [repo] }, permissions: perms }, app_owner: 1 } } });
  ev({ installed: app, installation: INSIGHTS_INST, repo, permissions: perms });
} else if (line === "uninstall") {
  await must(`authz:${ORG}`, { cred: OP, op: { Uninstall: { id: INSIGHTS_INST } } }, "NotFound");
  ev({ uninstalled: INSIGHTS_INST });
} else if (line === "repo") {
  const made = await api("POST", "/api/v3/orgs/m3org/repos", admin, { name, private: true, auto_init: true });
  ev({ create: R, status: made.status, id: made.body?.id });
  if (made.status !== 201) process.exit(1);
  const g = await clone();
  mkdirSync(join(g.wt, "pkg/auth"), { recursive: true });
  writeFileSync(join(g.wt, FILE), "package auth\n\n// Session handling.\n");
  g.run(["add", "-A"]); g.run(["commit", "-q", "-m", "pkg/auth/session.go"]);
  check(g.run(["push", "-q", "origin", "HEAD:refs/heads/main"]).ok, "the base holds pkg/auth/session.go");
  verdict();
} else if (line === "a5") {
  const g = await clone();
  // 1. X: a Graftyard-run task held live. Its harness's two pushes rewrite pkg/auth/session.go.
  const x = await api("POST", `${V1}/tasks`, admin, { prompt: "AM4 A5: edit pkg/auth/session.go", summary: "a5 x" });
  ev({ x_create: x.status, id: x.body?.id });
  if (x.status !== 201) { check(false, "X's task is created"); verdict(); }
  const X = x.body.id, XREF = `refs/heads/graftyard/${X}/work`;
  g.run(["fetch", "-q", "origin"]); g.run(["checkout", "-q", "--detach", "origin/main"]);
  hold(g, X, true);
  writeFileSync(SEED, JSON.stringify({ X, XREF }, null, 1));
  const xLive = await until("X in_progress", async () => (await api("GET", `${V1}/tasks/${encodeURIComponent(X)}`, admin)).body?.state === "in_progress", 8 * 60_000);
  check(!!xLive, "X runs");
  // Two pushes 180 s apart (HARNESS_INTERVAL), the second after Y's: X's second push gets its own job against Y.
  // The edge's commit read has no `files`, so X's PathSet (`/overlaps` by path) says when its push touched the file:
  // the draft's empty commit lists only the controller's `**` lease.
  const xHead1 = await until("X's first push", async () => {
    const o = await api("GET", `${V1}/overlaps?paths=${encodeURIComponent(FILE)}`, admin);
    const x = (o.body?.overlaps ?? []).find((r) => r.ref === XREF);
    return x && (x.shared_paths ?? []).includes(FILE) ? x.last_push : null;
  }, 6 * 60_000, 3000);
  check(!!xHead1, "X's push of pkg/auth/session.go is on its work branch", { head: xHead1 });
  const xLease = (await api("GET", `${V1}/leases?per_page=100`, admin)).body;
  ev({ x_leases: (Array.isArray(xLease) ? xLease : xLease?.leases ?? []).map((l) => ({ paths: l.paths, mode: l.mode, task: l.task ?? l.session })) });

  // 2. Y: m3-ci flagged third_party with confine refs/heads/y/**, an External task, its own session.
  const fl = await api("PUT", `/api/graftyard/v1/agents/apps/${state.app}`, admin, { kind: "third_party", confine: "refs/heads/y/**" });
  ev({ flag: fl.status, kind: fl.body?.kind, confine: fl.body?.confine });
  const t0 = await ghs({ repositories: [name] });
  const yTask = await api("POST", `${V1}/tasks`, t0.body?.token, { kind: "external", session: `a5-y-${name}`, summary: "a5 y" });
  ev({ y_create: yTask.status, id: yTask.body?.id });
  const Y = yTask.body?.id;
  const sess = { "x-graftyard-agent-session": Y };
  // `graftyard_task` names only a Graftyard-run task (422 for an External one, as wp2b's seed read), so Y's App uses
  // its plain installation token and names its session in `X-Graftyard-Agent-Session`.
  const claimed = await ghs({ repositories: [name], graftyard_task: Y });
  ev({ y_ghs: claimed.status });
  const ytok = claimed.status === 201 ? claimed.body.token : t0.body?.token;
  // Y reads the feed, sees X's lease, and takes a Shared lease; the acquire answer lists X's.
  const feed0 = await api("GET", `${V1}/activity?paths=${encodeURIComponent("pkg/auth/**")}`, ytok);
  const cursor0 = feed0.body?.cursor;
  const yl = await api("POST", `${V1}/leases`, ytok, { paths: ["pkg/auth/**"], mode: "shared", ttl_seconds: 3600, intent: "a5 y" }, sess);
  ev({ y_lease: yl.status, overlaps: (yl.body?.overlaps ?? []).map((l) => ({ paths: l.paths, mode: l.mode })) });
  check(yl.status === 201 && (yl.body?.overlaps ?? []).length >= 1, "Y's Shared acquire answer lists X's lease");
  // Y pushes the same file under its confine, with its session's trailer.
  const gy = await clone(ytok);
  gy.run(["checkout", "-q", "-b", "y-a5", "origin/main"]);
  writeFileSync(join(gy.wt, FILE), "package auth\n\n// Session handling, Y's change.\nfunc Y() {}\n");
  gy.run(["add", "-A"]);
  gy.run(["commit", "-q", "-m", `a5 y\n\nGraftyard-Session: ${EDGE}/${R}/_graftyard/sessions/${Y}\n`]);
  const yp = gy.run(["push", "-q", "origin", `HEAD:${YREF}`]);
  const yHead = gy.run(["rev-parse", "HEAD"]).out.trim();
  const tPush = Date.now();
  ev({ y_push: yp.ok, head: yHead, err: yp.ok ? undefined : short(yp.out) });
  check(yp.ok, "Y's push under refs/heads/y/** is accepted");
  writeFileSync(SEED, JSON.stringify({ X, XREF, Y, YREF, yHead, xHead1 }, null, 1));

  // 3. Before Y has a pull request: the overlap check run on Y's head, within the 30 s target, naming X.
  const yRuns = await until("the overlap check run on Y's head", async () => {
    const rs = await checkRuns(yHead);
    return run(rs, "graftyard/overlap") ? rs : null;
  }, 5 * 60_000, 2000);
  const ov = yRuns && run(yRuns, "graftyard/overlap");
  const ovMs = ov ? Date.now() - tPush : null;
  ev({ overlap_run: ov && { conclusion: ov.conclusion, external_id: ov.external_id, title: ov.output?.title, summary: short(ov.output?.summary) }, ms: ovMs });
  check(!!ov && ov.conclusion === "neutral", "a neutral graftyard/overlap check run on Y's head before any pull request", { ms: ovMs });
  check(!!ov && ov.external_id === YREF, "the check run names Y's ref in external_id", { external_id: ov?.external_id });
  check(!!ov && (ov.output?.summary ?? "").includes(`graftyard/${X}/work`), "the overlap check lists X's ref", { summary: short(ov?.output?.summary) });
  check(ovMs !== null && ovMs <= 30_000, "the check run lands within 30 s of Y's push (Build order target)", { ms: ovMs });
  if (!/conflict/.test(ov?.output?.title ?? "")) gap(`the overlap verdict is not conflict: ${ov?.output?.title}`);
  // `/overlaps` and `coordination.overlaps` read only the row.
  const o = await api("GET", `${V1}/overlaps?ref=${encodeURIComponent("y/a5")}`, admin);
  const ox = (o.body?.overlaps ?? []).find((r) => r.ref === XREF);
  ev({ overlaps: o.status, x: ox && { verdict: ox.verdict, shared_paths: ox.shared_paths, last_push: ox.last_push } });
  check(o.status === 200 && !!ox && (ox.shared_paths ?? []).includes(FILE) && ox.verdict !== null, "/overlaps of Y lists X with the shared path and a verdict");
  const ot = await tool("coordination.overlaps", { ref: "y/a5" });
  const otx = (ot.value?.overlaps ?? []).find((r) => r.ref === XREF);
  check(!ot.isError && JSON.stringify(otx) === JSON.stringify(ox), "coordination.overlaps through graft-mcp equals the edge's answer", { status: ot.status, verdict: otx?.verdict });
  // The feed's `verdict` event for Y's ref.
  const fv = await until("the feed's verdict", async () => {
    const f = await api("GET", `${V1}/activity?cursor=${encodeURIComponent(cursor0 ?? "")}&wait=10&paths=${encodeURIComponent("pkg/auth/**")}`, ytok);
    return (f.body?.events ?? []).find((e) => e.type === "verdict" && e.ref === YREF);
  }, 90_000, 1000);
  ev({ feed_verdict: fv });
  check(!!fv && fv.verdict === ox?.verdict, "the feed carries Y's verdict, the same as /overlaps'");

  // 4. Y opens its pull request: graftyard_overlaps, the labels.
  const rid = (await gql(admin, `query { repository(owner: "m3org", name: "${name}") { id } }`)).body?.data?.repository?.id;
  const pr = await api("POST", "/api/graphql", ytok, { query: "mutation($i: CreatePullRequestInput!) { createPullRequest(input: $i) { pullRequest { number } } }",
    variables: { i: { repositoryId: rid, baseRefName: "main", headRefName: "y/a5", title: "a5 y", body: "y", draft: true } } }, sess);
  const n = pr.body?.data?.createPullRequest?.pullRequest?.number;
  ev({ y_pr: pr.status, n, errors: pr.body?.errors });
  const seed = JSON.parse(readFileSync(SEED, "utf8"));
  writeFileSync(SEED, JSON.stringify({ ...seed, n }, null, 1));
  const labels = await until("Y's labels", async () => {
    const l = (await api("GET", `${V3}/issues/${n}/labels`, admin)).body;
    const names = Array.isArray(l) ? l.map((x) => x.name) : [];
    return names.some((x) => x.startsWith("overlap:")) && names.some((x) => x.startsWith("agent:")) ? names : null;
  }, 3 * 60_000, 3000);
  const xpr = (await api("GET", `${V1}/tasks/${encodeURIComponent(X)}`, admin)).body?.pr_number;
  ev({ labels, x_pr: xpr });
  check(!!labels, "Y's pull request carries agent:<app> and overlap:<cluster>", { labels });
  if (labels && xpr) check(labels.includes(`overlap:${Math.min(xpr, n)}`), "overlap: names the cluster's lowest pull request", { want: Math.min(xpr, n) });
  const pa = await api("GET", `${V3}/pulls/${n}`, admin, undefined, { accept: AGENT_MT });
  const go = pa.body?.graftyard_overlaps;
  ev({ graftyard_overlaps: go });
  check(Array.isArray(go?.with) && go.with.some((o2) => o2.ref === XREF), "graftyard_overlaps under the agent media type lists X");
  const plain = await api("GET", `${V3}/pulls/${n}`, admin);
  check(plain.body && !("graftyard_overlaps" in plain.body), "the plain GHES media type has no graftyard_overlaps");

  // 5. X's controller gets the check_run delivery and X's harness reads it (F146, A65): X pushes again after Y's push,
  //    so its own head's check run names Y; the box's `delivered` counts what the harness read through /verdicts.
  const xHead2 = await until("X's second push", async () => {
    const sha = (await api("GET", `${V3}/git/ref/heads/graftyard/${X}/work`, admin)).body?.object?.sha;
    return sha && sha !== xHead1 ? sha : null;
  }, 5 * 60_000, 3000);
  const xRun = xHead2 ? await until("the overlap check run on X's head", async () => run(await checkRuns(xHead2), "graftyard/overlap"), 3 * 60_000, 3000) : null;
  ev({ x_head2: xHead2, x_overlap: xRun && { external_id: xRun.external_id, title: xRun.output?.title } });
  check(!!xRun && xRun.external_id === XREF, "X's new head has its own overlap check run, external_id X's ref");
  const read = await until("X's harness read a verdict", async () => {
    const b = await box(X);
    const d = b?.box?.delivered ?? [];
    return d.length ? { delivered: d.map(([at, v]) => ({ at, name: v.name, head_sha: v.head_sha, refname: v.refname, title: v.title })), waiting: (b.box.verdicts ?? []).length } : null;
  }, 3 * 60_000, 5000);
  ev({ x_box: read });
  // X's first head had its own check run too (no overlap yet); the one judged is the second head's, which names Y.
  const told = await until("X's harness read the second head's verdict", async () => {
    const d = (await box(X))?.box?.delivered ?? [];
    return d.map(([at, v]) => ({ at, ...v })).find((v) => v.name === "graftyard/overlap" && v.head_sha === xHead2 && !/^No overlapping/.test(v.title));
  }, 3 * 60_000, 5000);
  ev({ x_told: told && { at: told.at, title: told.title, summary: short(told.summary) } });
  check(!!told && told.refname === XREF && (told.summary ?? "").includes("y/a5"), "X's controller passed the overlap verdict naming Y to X's box, and X's harness read it at /verdicts");
  writeFileSync(SEED, JSON.stringify({ ...JSON.parse(readFileSync(SEED, "utf8")), xHead2 }, null, 1));
  verdict();
} else if (line === "y") {
  // Y's lease, feed, pull request and labels again, after an `a5` whose Y token was missing: X is still held live and
  // Y's push and head from `a5`'s seed are reused.
  const s = JSON.parse(readFileSync(SEED, "utf8"));
  const { X, XREF, Y } = s;
  const t0 = await ghs({ repositories: [name] });
  ev({ y_ghs: t0.status });
  const ytok = t0.body?.token;
  const sess = { "x-graftyard-agent-session": Y };
  const feed0 = await api("GET", `${V1}/activity?paths=${encodeURIComponent("pkg/auth/**")}`, ytok);
  const yl = await api("POST", `${V1}/leases`, ytok, { paths: ["pkg/auth/**"], mode: "shared", ttl_seconds: 3600, intent: "a5 y" }, sess);
  ev({ y_lease: yl.status, overlaps: (yl.body?.overlaps ?? []).map((l) => ({ paths: l.paths, mode: l.mode, session: l.holder?.session })) });
  check(yl.status === 201 && (yl.body?.overlaps ?? []).some((l) => l.holder?.session === X), "Y's Shared acquire answer lists X's lease");
  // The feed from its start: Y's verdict event was written at `a5`'s insight entry.
  const f = await api("GET", `${V1}/activity?cursor=0&paths=${encodeURIComponent("pkg/auth/**")}`, ytok);
  const fv = (f.body?.events ?? []).filter((e) => e.type === "verdict" && e.ref === "refs/heads/y/a5");
  ev({ feed: f.status, cursor0: feed0.body?.cursor, y_verdicts: fv });
  if (f.status === 410) gap(`the feed's ring no longer holds a5's verdict (410)`);
  else check(fv.some((e) => e.verdict === "conflict"), "the feed carries Y's conflict verdict");
  // Y's pull request: the one `a5` opened (its seed's `n`), else a new one; a second open answers "already exists".
  let n = s.n;
  if (!n) {
    const rid = (await gql(admin, `query { repository(owner: "m3org", name: "${name}") { id } }`)).body?.data?.repository?.id;
    const pr = await api("POST", "/api/graphql", ytok, { query: "mutation($i: CreatePullRequestInput!) { createPullRequest(input: $i) { pullRequest { number } } }",
      variables: { i: { repositoryId: rid, baseRefName: "main", headRefName: "y/a5", title: "a5 y", body: "y", draft: true } } }, sess);
    n = pr.body?.data?.createPullRequest?.pullRequest?.number;
    ev({ y_pr: pr.status, n, errors: pr.body?.errors });
  }
  writeFileSync(SEED, JSON.stringify({ ...s, n }, null, 1));
  const xpr = (await api("GET", `${V1}/tasks/${encodeURIComponent(X)}`, admin)).body?.pr_number;
  const want = xpr && n ? `overlap:${Math.min(xpr, n)}` : null;
  const labels = await until("Y's labels", async () => {
    const l = (await api("GET", `${V3}/issues/${n}/labels`, admin)).body;
    const names = Array.isArray(l) ? l.map((x) => x.name) : [];
    return names.includes(want) && names.some((x) => x.startsWith("agent:")) ? names : null;
  }, 3 * 60_000, 3000);
  const xl = xpr ? (await api("GET", `${V3}/issues/${xpr}/labels`, admin)).body : null;
  ev({ labels, x_pr: xpr, x_labels: Array.isArray(xl) ? xl.map((x) => x.name) : xl });
  check(!!labels, `Y's pull request carries agent:<app> and ${want}, the cluster's lowest pull request`, { labels });
  check(Array.isArray(xl) && xl.some((x) => x.name === want), "X's draft carries the same overlap: label");
  const pa = await api("GET", `${V3}/pulls/${n}`, admin, undefined, { accept: AGENT_MT });
  const go = pa.body?.graftyard_overlaps;
  ev({ graftyard_overlaps: go });
  check(Array.isArray(go?.with) && go.with.some((o2) => o2.ref === XREF && o2.verdict === "conflict"), "graftyard_overlaps under the agent media type lists X with conflict");
  verdict();
} else if (line === "feed") {
  // The feed's `verdict` for Y, live: a poll held from the newest cursor while Y pushes a second change of the file,
  // whose new row's verdict must equal `/overlaps'`. (`y` found the ring restarted past `a5`'s event: 410.)
  const s = JSON.parse(readFileSync(SEED, "utf8"));
  const ytok = (await ghs({ repositories: [name] })).body?.token;
  const sess = { "x-graftyard-agent-session": s.Y };
  const start = await api("GET", `${V1}/activity?paths=${encodeURIComponent("pkg/auth/**")}`, ytok, undefined, sess);
  let cursor = start.body?.cursor;
  ev({ feed_start: start.status });
  const gy = await clone(ytok);
  gy.run(["checkout", "-q", "-B", "y-a5", "origin/y/a5"]);
  writeFileSync(join(gy.wt, FILE), "package auth\n\n// Session handling, Y's second change.\nfunc Y2() {}\n");
  gy.run(["add", "-A"]);
  gy.run(["commit", "-q", "-m", `a5 y 2\n\nGraftyard-Session: ${EDGE}/${R}/_graftyard/sessions/${s.Y}\n`]);
  const p = gy.run(["push", "-q", "origin", `HEAD:${YREF}`]);
  const head = gy.run(["rev-parse", "HEAD"]).out.trim();
  ev({ y_push2: p.ok, head });
  const t0 = Date.now();
  let fv = null;
  while (!fv && Date.now() - t0 < 120_000) {
    const f = await api("GET", `${V1}/activity?cursor=${encodeURIComponent(cursor)}&wait=20&paths=${encodeURIComponent("pkg/auth/**")}`, ytok, undefined, sess);
    if (f.status !== 200) { ev({ feed: f.status, body: short(JSON.stringify(f.body)) }); break; }
    fv = (f.body.events ?? []).find((e) => e.type === "verdict" && e.ref === YREF);
    cursor = f.body.cursor ?? cursor;
  }
  const o = await api("GET", `${V1}/overlaps?ref=${encodeURIComponent("y/a5")}`, admin);
  const ox = (o.body?.overlaps ?? []).find((r) => r.ref === s.XREF);
  ev({ feed_verdict: fv, ms: fv ? Date.now() - t0 : null, overlaps_verdict: ox?.verdict, last_push: ox?.last_push });
  check(!!fv && fv.verdict === ox?.verdict && fv.verdict === "conflict", "the feed carries Y's verdict, conflict, the same as /overlaps'");
  check(!!fv && (fv.files ?? []).includes(FILE), "the feed's verdict names the conflicting file under contents: read");
  // F208's control: from the same start, a poll whose paths miss Y's gets no verdict for Y.
  const off = await api("GET", `${V1}/activity?cursor=${encodeURIComponent(start.body?.cursor)}&paths=${encodeURIComponent("docs/**")}`, ytok, undefined, sess);
  const offV = (off.body?.events ?? []).filter((e) => e.type === "verdict" && e.ref === YREF);
  ev({ feed_off: off.status, verdicts: offV.length, events: (off.body?.events ?? []).length });
  check(off.status === 200 && offV.length === 0, "a poll with paths=docs/** gets no verdict for Y (F208)");
  writeFileSync(SEED, JSON.stringify({ ...s, yHead: head }, null, 1));
  verdict();
} else if (line === "a6") {
  const s = JSON.parse(readFileSync(SEED, "utf8"));
  const g = await clone();
  // X's hold released: the harness posts its log (with the verdict steps) and reports Finished.
  hold(g, s.X, false);
  const done = await until("X completed", async () => {
    const st = (await api("GET", `${V1}/tasks/${encodeURIComponent(s.X)}`, admin)).body?.state;
    return ["completed", "failed", "cancelled"].includes(st) ? st : null;
  }, 6 * 60_000, 3000);
  ev({ x_end: done });
  const lg = await until("X's session log", async () => {
    const r = await api("GET", `${V1}/tasks/${encodeURIComponent(s.X)}/log`, admin);
    return r.status === 200 ? r.body : null;
  }, 4 * 60_000, 5000);
  const vsteps = (lg?.steps ?? []).filter((st) => st.tool === "graftyard/verdict");
  ev({ log: lg && { schema: lg.schema, harness: lg.harness, pushes: (lg.pushes ?? []).length, steps: (lg.steps ?? []).length, plan: short(lg.plan) }, verdict_steps: vsteps.map((st) => short(st.input)) });
  check(lg?.schema === 1, "GET .../tasks/{X}/log answers SessionLog schema 1");
  check(vsteps.some((st) => st.input.includes(s.XREF)), "the log has a graftyard/verdict step for X's overlap verdict");
  // A6 on Y's line: provenance names Y's session (linked: Y held the External task when it pushed).
  const p = await api("GET", `${V1}/provenance?ref=${encodeURIComponent("y/a5")}&path=${encodeURIComponent("pkg/auth/session.go")}&line=4`, admin);
  ev({ provenance: p.status, commit: p.body?.commit, pr: p.body?.pr, sessions: (p.body?.sessions ?? []).map((x) => x.id), sources: (p.body?.sources ?? []).map((x) => ({ kind: x.kind, id: x.id, linked: x.linked })) });
  check(p.status === 200 && p.body?.commit === s.yHead && (p.body?.sources ?? []).some((x) => x.kind === "session" && x.id === s.Y && x.linked === true), "blame of Y's line maps to Y's commit and its linked session");
  check(p.body?.pr?.number === s.n && (p.body?.sessions ?? []).some((x) => x.id === s.Y), "provenance names Y's pull request and its session");
  const pt = await tool("provenance.why", { ref: "y/a5", path: "pkg/auth/session.go", line: 4 });
  check(!pt.isError && pt.value?.commit === s.yHead, "provenance.why through graft-mcp agrees", { commit: pt.value?.commit });
  const prov = run(await checkRuns(s.yHead), "graftyard/provenance");
  ev({ provenance_run: prov && { title: prov.output?.title, summary: short(prov.output?.summary) } });
  check(!!prov && (prov.output?.summary ?? "").includes(s.Y), "the graftyard/provenance check run lists Y's session");
  const c = await api("GET", `${V3}/commits/${s.yHead}`, admin, undefined, { accept: AGENT_MT });
  ev({ commit_agent_mt: c.status, graftyard_provenance: c.body?.graftyard_provenance ?? null });
  // No crate renders `graftyard_provenance` on a commit yet (rg, 2026-12-03); recorded, not judged.
  if (!c.body?.graftyard_provenance) gap("GET .../commits/{sha} under the agent media type has no graftyard_provenance (not built)");
  const page = await fetch(`${EDGE}/${R}/_graftyard/sessions/${encodeURIComponent(s.X)}`, { headers: { authorization: `token ${admin}`, accept: "application/json", "user-agent": "graftyard-am4" } });
  const pj = await page.json().catch(() => null);
  ev({ session_page: page.status, schema: pj?.schema });
  check(page.status === 200 && pj?.schema === 1, "/_graftyard/sessions/<X> renders the stored log as JSON");
  verdict();
} else if (line === "teardown") {
  const s = existsSync(SEED) ? JSON.parse(readFileSync(SEED, "utf8")) : {};
  if (s.X) {
    const g = await clone().catch(() => null);
    if (g) hold(g, s.X, false);
    ev({ cancel: s.X, status: (await api("POST", `${V1}/tasks/${encodeURIComponent(s.X)}/cancel`, admin)).status });
  }
  ev({ unflag: (await api("DELETE", `/api/graftyard/v1/agents/apps/${state.app}`, admin)).status });
  ev({ delete: R, status: (await api("DELETE", V3, admin)).status });
  await must(`authz:${ORG}`, { cred: OP, op: { Uninstall: { id: INSIGHTS_INST } } }, "NotFound");
  ev({ uninstalled: INSIGHTS_INST });
} else {
  throw new Error("line: install uninstall repo a5 y feed a6 teardown");
}
