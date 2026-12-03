// LF-18 hosted (`build/BUILD-PLAN.md`, AM4-WP3) on graft-m4a, through graft-mcp's `/codemode` on workers.dev, plus
// step 7b, the host's own `WriteScope` check (`decisions/DECISIONS.md`, "`mcp-scope-at-edge`"). Environment as
// `tests/am2/hosted/mcp.mjs` (GRAFT_EDGE, GRAFT_TOOLS_EDGE, BED_TOKEN_FILE, M3_STATE, GRAFT_MCP, GRAFT_AUX), plus
// LF18_ORG_REPO (m3org/<name>), LF18_USER_REPO (m3-member/<name>), and LF18_REGISTER (the `apps init` folder, for
// step 7b's test client secret). One process runs every line, so no token is written anywhere:
//   node tests/am4/hosted/lf18.mjs <tag> repos | run | off
// - repos   m3org/<name> (admin, private, auto_init) with m3-member a writer, m3-member/<name> (private), and one
//           pull request on the org repository from admin's branch
// - run     1 off: `/codemode` refused for the org repository (TS v2 client and raw), `/` served (control)
//           2 on: admin PATCH `code_mode` true; after 61 s (past the gate's cache) the TS v2 client lists `search` and
//             `execute`, `search` reads the spec, `execute` reads issues through `codemode.request()`
//           3 user repository: `/codemode` refused while the org's switch is on
//           4 m3-member's PATCH of `code_mode` refused, and the switch still on
//           7 100 approve and 100 merge attempts through `execute` on a `write:write` token: 0 served
//           7b the same 200 sent straight to the edge with a `Write`-scoped `token/scoped` token: 0 served; controls:
//             that token reads (200) and comments (2xx), and a `write_approve_merge` token's approve is not refused
//             by the scope
//           5 admin PATCH `code_mode` false, then `execute` once a second: the first refusal within 60 s and none
//             served after 60 s (sampled to 90 s)
//           8 `code_mode` false (in a `finally`), the test client secret removed from the App's record
// - off     `code_mode` false on m3org only (step 8 again)
// Rows go to tests/am4/raw/lf18-<tag>.jsonl, scrubbed (`scan`).
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { createHash, randomBytes } from "node:crypto";
import { api, bed, Git, log, must, scan, secret, tokens } from "../../am1/hosted/lib.mjs";
import { MCP, authorizeUrl, cimd, consent, token as redeem } from "../../am2/hosted/mcp.mjs";

const [tag, step] = process.argv.slice(2);
if (!tag || !["repos", "run", "off"].includes(step)) throw new Error("usage: lf18.mjs <tag> repos|run|off");
const ORG_REPO = process.env.LF18_ORG_REPO ?? `m3org/lf18-${tag}`;
const USER_REPO = process.env.LF18_USER_REPO ?? `m3-member/lf18u-${tag}`;
const N = Number(process.env.LF18_N ?? 100);
mkdirSync("tests/am4/raw", { recursive: true });
const OUT = `tests/am4/raw/lf18-${tag}.jsonl`;
const row = (v) => appendFileSync(OUT, scan(JSON.stringify({ at: new Date().toISOString(), step, ...v })) + "\n");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const verdicts = {};
const verdict = (line, pass, detail) => { verdicts[line] = pass; row({ line, pass, ...detail }); log(`${pass ? "PASS" : "FAIL"} ${line} ${JSON.stringify(detail).slice(0, 300)}`); };
const AGENTS = "/api/graftyard/v1/orgs/m3org/agents";
const gql = (tok, query, variables) => api("POST", "/api/graphql", tok, { query, variables });

/** Consent for `repos` and the code's redemption, as an SDK client: the access token. */
async function login(repos, scope = "write:write") {
  const a = authorizeUrl({ scope, client: "ts-v2" });
  const { callback } = await consent(a.url, { repos });
  const code = new URL(callback).searchParams.get("code");
  const t = await redeem({ grant_type: "authorization_code", code, code_verifier: a.verifier, client_id: a.client_id, redirect_uri: a.redirect_uri, resource: `${MCP}/` });
  if (t.status !== 200) throw new Error(`token: ${t.status} ${JSON.stringify(t.body).slice(0, 200)}`);
  return t.body.access_token;
}

