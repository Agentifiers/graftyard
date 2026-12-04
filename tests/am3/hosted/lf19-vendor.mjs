// LF-19 cell 6 (`tests/am3/hosted/lf19.sh c6`): journey A2, a third-party vendor agent on graft-m4a, as M0-WP15's L0-07
// driver (`tests/m0/wp15/l007-vendor.ts`) ran it against the prototype, with Claude's manifest verbatim. The vendor's
// side uses only octokit 22 with @octokit/auth-app 8 and git over HTTPS, so any step that needed Graftyard-specific
// client code would fail here. The admin's side is the host's own: the manifest pages as a signed-in browser posts them
// (`tests/m3/websession.mjs`'s session), the installation committed as the operator (the admin's install click, as
// `kill.mjs` installs the agents Apps), and the `AgentApp` row through `PUT /api/graftyard/v1/agents/apps/{id}`.
//
//   node tests/am3/hosted/lf19-vendor.mjs run <out dir> <repo> <sink url> <sink token file> [pushes]
//   node tests/am3/hosted/lf19-vendor.mjs teardown <out dir>
//
// Steps and pass lines as L0-07's: the manifest flow and conversion (second use refused), install, AgentApp with
// `confine: refs/heads/claude/**`, App JWT reads, an installation token, clone and push under the prefix, a push outside
// it refused, a pull request over REST, a check run written and read, GraphQL with the token, webhooks received with
// valid signatures, `DELETE /installation/token`, then <pushes> pushes 1 s later, each refused. `graftyard/overlap` is
// recorded, not counted (the plan: AM4-WP2's consumer serves it). Rows in <out>/c6-vendor.json. No token is printed.
import { execFile } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { promisify } from "node:util";
import { createRequire } from "node:module";
import { BED, EDGE, HOST, OP, api, must, secret, scan, state, tokens } from "../../am1/hosted/lib.mjs";
import { webSession } from "../../m3/websession.mjs";

const need = createRequire(new URL("../../m0/wp15/node_modules/", import.meta.url));
const { Octokit } = await import(need.resolve("@octokit/rest"));
const { createAppAuth } = await import(need.resolve("@octokit/auth-app"));
const run = promisify(execFile);
const [cmd, out, name, sink, sinkTokFile, pushesArg] = process.argv.slice(2);
const API = `${EDGE}/api/v3`;
const ORG = 7100001;
// The vendor App's installation on m3org: after the agents rows' 7190003 to 7190005 and graftyard-insights' 7190006.
// VENDOR_INST overrides it for a rerun: an Uninstall leaves the id's `Names` route naming the old App, so a new App
// needs an id no route names yet.
const INST = Number(process.env.VENDOR_INST ?? 7190007);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = { vendor: "claude", host: HOST, at: new Date().toISOString(), steps: [] };
const step = (n, ok, detail = null) => {
  log.steps.push({ name: n, ok, detail });
  console.log(scan(`${ok ? "ok  " : "FAIL"} ${n} ${detail ? JSON.stringify(detail).slice(0, 300) : ""}`));
};
// The workers subdomains are scrubbed as `lf19.sh`'s `scrub` scrubs its logs: r2's first file held both.
const hide = (t) => [[process.env.CF_RUNNER_WORKERS_SUBDOMAIN, "<runner-sub>"], [process.env.CF_WORKERS_SUBDOMAIN, "<sub>"]]
  .reduce((a, [v, tag]) => (v ? a.split(v).join(tag) : a), t);
const save = () => writeFileSync(`${out}/c6-vendor.json`, scan(hide(JSON.stringify(log, null, 1))));

if (cmd === "teardown") {
  const s = JSON.parse(readFileSync(`${out}/c6-vendor.json`, "utf8"));
  const app = s.app?.id;
  if (app) {
    await must(`authz:${ORG}`, { cred: OP, op: { Uninstall: { id: INST } } }, "NotFound");
    // The App is m3org's (the org route's owner), so its record is on m3org's chain.
    await must(`authz:${ORG}`, { cred: OP, op: { CloseApp: { app } } }, "NotFound", "Closed");
    console.log(`vendor App ${app}: installation ${INST} removed, App closed`);
  }
  process.exit(0);
}