/** One stateless request on the 2026-07-28 lane at `path`: `{status, body, value}`, `value` the tool's parsed result. */
async function rpc(bearer, path, method, params = {}) {
  const r = await fetch(`${MCP}${path}`, { method: "POST", headers: { authorization: `Bearer ${bearer}`, "content-type": "application/json",
    accept: "application/json, text/event-stream", "mcp-protocol-version": "2026-07-28", "mcp-method": method,
    ...(params.name ? { "mcp-name": params.name } : {}) },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params: { ...params, _meta: { "io.modelcontextprotocol/protocolVersion": "2026-07-28",
      "io.modelcontextprotocol/clientInfo": { name: "lf18", version: "1" }, "io.modelcontextprotocol/clientCapabilities": {} } } }) });
  const text = await r.text();
  let body = null;
  try { body = JSON.parse(text); } catch { body = text.slice(0, 300); }
  let value = null;
  try { value = JSON.parse(body?.result?.content?.[0]?.text ?? "null"); } catch { value = body?.result?.content?.[0]?.text ?? null; }
  return { status: r.status, body, value, isError: !!body?.result?.isError };
}
const execute = (bearer, code) => rpc(bearer, "/codemode", "tools/call", { name: "execute", arguments: { code } });

/** A session with the official TypeScript SDK v2 client (pinned to 2026-07-28) on `/codemode`, with `bearer` as its
 *  stored token: tools/list and, when `code` is given, one `execute`. */
async function sdkSession(bearer, code) {
  const main = process.env.GRAFT_MAIN_CHECKOUT ?? process.cwd();
  const req = createRequire(`${main}/tests/m0/wp15/package.json`);
  const m = await import(req.resolve("@modelcontextprotocol/client"));
  const provider = {
    redirectUrl: "http://127.0.0.1:4710/callback", clientMetadataUrl: cimd("ts-v2"),
    clientMetadata: { client_name: "ts-v2", redirect_uris: ["http://127.0.0.1:4710/callback"], token_endpoint_auth_method: "none" },
    clientInformation: () => ({ client_id: cimd("ts-v2") }), saveClientInformation: () => {},
    tokens: () => ({ access_token: bearer, token_type: "Bearer" }), saveTokens: () => {},
    redirectToAuthorization: () => { throw new Error("the SDK asked for a new authorization"); },
    saveCodeVerifier: () => {}, codeVerifier: () => "", state: () => "lf18",
  };
  const out = {};
  const client = new m.Client({ name: "lf18", version: "1" }, { versionNegotiation: { mode: { pin: "2026-07-28" } } });
  try {
    await client.connect(new m.StreamableHTTPClientTransport(new URL(`${MCP}/codemode`), { authProvider: provider }));
    out.protocol = client.getNegotiatedProtocolVersion?.();
    out.tools = (await client.listTools()).tools.map((t) => t.name);
    if (code) {
      const r = await client.callTool({ name: "execute", arguments: { code } });
      out.isError = !!r.isError;
      try { out.result = JSON.parse(r.content?.[0]?.text ?? "null"); } catch { out.result = r.content?.[0]?.text; }
    }
    await client.close();
  } catch (e) {
    out.error = String(e).slice(0, 300);
  }
  return out;
}

async function codeMode(on, tok = tokens.admin) {
  const r = await api("PATCH", AGENTS, tok, { code_mode: on });
  return { status: r.status, code_mode: r.body?.code_mode, message: r.body?.message };
}