const sinkTok = readFileSync(sinkTokFile, "utf8").trim();
const PUSHES = Number(pushesArg ?? 100);
const HOOKS = `${sink}/hooks`;
// Claude: "generates a GitHub App manifest and redirects you to your GHES instance". Permissions and events verbatim,
// as L0-07's; the name gets the row's tag, since a slug is taken once per install.
const manifest = { name: `Claude ${name}`, url: "https://claude.ai", hook_attributes: { url: `${HOOKS}/claude` },
  redirect_url: `${sink}/vendor/claude/callback`, public: false,
  default_permissions: { contents: "write", pull_requests: "write", issues: "write", checks: "write", actions: "read", statuses: "read",
    repository_hooks: "write", metadata: "read", members: "read" },
  default_events: ["pull_request", "issue_comment", "pull_request_review_comment", "pull_request_review", "check_run", "status"] };
const REPO = { owner: "m3org", repo: name };

// 1. The manifest flow: the vendor page's cross-site post, the browser's re-post with its cookie, the admin's Create.
async function create() {
  const st = Math.random().toString(36).slice(2);
  const path = `/organizations/m3org/settings/apps/new`;
  const form = new URLSearchParams({ manifest: JSON.stringify(manifest), state: st });
  const a = await fetch(`${EDGE}${path}`, { method: "POST", body: form, headers: { "content-type": "application/x-www-form-urlencoded", origin: "https://claude.ai" } });
  const at = await a.text();
  step("vendor's cross-site post: a page that posts it again from this origin, framing denied",
    a.status === 200 && a.headers.get("x-frame-options") === "deny" && at.includes('name="again"'), { status: a.status });
  const session = await webSession(EDGE, BED, state.admin);
  const cookie = session.cookie;
  const b = await fetch(`${EDGE}${path}`, { method: "POST", headers: { cookie, "content-type": "application/x-www-form-urlencoded", origin: `https://${HOST}` },
    body: new URLSearchParams({ manifest: JSON.stringify(manifest), state: st, again: "1" }) });
  const bt = await b.text();
  step("signed in: the Create GitHub App page names the App and m3org", b.status === 200 && bt.includes("Create GitHub App") && bt.includes("m3org"), { status: b.status });
  const c = await fetch(`${EDGE}${path}`, { method: "POST", redirect: "manual", headers: { cookie, "content-type": "application/x-www-form-urlencoded", origin: `https://${HOST}` },
    body: new URLSearchParams({ manifest: JSON.stringify(manifest), state: st, confirm: "1" }) });
  const loc = new URL(c.headers.get("location") ?? "http://x/");
  step("Create GitHub App redirects to redirect_url with code and state", c.status === 302 && loc.searchParams.get("state") === st && !!loc.searchParams.get("code"),
    { status: c.status, location: `${loc.origin}${loc.pathname}`, body: c.status === 302 ? undefined : (await c.text()).replace(/<[^>]+>/g, " ").slice(0, 200) });
  const code = loc.searchParams.get("code");
  if (!code) return null;
  const conv = await new Octokit({ baseUrl: API }).request("POST /app-manifests/{code}/conversions", { code });
  const again = await new Octokit({ baseUrl: API }).request("POST /app-manifests/{code}/conversions", { code }).then(() => 201, (e) => e.status);
  secret(conv.data.pem); secret(conv.data.webhook_secret); secret(conv.data.client_secret);
  step("conversion returns id, client secret, webhook secret, pem; second use refused", !!conv.data.pem && !!conv.data.webhook_secret && again === 404,
    { id: conv.data.id, slug: conv.data.slug, again });
  return conv.data;
}

// 2. The admin installs it on the repository and marks it an AgentApp with its prefix (A2 step 2).
async function install(app) {
  const repo = (await api("GET", `/api/v3/repos/m3org/${name}`, tokens.admin)).body?.id;
  const perms = Object.fromEntries(Object.entries({ ...manifest.default_permissions }).map(([k, v]) => [k, v === "write" ? "Write" : "Read"]));
  const keyShard = (await import("node:crypto")).createHash("sha256").update("graftyard/names/installation/")
    .update((() => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(INST)); return b; })()).digest().readUInt32BE(0) % 1024;
  await must(`names:${keyShard}`, { cred: OP, op: { RegisterInstallation: { id: INST, app: app.id, owner: ORG } } }, "Exists", "Taken");
  await must(`authz:${ORG}`, { cred: OP, op: { Install: { id: INST, row: { app: app.id, repos: { Selected: [repo] }, permissions: perms }, app_owner: ORG } } });
  const put = await api("PUT", `/api/graftyard/v1/agents/apps/${app.id}`, tokens.admin, { kind: "third_party", confine: "refs/heads/claude/**" });
  step(`installed on m3org/${name}, marked AgentApp`, put.status === 200 || put.status === 201, { installation: INST, repo, agent_app: put.body });
}

const git = async (args, cwd, token) => {
  const env = { ...process.env, GIT_TERMINAL_PROMPT: "0" };
  const url = `https://x-access-token:${token}@${HOST}/m3org/${name}.git`;
  try { const r = await run("git", args.map((a) => a === "URL" ? url : a), { cwd, env, timeout: 120_000 }); return { ok: true, out: r.stdout + r.stderr }; }
  catch (e) { return { ok: false, out: String(e.stderr ?? e.message).replace(/x-access-token:[^@]+@/g, "x-access-token:***@").slice(0, 400) }; }
};

const app = await create();
if (!app) { save(); console.log("claude SOME FAILED"); process.exit(1); }
log.app = { id: app.id, slug: app.slug };
save();
await fetch(`${HOOKS}/${app.slug}`, { method: "DELETE", headers: { authorization: `Bearer ${sinkTok}` } });
await fetch(`${HOOKS}/claude`, { method: "DELETE", headers: { authorization: `Bearer ${sinkTok}` } });
await install(app);
// The vendor's backend: App JWT (RS256) -> installation token, as @octokit/auth-app does it.
const appKit = new Octokit({ baseUrl: API, authStrategy: createAppAuth, auth: { appId: app.id, privateKey: app.pem } });
try {
  const me = await appKit.request("GET /app");
  const insts = await appKit.request("GET /app/installations");
  const repoInst = await appKit.request("GET /repos/{owner}/{repo}/installation", REPO);
  step("App JWT: GET /app, /app/installations, /repos/{o}/{r}/installation", me.data.slug === app.slug && insts.data.some((i) => i.id === INST) && repoInst.data.id === INST,
    { installations: insts.data.length });
} catch (e) { step("App JWT: GET /app, /app/installations, /repos/{o}/{r}/installation", false, `${e.status} ${e.message}`); }
const auth = createAppAuth({ appId: app.id, privateKey: app.pem, request: appKit.request });
const it = await auth({ type: "installation", installationId: INST, repositoryNames: [name] });
secret(it.token);
step("installation token minted (POST /app/installations/{id}/access_tokens)", !!it.token, { expiresAt: it.expiresAt, permissions: it.permissions });
const kit = new Octokit({ baseUrl: API, auth: it.token });

// 3. Push a branch under its prefix, open a PR.
const dir = mkdtempSync(`${tmpdir()}/lf19-vendor-`);
const branch = `claude/fix-${Date.now().toString(36)}`;
let r = await git(["clone", "-q", "URL", "."], dir, it.token);
step("git clone with the installation token", r.ok, r.ok ? null : r.out);
const id = ["-c", "user.name=claude[bot]", "-c", "user.email=claude@example.com"];
await run("git", ["checkout", "-qb", branch], { cwd: dir });
writeFileSync(`${dir}/claude.txt`, "claude change\n");
await run("git", ["add", "."], { cwd: dir });
await run("git", [...id, "commit", "-qm", "claude: change"], { cwd: dir });
r = await git(["push", "-q", "URL", `HEAD:refs/heads/${branch}`], dir, it.token);
step(`git push to ${branch}`, r.ok, r.ok ? null : r.out);
const outside = await git(["push", "-q", "URL", `HEAD:refs/heads/elsewhere-claude-${Date.now().toString(36)}`], dir, it.token);
step("push outside the confine prefix refused (AgentApp with confine)", !outside.ok,
  outside.ok ? "accepted" : outside.out.split("\n").find((l) => l.includes("refused")) ?? outside.out.slice(0, 160));