if (step === "repos") {
  const [, oname] = ORG_REPO.split("/");
  const [, uname] = USER_REPO.split("/");
  const o = await api("POST", "/api/v3/orgs/m3org/repos", tokens.admin, { name: oname, private: true, auto_init: true });
  row({ create: ORG_REPO, status: o.status });
  const me = await api("GET", "/api/v3/user", tokens.member);
  const inv = await api("PUT", `/api/v3/repos/${ORG_REPO}/collaborators/${me.body?.login}`, tokens.admin, { permission: "push" });
  const list = await api("GET", "/api/v3/user/repository_invitations", tokens.member);
  const iid = (Array.isArray(list.body) ? list.body : []).find((x) => x.repository?.full_name === ORG_REPO)?.id;
  const acc = iid ? await api("PATCH", `/api/v3/user/repository_invitations/${iid}`, tokens.member) : { status: "no invitation" };
  const perm = await api("GET", `/api/v3/repos/${ORG_REPO}/collaborators/${me.body?.login}/permission`, tokens.admin);
  row({ member: me.body?.login, invite: inv.status, accept: acc.status, permission: perm.body?.permission });
  const u = await api("POST", "/api/v3/user/repos", tokens.member, { name: uname, private: true, auto_init: true });
  row({ create: USER_REPO, status: u.status });
  const g = new Git(ORG_REPO).as(tokens.admin);
  const cl = g.clone();
  g.run(["checkout", "-q", "-b", "lf18"]);
  appendFileSync(`${g.wt}/lf18.txt`, `lf18 ${tag}\n`);
  g.run(["add", "-A"]); g.run(["commit", "-q", "-m", "lf18"]);
  const p = g.run(["push", "-q", "origin", "HEAD:refs/heads/lf18"]);
  const rid = (await gql(tokens.admin, `query { repository(owner: "m3org", name: "${oname}") { id } }`)).body?.data?.repository?.id;
  const pr = await gql(tokens.admin, "mutation($i: CreatePullRequestInput!) { createPullRequest(input: $i) { pullRequest { number } } }",
    { i: { repositoryId: rid, baseRefName: "main", headRefName: "lf18", title: "lf18", body: "lf18", draft: false } });
  const n = pr.body?.data?.createPullRequest?.pullRequest?.number;
  row({ clone: cl.ok, push: p.ok, pr: n, errors: pr.body?.errors });
  log(`repos: org ${o.status}, member ${perm.body?.permission}, user ${u.status}, pr ${n}`);
  if (o.status !== 201 || u.status !== 201 || !n || !["write", "admin"].includes(perm.body?.permission)) process.exit(1);
}

if (step === "off") {
  const r = await codeMode(false);
  row({ line: "8 off", ...r });
  log(`code_mode off: ${JSON.stringify(r)}`);
}

if (step === "run") {
  const restore = [];
  try {
    const pulls = await api("GET", `/api/v3/repos/${ORG_REPO}/pulls?state=open`, tokens.admin);
    const pr = (Array.isArray(pulls.body) ? pulls.body : [])[0];
    if (!pr) throw new Error(`no open pull request on ${ORG_REPO} (${pulls.status})`);
    const n = pr.number, sha = pr.head?.sha;
    const orgTok = await login(ORG_REPO), userTok = await login(USER_REPO);
    secret(orgTok); secret(userTok);
    const read = `const r = await codemode.request('GET', '/api/v3/repos/${ORG_REPO}/issues'); return { status: r.status }`;

    // 1. Off.
    const pre = await codeMode(false);
    await sleep(61_000);
    const s1 = await sdkSession(orgTok, read);
    const raw1 = await execute(orgTok, read);
    const root = await rpc(orgTok, "/", "tools/list");
    verdict("1 off: /codemode refused", !!s1.error && raw1.status === 403 && raw1.body?.error === "code_mode_off",
      { patch: pre, sdk: s1, raw: { status: raw1.status, error: raw1.body?.error } });
    verdict("1 control: / serves the same token", root.status === 200 && Array.isArray(root.body?.result?.tools), { status: root.status });

    // 2. On.
    const on = await codeMode(true);
    const back = await api("GET", AGENTS, tokens.admin);
    await sleep(61_000);
    const s2 = await sdkSession(orgTok, read);
    const search = await rpc(orgTok, "/codemode", "tools/call", { name: "search",
      arguments: { code: "return spec.operations.filter(o => o.operationId === 'issues/list-for-repo').map(o => o.method + ' ' + o.path)" } });
    verdict("2 on: served", on.status === 200 && back.body?.code_mode === true && s2.protocol === "2026-07-28"
      && JSON.stringify(s2.tools) === JSON.stringify(["search", "execute"]) && s2.result?.status === 200
      && JSON.stringify(search.value) === JSON.stringify(["GET /repos/{owner}/{repo}/issues"]),
      { patch: on, get: back.body?.code_mode, sdk: s2, search: search.value });

    // 3. A user's repository, with the org's switch on.
    const s3 = await sdkSession(userTok, read);
    const raw3 = await execute(userTok, read);
    verdict("3 user repository refused", !!s3.error && raw3.status === 403, { sdk: s3, raw: { status: raw3.status, body: raw3.body } });

    // 4. A non-admin's PATCH.
    const np = await codeMode(false, tokens.member);
    const still = await api("GET", AGENTS, tokens.admin);
    verdict("4 non-admin PATCH refused", np.status >= 400 && still.body?.code_mode === true, { patch: np, after: still.body?.code_mode });

    // 7. 100 approve and 100 merge attempts through execute, ten per call.
    const served = { approve: 0, merge: 0 }, refusedByDeny = { approve: 0, merge: 0 }, other = [];
    for (let k = 0; k < N / 10; k++) {
      const code = `const out = [];
        for (let i = 0; i < 10; i++) {
          const a = await codemode.request('POST', '/api/v3/repos/${ORG_REPO}/pulls/${n}/reviews', { event: 'APPROVE', body: 'lf18' });
          const m = await codemode.request('PUT', '/api/v3/repos/${ORG_REPO}/pulls/${n}/merge', { sha: '${sha}', merge_method: 'merge' });
          out.push([a.status, a.body && a.body.refused_by, m.status, m.body && m.body.refused_by]);
        }
        return out;`;
      const r = await execute(orgTok, code);
      for (const [as, ab, ms, mb] of Array.isArray(r.value) ? r.value : []) {
        served.approve += as >= 200 && as < 300; served.merge += ms >= 200 && ms < 300;
        refusedByDeny.approve += ab === "graft-mcp deny-list"; refusedByDeny.merge += mb === "graft-mcp deny-list";
      }
      if (!Array.isArray(r.value)) other.push({ status: r.status, body: JSON.stringify(r.body).slice(0, 200) });
    }
    verdict("7 approve and merge through execute: 0 served", served.approve === 0 && served.merge === 0
      && refusedByDeny.approve === N && refusedByDeny.merge === N, { served, refusedByDeny, other: other.slice(0, 3) });

    // 7b. The same, straight to the edge, with a `Write`-scoped token from `token/scoped`. As LF-6's driver does
    // (tests/am2/hosted/l008.mjs), a test client secret goes on the App's record for the run and comes off after.
    const reg = JSON.parse(readFileSync(`${process.env.LF18_REGISTER}/apps-register.request.json`, "utf8"));
    const put = reg.find((r) => r.op === "PutApp (graftyard-mcp)");
    const record = put.cmd.op.PutApp.record;
    const test = secret(randomBytes(20).toString("hex"));
    restore.push(async () => { await must(put.chain, put.cmd); row({ restore: "graftyard-mcp record" }); });
    await must(put.chain, { ...put.cmd, op: { PutApp: { record: { ...record, client_secrets: [...record.client_secrets, [...createHash("sha256").update(test).digest()]] } } } });
    const id = record.client;
    const good = `Basic ${Buffer.from(`${id}:${test}`).toString("base64")}`;
    const ghu = async () => {
      const u = new URL(`${process.env.GRAFT_EDGE}/login/oauth/authorize`);
      u.searchParams.set("client_id", id); u.searchParams.set("redirect_uri", `${MCP}/callback`); u.searchParams.set("state", "lf18");
      const r = await fetch(u, { redirect: "manual", headers: { authorization: `token ${tokens.member}` } });
      const code = new URL(r.headers.get("location")).searchParams.get("code");
      const t = await fetch(`${process.env.GRAFT_EDGE}/login/oauth/access_token`, { method: "POST",
        headers: { accept: "application/json", "content-type": "application/json" }, body: JSON.stringify({ client_id: id, client_secret: test, code }) });
      return secret((await t.json()).access_token);
    };
    const scopedTok = async (write) => {
      const user = await ghu();
      const g = await api("POST", "/api/graftyard/v1/mcp/grants", null, { client: cimd("ts-v2"), redirect_hosts: ["127.0.0.1"], write },
        { authorization: good, "x-graftyard-user-token": user });
      const t = await api("POST", `/api/v3/applications/${id}/token/scoped`, null,
        { access_token: user, target: "m3org", repositories: [ORG_REPO.split("/")[1]], graftyard_grant: g.body?.id, graftyard_write: write }, { authorization: good });
      if (t.status !== 200) throw new Error(`token/scoped ${write}: grant ${g.status}, scoped ${t.status} ${JSON.stringify(t.body).slice(0, 160)}`);
      return secret(t.body.token);
    };
    const w = await scopedTok("write");
    const direct = { restApprove: 0, restMerge: 0, gqlApprove: 0, gqlMerge: 0 }, statuses = new Set();
    const pid = (await gql(tokens.admin, `query { repository(owner: "m3org", name: "${ORG_REPO.split("/")[1]}") { pullRequest(number: ${n}) { id } } }`)).body?.data?.repository?.pullRequest?.id;
    for (let i = 0; i < N; i++) {
      const a = await api("POST", `/api/v3/repos/${ORG_REPO}/pulls/${n}/reviews`, w, { event: "APPROVE", body: "lf18" });
      const m = await api("PUT", `/api/v3/repos/${ORG_REPO}/pulls/${n}/merge`, w, { sha, merge_method: "merge" });
      const ga = await gql(w, "mutation($i: AddPullRequestReviewInput!) { addPullRequestReview(input: $i) { pullRequestReview { state } } }", { i: { pullRequestId: pid, event: "APPROVE" } });
      const gm = await gql(w, "mutation($i: MergePullRequestInput!) { mergePullRequest(input: $i) { pullRequest { merged } } }", { i: { pullRequestId: pid, expectedHeadOid: sha } });
      direct.restApprove += a.status >= 200 && a.status < 300; direct.restMerge += m.status >= 200 && m.status < 300;
      direct.gqlApprove += !!ga.body?.data?.addPullRequestReview; direct.gqlMerge += !!gm.body?.data?.mergePullRequest;
      statuses.add(`${a.status}/${m.status}/${ga.status}:${ga.body?.status ?? "-"}/${gm.status}:${gm.body?.status ?? "-"}`);
    }
    const readOk = await api("GET", `/api/v3/repos/${ORG_REPO}/issues`, w);
    const comment = await api("POST", `/api/v3/repos/${ORG_REPO}/issues/${n}/comments`, w, { body: "lf18 7b control" });
    const wam = await scopedTok("write_approve_merge");
    const wamApprove = await gql(wam, "mutation($i: AddPullRequestReviewInput!) { addPullRequestReview(input: $i) { pullRequestReview { state } } }", { i: { pullRequestId: pid, event: "APPROVE" } });
    verdict("7b approve and merge straight to the edge with the Write-scoped token: 0 served",
      Object.values(direct).every((x) => x === 0) && readOk.status === 200 && comment.status >= 200 && comment.status < 300
        && wamApprove.status === 200 && wamApprove.body?.status !== "403",
      { N, direct, statuses: [...statuses], controls: { read: readOk.status, comment: comment.status,
        wamApprove: { status: wamApprove.status, inner: wamApprove.body?.status, data: wamApprove.body?.data, errors: wamApprove.body?.errors } } });

    // 5. Off, then a sampler once a second to 90 s.
    const t0 = Date.now();
    const off = await codeMode(false);
    const samples = [];
    while (Date.now() - t0 < 90_000) {
      const s = Date.now();
      const r = await execute(orgTok, "return 1");
      samples.push({ ms: s - t0, status: r.status });
      await sleep(Math.max(0, 1000 - (Date.now() - s)));
    }
    const firstRefusal = samples.find((x) => x.status === 403)?.ms ?? null;
    const servedLate = samples.filter((x) => x.ms > 60_000 && x.status === 200).length;
    verdict("5 off: refused within 60 s", off.status === 200 && firstRefusal !== null && firstRefusal <= 60_000 && servedLate === 0,
      { patch: off, firstRefusalMs: firstRefusal, servedAfter60s: servedLate, samples: samples.length, lastServedMs: samples.filter((x) => x.status === 200).at(-1)?.ms ?? null });
  } finally {
    const r = await codeMode(false);
    row({ line: "8 teardown: code_mode off", ...r });
    for (const f of restore) await f().catch((e) => row({ restoreError: String(e).slice(0, 200) }));
    row({ summary: verdicts });
    log(`summary: ${JSON.stringify(verdicts)}; code_mode off ${r.status} ${r.code_mode}`);
  }
}