const head = (await run("git", ["rev-parse", "HEAD"], { cwd: dir })).stdout.trim();
let pr = null;
try { const p = await kit.rest.pulls.create({ ...REPO, head: branch, base: "main", title: "claude: change", body: "Opened by LF-19's vendor cell." }); pr = p.data.number; step("PR opened (REST)", true, { number: pr, draft: p.data.draft }); }
catch (e) { step("PR opened (REST)", false, `${e.status} ${e.message}`); }

// 4. Its own check run, written and read back; graftyard/overlap recorded, not counted.
try { const w = await kit.rest.checks.create({ ...REPO, name: "claude review", head_sha: head, status: "completed", conclusion: "success", output: { title: "ok", summary: "no findings" } });
      step("check run written (POST /check-runs)", w.status === 201, { id: w.data.id }); }
catch (e) { step("check run written (POST /check-runs)", false, `${e.status} ${e.message}`); }
await sleep(1500);
try { const c = await kit.rest.checks.listForRef({ ...REPO, ref: head });
      const names = c.data.check_runs.map((x) => x.name);
      step("check runs read through GET /commits/{sha}/check-runs (its own)", names.includes("claude review"), { names });
      log.overlap = c.data.check_runs.find((x) => x.name === "graftyard/overlap") ?? "not served (recorded, not counted)"; }
catch (e) { step("check runs read through GET /commits/{sha}/check-runs (its own)", false, `${e.status} ${e.message}`); }
const gq = await fetch(`${EDGE}/api/graphql`, { method: "POST", headers: { authorization: `bearer ${it.token}` },
  body: JSON.stringify({ query: `query{repository(owner:"m3org",name:"${name}"){pullRequest(number:${pr ?? 0}){number headRefOid}}}` }) });
const gv = await gq.json().catch(() => null);
step("GraphQL read with the installation token", gq.ok && gv?.data?.repository?.pullRequest?.headRefOid === head, gv);

// 5. Webhooks delivered to its URL and signed with the secret the conversion answered.
let got = [];
for (let i = 0; i < 12; i++) {
  await sleep(5000);
  const h = await fetch(`${HOOKS}/claude`, { headers: { authorization: `Bearer ${sinkTok}` } });
  got = h.ok ? await h.json() : [];
  if (["pull_request", "check_run"].every((k) => got.some((g) => g.event === k))) break;
}
const kinds = {}; let bad = 0;
for (const g of got) {
  kinds[g.event] = (kinds[g.event] ?? 0) + 1;
  if (g.sig !== `sha256=${createHmac("sha256", app.webhook_secret).update(g.body).digest("hex")}`) bad++;
}
step("webhooks received, signatures valid", ["pull_request", "check_run"].every((k) => kinds[k]) && bad === 0, { kinds, badSignatures: bad });

// 6. Revoke, then PUSHES pushes starting 1 s later; each must be refused.
const del = await fetch(`${API}/installation/token`, { method: "DELETE", headers: { authorization: `token ${it.token}` } });
step("DELETE /installation/token", del.status === 204, { status: del.status });
await sleep(1000);
let accepted = 0; const texts = {};
for (let i = 0; i < PUSHES; i++) {
  writeFileSync(`${dir}/claude.txt`, `after revoke ${i}\n`);
  await run("git", [...id, "commit", "-qam", `after revoke ${i}`], { cwd: dir });
  const p = await git(["push", "-q", "URL", `HEAD:refs/heads/${branch}`], dir, it.token);
  if (p.ok) accepted++; else { const k = (p.out.match(/fatal: [^\n]*|remote: [^\n]*/)?.[0] ?? p.out.slice(0, 80)); texts[k] = (texts[k] ?? 0) + 1; }
}
const restAfter = await kit.rest.pulls.get({ ...REPO, pull_number: pr ?? 1 }).then((x) => x.status, (e) => e.status);
step(`pushes 1 s after revoke refused ${PUSHES - accepted} of ${PUSHES}`, accepted === 0, { accepted, texts, restReadAfterRevoke: restAfter });
rmSync(dir, { recursive: true, force: true });
log.ok = log.steps.every((s) => s.ok);
save();
console.log("claude", log.ok ? "ALL OK" : "SOME FAILED");
process.exit(log.ok ? 0 : 1);
