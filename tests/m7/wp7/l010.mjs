// L0-10 at BM-7 (`decisions/DECISIONS.md`, "`l010-at-bm7`"; `tests/m7/results/m7-wp7-l010-plan.md`): replayed agent
// commits on the restore pair's source, resolved before the vault restore to the chosen cutoff and after it, with
// M0-WP16's mix (`tests/m0/wp16/provgen.py`) pushed through the product's own routes instead of a prototype's.
//
//   node tests/m7/wp7/l010.mjs setup   <edge> <bed token file> <out dir>
//   node tests/m7/wp7/l010.mjs push    <edge> <out dir> [commits]      (default 10000; resumes from <out>/l010.json)
//   node tests/m7/wp7/l010.mjs late    <edge> <out dir>                one session pushed after the cutoff
//   node tests/m7/wp7/l010.mjs resolve <edge> <out dir> <label>         writes <out>/resolve-<label>.json; label
//                                                                       `late` reads only the late session's commits
//
// `setup`, through a test-faults edge's `/_bed/identity` as the operator: users `l10a`, `l10b` and `l10c`, all org
// admins, each with a PAT; org `l10org`; one App `l10-agent` owned by the
// install account, installed on the org, flagged `ThirdParty` with `confine refs/heads/claude/**` (so its pushes are
// Agent class and a human's under that prefix is read for provenance too); an Ed25519 verifying key on `tokens:0` the
// driver signs the App's `ghs_` installation tokens with (`stateless::sign`'s form, as tests/bf77bed does); and the
// repository `l10org/mono`, its `main` pushed by l10a.
//
// `push`: sessions of 5 to 15 commits, 1 to 4 commits a push, 24 live at once, each on `refs/heads/claude/<sid>`
// forked from main's tip at its start, with a draft pull request after its first push. Kinds, as provgen.py weighs them:
//   run     the App's external task (`POST .../tasks`, requester l10a), whose `Graftyard-Session` URL every commit
//           carries; pushed by the App's token. Expected: `session:<task id>` (a linked `Source::Session`).
//   claude  `Claude-Session: https://claude.ai/code/<sid>`, pushed by the App. Expected: `pr:<n>`.
//   notes   `Co-Authored-By: Claude <noreply@anthropic.com>`, pushed by the App. Expected: `pr:<n>`.
//   forged  a human (l10a) pushes a `Graftyard-Session` URL naming another live run task: it stays `Claimed`.
//           Expected: `pr:<n>`, never a session.
// Every agent session holds an external task, named in `X-Graftyard-Agent-Session` when its pull request opens; the
// task is completed after the session's last push. Half the pull requests are squash-merged by l10b (l10a marks it
// ready, l10b and l10c approve, two writers as `AgentGate` asks of a task with no requester, and l10b merges with `merge_method: squash`),
// and each squash commit is expected to resolve to its pull request. Branches are
// kept: the commits stay reachable for the commit route's git read. Messages carry a `Signed-off-by` block half the
// time, which the provenance trailer joins. Writes <out>/expect.json, sha to expected answer.
//
// `resolve`: `GET /repos/l10org/mono/commits/<sha>` under `application/vnd.graftyard.agent+json` as l10a's PAT, for every
// expected sha and every `late` sha. A commit resolves to `session:<id>` when its `graftyard_provenance.sources` hold a
// linked session, else to `pr:<n>` from `graftyard_provenance.pr` (journey A6), else `none`; a 404, or GitHub's 422 `No commit found`, is `missing`.
// Prints and writes how many resolve, how many as expected, and the late ones' answers. Exits 1 if any expected sha is
// not as expected, or (with LATE_ABSENT=1, after the restore) any late sha is not `missing`.
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { execFile, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [MODE, EDGE, ...rest] = process.argv.slice(2);
const OUT = MODE === "setup" ? rest[1] : rest[0];
const HOST = process.env.L010_HOST ?? new URL(EDGE).host;
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const INSTALL = 1, KID = 41, INSTALLATION = 7410021;
const USERS = { l10a: 7410001, l10b: 7410002, l10c: 7410003 };
const ORG = { id: 7410010, login: "l10org" }, REPO = "mono", FULL = `${ORG.login}/${REPO}`;
const CONFINE = "refs/heads/claude/**";
const PERMS = { contents: "Write", issues: "Write", metadata: "Read", pull_requests: "Write" };
const AGENT_MT = "application/vnd.graftyard.agent+json";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (m) => console.log(`${new Date().toISOString()} ${m}`);
mkdirSync(OUT, { recursive: true, mode: 0o700 });
const statePath = join(OUT, "l010.json");
const state = existsSync(statePath) ? JSON.parse(readFileSync(statePath, "utf8")) : {};
const save = () => writeFileSync(statePath, JSON.stringify(state), { mode: 0o600 });

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const nshard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => `names:${nshard("graftyard/names/account/", be64(id))}`;
const loginShard = (l) => `names:${nshard("graftyard/names/login/", Buffer.from(l.toLowerCase()))}`;
const slugShard = (s) => `names:${nshard("graftyard/names/app-slug/", Buffer.from(s))}`;
const appShard = (a) => `names:${nshard("graftyard/names/app/", be64(a))}`;
const clientShard = (c) => `names:${nshard("graftyard/names/client/", Buffer.from(c))}`;
const installationShard = (i) => `names:${nshard("graftyard/names/installation/", be64(i))}`;

function pat() {
  const A = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  let s = "";
  while (s.length < 30) for (const b of randomBytes(32)) if (b < 248 && s.length < 30) s += A[b % 62];
  let crc = 0xffffffff;
  for (const c of Buffer.from(s)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A[v % 62]; v = Math.floor(v / 62); }
  const h = createHash("sha256").update("graftyard/token/").update(s).digest();
  return { text: `ghp_${s}${tail.join("")}`, hash: [...h], shard: h.readUInt32BE(0) % 3072 };
}

async function commit(bed, chain, op, ...allowed) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/_bed/identity`, {
      method: "POST", headers: { "x-bed-token": bed },
      body: JSON.stringify({ chain, create: /^(names|tokens):/.test(chain), cmd: { cred: OP, op } }),
      signal: AbortSignal.timeout(120_000),
    });
    const t = await r.text();
    let v; try { v = JSON.parse(t); } catch { v = null; }
    if (!v?.outcome && i < 3) { await sleep(3000 * (i + 1)); continue; }
    if (!v?.outcome?.ok && !allowed.some((a) => JSON.stringify(v?.outcome ?? t).includes(a))) {
      throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v ?? t).slice(0, 400)}`);
    }
    return v.outcome;
  }
}

async function api(method, path, token, body, extra = {}) {
  const headers = { accept: "application/vnd.github+json", "user-agent": "graftyard-l010", authorization: `token ${token}`, ...extra };
  if (body !== undefined) headers["content-type"] = "application/json";
  for (let i = 0, waits = 0; ; i++) {
    let r;
    try {
      r = await fetch(`${EDGE}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(120_000) });
    } catch (e) {
      if (i < 4) { await sleep(2000 * (i + 1)); continue; }
      throw e;
    }
    const t = await r.text();
    // Admission's 429 with Retry-After is waited out and retried, not a failure; counted in `state.admission`.
    if (r.status === 429 && waits++ < 30) {
      state.admission = (state.admission ?? 0) + 1;
      await sleep(1000 * Number(r.headers.get("retry-after") ?? 5)); i--; continue;
    }
    // A GET is retried on any 5xx; a write only on 502 to 504, which reach no leader (a rerun of one that did commit
    // answers from its request id or as a conflict the caller reads).
    if ((r.status >= 500 && method === "GET" || [502, 503, 504].includes(r.status)) && i < 4) { await sleep(2000 * (i + 1)); continue; }
    let b = null; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 300); }
    return { status: r.status, body: b };
  }
}
const must = (r, what, ...ok) => {
  if (![200, 201, 204, ...ok].includes(r.status)) throw new Error(`${what}: ${r.status} ${JSON.stringify(r.body).slice(0, 300)}`);
  return r.body;
};
const gql = (token, query, variables) => api("POST", "/api/graphql", token, { query, variables });

// ---- the App's installation token, signed with the verifying key `setup` published ----
let ghsCache = null;
function ghs() {
  if (ghsCache && ghsCache.until > Date.now()) return ghsCache.text;
  const key = { key: readFileSync(join(OUT, "mint.pem"), "utf8"), format: "pem" };
  const b64 = (b) => Buffer.from(b).toString("base64url");
  const A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let v = (BigInt(Date.now()) << 80n) | BigInt("0x" + randomBytes(10).toString("hex")), jti = "";
  for (let i = 0; i < 26; i++) { jti = A[Number(v & 31n)] + jti; v >>= 5n; }
  const iat = Math.floor(Date.now() / 1000) - 5;
  const perms = Object.fromEntries(Object.entries(PERMS).map(([k, a]) => [k, a.toLowerCase()]));
  const payload = { iss: state.app, ins: INSTALLATION, repos: [state.repo], perms, jti, iat, exp: iat + 3600 };
  const signed = `${b64(JSON.stringify({ alg: "EdDSA", typ: "JWT", kid: String(KID) }))}.${b64(JSON.stringify(payload))}`;
  const text = `ghs_${state.app}_${signed}.${b64(sign(null, Buffer.from(signed), key))}`;
  // One token for 40 minutes: each new `jti` reads its revocation shard, created on first use.
  ghsCache = { text, until: Date.now() + 40 * 60_000 };
  return text;
}
const patOf = (login) => readFileSync(join(OUT, `${login}.pat`), "utf8").trim();

// ---- git, through a credential helper that reads the token from the environment ----
const WT = join(OUT, "wt");
function git(args, token, cwd = WT) {
  const helper = join(OUT, "cred.sh");
  if (!existsSync(helper)) writeFileSync(helper, `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$L010_TOKEN"\n`, { mode: 0o700 });
  return execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${helper}`, "-c", "user.name=l010",
    "-c", "user.email=l010@example.com", "-c", "commit.gpgsign=false", "-c", "gc.auto=0", ...args], {
    cwd, env: { ...process.env, GIT_TERMINAL_PROMPT: "0", L010_TOKEN: token ?? "" }, stdio: ["ignore", "pipe", "pipe"],
    timeout: 300_000, maxBuffer: 1 << 26,
  }).toString();
}
async function push(refspec, token) {
  for (let i = 0; ; i++) {
    try { return git(["push", "-q", "origin", refspec], token); } catch (e) {
      const err = String(e.stderr ?? e.message);
      if (i >= 4 || /refused|rejected|declined/.test(err) && !/50[234]/.test(err)) throw new Error(`push ${refspec}: ${err.slice(0, 500)}`);
      await sleep(3000 * (i + 1));
    }
  }
}
// A session's push, off the event loop so sessions push at once: `<sha>:<ref>` to the URL, so neither the working
// tree's HEAD (other sessions commit meanwhile) nor a remote-tracking ref is touched. An HTTP 429 from admission is
// waited out and retried, counted in `state.admission`.
function gitAsync(args, token) {
  return new Promise((ok, no) => execFile("git", ["-c", "credential.helper=", "-c", `credential.helper=${join(OUT, "cred.sh")}`, ...args], {
    cwd: WT, env: { ...process.env, GIT_TERMINAL_PROMPT: "0", L010_TOKEN: token ?? "" }, timeout: 300_000, maxBuffer: 1 << 26,
  }, (e, out, err) => e ? no(Object.assign(e, { stderr: err })) : ok(out)));
}
async function pushSha(sha, ref, token) {
  for (let i = 0, waits = 0; ; i++) {
    try { return await gitAsync(["push", "-q", `${EDGE}/${FULL}.git`, `${sha}:${ref}`], token); } catch (e) {
      const err = String(e.stderr ?? e.message);
      if (/\b429\b/.test(err) && waits++ < 30) { state.admission = (state.admission ?? 0) + 1; await sleep(5000); i--; continue; }
      if (i >= 4 || /refused|rejected|declined/.test(err) && !/50[234]/.test(err)) throw new Error(`push ${ref}: ${err.slice(0, 500)}`);
      await sleep(3000 * (i + 1));
    }
  }
}

if (MODE === "setup") {
  const bed = readFileSync(rest[0], "utf8").trim();
  const c = (chain, op, ...ok) => commit(bed, chain, op, ...ok);
  await c(accountShard(INSTALL), { InitPlacement: { owner: INSTALL, record: TRI } }, "RecordExists");
  await c(`authz:${INSTALL}`, { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
  const account = async (id, login, kind) => {
    await c(accountShard(id), { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
    await c(accountShard(id), { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
    await c(loginShard(login), { ClaimLogin: { login, kind, account: id } }, "Taken");
    await c(accountShard(id), { SetAccountLogin: { account: id, login } });
    await c(`authz:${id}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
  };
  for (const [login, id] of Object.entries(USERS)) {
    await account(id, login, "User");
    await c(`identity:${id}`, { Create: { login, kind: "User", created: Date.now() } }, "AlreadyCreated");
    const path = join(OUT, `${login}.pat`);
    if (!existsSync(path)) {
      const t = pat();
      await c(`tokens:${t.shard}`, { Store: { hash: t.hash, kind: "Pat", account: id, scopes: 1, expires: null } });
      await c(`identity:${id}`, { AddCredential: { credential: { Token: { hash: t.hash, kind: "Pat" } }, title: "l010" } });
      writeFileSync(path, t.text, { mode: 0o600 });
    }
    log(`${login} = ${id}`);
  }
  await account(ORG.id, ORG.login, "Org");
  for (const id of Object.values(USERS)) await c(`authz:${ORG.id}`, { SetMember: { user: id, role: "Admin" } });
  // The verifying key the driver signs `ghs_` tokens with, beside whatever keys the install holds.
  if (!existsSync(join(OUT, "mint.pem"))) {
    const { privateKey } = generateKeyPairSync("ed25519");
    writeFileSync(join(OUT, "mint.pem"), privateKey.export({ type: "pkcs8", format: "pem" }), { mode: 0o600 });
  }
  const priv = { key: readFileSync(join(OUT, "mint.pem"), "utf8"), format: "pem" };
  const { createPublicKey } = await import("node:crypto");
  const pub = Buffer.from(createPublicKey(priv).export({ format: "jwk" }).x, "base64url");
  await c("tokens:0", { PutVerifyingKey: { kid: KID, key: [...pub], retired: null } });
  // The App, as tests/am1/rest/apps.mjs registers one, flagged ThirdParty with a confine prefix.
  const slug = "l10-agent";
  if (!state.app) {
    const o = await c(slugShard(slug), { ClaimSlug: { slug, owner: INSTALL } }, "Taken");
    state.app = o?.ok?.out?.App;
    if (!state.app) throw new Error(`the slug's App id is unknown: ${JSON.stringify(o)}`);
    save();
  }
  const app = state.app, client = `Iv1.${app.toString(16).padStart(16, "0")}`;
  const der = createPublicKey(generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey).export({ type: "spki", format: "der" });
  state.created ??= Date.now();
  const record = { id: app, slug, name: slug, client, keys: [{ id: 1, public: [...der], created: state.created }], permissions: PERMS,
    events: [], webhook: null, webhook_secret: null, client_secrets: [], callbacks: [], public: true };
  if (!state.appRecorded) { await c(`authz:${INSTALL}`, { PutApp: { record } }); state.appRecorded = true; save(); }
  await c(appShard(app), { RegisterApp: { app, owner: INSTALL } }, "Taken", "Exists");
  await c(clientShard(client), { RegisterClient: { client, owner: INSTALL, app } }, "Taken", "Exists");
  await c(installationShard(INSTALLATION), { RegisterInstallation: { id: INSTALLATION, app, owner: ORG.id } }, "Taken", "Exists");
  await c(`authz:${ORG.id}`, { Install: { id: INSTALLATION, row: { app, repos: "All", permissions: PERMS }, app_owner: INSTALL } });
  await c(`authz:${INSTALL}`, { PutAgentApp: { app, kind: "ThirdParty", confine: CONFINE } });
  log(`App ${slug} = ${app}, installation ${INSTALLATION} on ${ORG.login}, ThirdParty confine ${CONFINE}, kid ${KID}`);
  // The repository and its main.
  const a = patOf("l10a");
  let r = await api("GET", `/api/v3/repos/${FULL}`, a);
  if (r.status !== 200) r = { body: must(await api("POST", `/api/v3/orgs/${ORG.login}/repos`, a, { name: REPO, private: true }), "create repo") };
  state.repo = r.body.id;
  save();
  if (!existsSync(WT)) {
    execFileSync("git", ["init", "-q", "-b", "main", WT]);
    git(["remote", "add", "origin", `${EDGE}/${FULL}.git`], a);
    writeFileSync(join(WT, "README"), "mono\n");
    git(["add", "README"], a);
    git(["commit", "-q", "-m", "Initial commit"], a);
  }
  await push("HEAD:refs/heads/main", a);
  log(`${FULL} = repo:${state.repo}, main ${git(["rev-parse", "HEAD"], a).trim()}`);
} else if (MODE === "push" || MODE === "late") {
  const total = MODE === "late" ? (state.pushed ?? 0) + 4 : Number(rest[1] ?? 10_000);
  const a = patOf("l10a"), b = patOf("l10b"), c3 = patOf("l10c");
  const V1 = `/api/graftyard/v1/repos/${FULL}`;
  const expect = existsSync(join(OUT, "expect.json")) ? JSON.parse(readFileSync(join(OUT, "expect.json"), "utf8")) : {};
  state.late ??= [];
  state.sessions ??= 0;
  state.pushed ??= 0;
  state.kinds ??= {};
  state.merged ??= 0;
  const saveAll = () => { save(); writeFileSync(join(OUT, "expect.json"), JSON.stringify(expect)); };
  // mulberry32, seeded by the sessions so far, so a resumed run picks the same kinds and sizes.
  let seed = (16 + state.sessions * 7919) >>> 0;
  const rnd = () => {
    seed = (seed + 0x6d2b79f5) >>> 0;
    let t = Math.imul(seed ^ (seed >>> 15), seed | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
  const int = (lo, hi) => lo + Math.floor(rnd() * (hi - lo + 1));
  const kindOf = () => { const x = rnd(); return MODE === "late" ? "run" : x < 0.4 ? "run" : x < 0.7 ? "claude" : x < 0.9 ? "notes" : "forged"; };
  const live = [];
  const runTasks = () => live.filter((s) => s.kind === "run" && s.task).map((s) => s.task);
  const t0 = Date.now();
  let planned = state.pushed;

  async function start() {
    const n = Math.min(int(5, 15), total - planned);
    planned += n;
    const k = state.sessions++;
    const s = { sid: `s${String(k).padStart(5, "0")}-${randomBytes(4).toString("hex")}`, kind: kindOf(), left: n, made: [] };
    s.ref = `refs/heads/claude/${s.sid}`;
    const baseRef = `refs/l010/base/${s.sid}`;
    // By URL, so concurrent fetches never race on `refs/remotes/origin/main`.
    await gitAsync(["fetch", "-q", "--no-write-fetch-head", `${EDGE}/${FULL}.git`, `+refs/heads/main:${baseRef}`], a);
    s.base = git(["rev-parse", baseRef], a).trim();
    git(["update-ref", "-d", baseRef], a);
    s.tip = s.base;
    if (s.kind !== "forged") {
      const t = must(await api("POST", `${V1}/tasks`, ghs(), { kind: "external", session: s.sid, summary: `l010 ${s.kind}` }), `task ${s.sid}`);
      s.task = t.id;
    } else {
      // A Graftyard-Session URL naming another session's live task, or a task id that is none.
      const victims = runTasks();
      s.victim = victims.length ? victims[int(0, victims.length - 1)] : `${state.app}.not-a-task`;
    }
    live.push(s);
    return s;
  }

  function trailer(s, k) {
    const signed = int(0, 1) === 1;
    const head = `l010 ${s.kind} ${s.sid} commit ${k}\n\nReplayed agent work, change ${k} of session ${s.sid}.\n`;
    const block = signed ? `\nSigned-off-by: Agent <agent@example.com>\n` : "\n";
    const origin = `https://${HOST}/${FULL}/_graftyard/sessions`;
    const t = { run: `Graftyard-Session: ${origin}/${s.task}`, claude: `Claude-Session: https://claude.ai/code/${s.sid}`,
      notes: "Co-Authored-By: Claude <noreply@anthropic.com>", forged: `Graftyard-Session: ${origin}/${s.victim}` }[s.kind];
    return `${head}${block}${t}\n`;
  }

  async function step(s) {
    const cut = Math.min(int(1, 4), s.left);
    git(["checkout", "-q", "--detach", s.tip], a);
    const shas = [];
    for (let i = 0; i < cut; i++) {
      const k = s.made.length + i;
      const f = join("s", s.sid, `${k}.txt`);
      mkdirSync(join(WT, "s", s.sid), { recursive: true });
      writeFileSync(join(WT, f), `${s.sid} ${k} ${randomBytes(6).toString("hex")}\n`);
      git(["add", f], a);
      writeFileSync(join(OUT, "msg"), trailer(s, k));
      git(["commit", "-q", "-F", join(OUT, "msg")], a);
      shas.push(git(["rev-parse", "HEAD"], a).trim());
    }
    await pushSha(shas.at(-1), s.ref, s.kind === "forged" ? a : ghs());
    s.tip = shas.at(-1);
    s.made.push(...shas);
    s.left -= cut;
    state.pushed += cut;
    if (MODE === "late") state.late.push(...shas);
    if (!s.pr) {
      const hdr = s.task ? { "x-graftyard-agent-session": s.task } : {};
      // `OpenPr` pins the base's sha the edge read; a squash merge on main between that read and the leader's decide
      // answers 422 `base invalid` (the open was not committed), so it is retried and counted (`state.baseRetries`).
      let r;
      for (let i = 0; ; i++) {
        r = await api("POST", `/api/v3/repos/${FULL}/pulls`, s.kind === "forged" ? a : ghs(),
          { title: `l010 ${s.kind} ${s.sid}`, head: s.ref.replace("refs/heads/", ""), base: "main", body: `session ${s.sid}`, draft: true }, hdr);
        if (!(r.status === 422 && r.body?.errors?.[0]?.field === "base") || i >= 5) break;
        state.baseRetries = (state.baseRetries ?? 0) + 1;
        await sleep(500 * (i + 1));
      }
      const pr = must(r, `pr ${s.sid}`);
      s.pr = { n: pr.number, node: pr.node_id };
    }
  }

  async function finish(s) {
    if (MODE !== "late") {
      for (const sha of s.made) expect[sha] = s.kind === "run" ? `session:${s.task}` : `pr:${s.pr.n}`;
    }
    if (s.task) must(await api("PATCH", `${V1}/tasks/${s.task}`, ghs(), { state: "completed" }), `complete ${s.task}`);
    state.kinds[s.kind] = (state.kinds[s.kind] ?? 0) + s.made.length;
    if (MODE !== "late" && int(0, 1) === 1) {
      const ready = await gql(a, "mutation($i: MarkPullRequestReadyForReviewInput!) { markPullRequestReadyForReview(input: $i) { pullRequest { number } } }",
        { i: { pullRequestId: s.pr.node } });
      if (ready.body?.errors) throw new Error(`ready #${s.pr.n}: ${JSON.stringify(ready.body.errors).slice(0, 300)}`);
      for (const who of [b, c3]) {
        const review = await gql(who, "mutation($i: AddPullRequestReviewInput!) { addPullRequestReview(input: $i) { pullRequestReview { id } } }",
          { i: { pullRequestId: s.pr.node, event: "APPROVE" } });
        if (review.body?.errors) throw new Error(`approve #${s.pr.n}: ${JSON.stringify(review.body.errors).slice(0, 300)}`);
      }
      let r;
      for (let i = 0; ; i++) {
        r = await api("PUT", `/api/v3/repos/${FULL}/pulls/${s.pr.n}/merge`, b, { merge_method: "squash", sha: s.tip });
        if (r.status !== 409 || i >= 5) break;
        state.mergeRetries = (state.mergeRetries ?? 0) + 1;
        await sleep(1000 * (i + 1));
      }
      const m = must(r, `merge #${s.pr.n}`);
      expect[m.sha] = `pr:${s.pr.n}`;
      state.merged++;
    }
    saveAll();
  }

  // L010_PAR sessions at once (default 8; `late` runs one), each on its own ref and run to its end. SIGTERM drains:
  // no session starts after it, and every session in flight pushes its remaining commits and finishes, so the state
  // and expect.json name every commit pushed; a rerun resumes from them.
  const PAR = MODE === "late" ? 1 : Number(process.env.L010_PAR ?? 8);
  const done0 = state.pushed;
  let draining = false, finished = 0;
  process.on("SIGTERM", () => { if (!draining) log(`SIGTERM: draining ${live.length} sessions in flight`); draining = true; });
  async function worker() {
    while (!draining && planned < total) {
      const s = await start();
      while (s.left > 0) await step(s);
      live.splice(live.indexOf(s), 1);
      await finish(s);
      if (++finished % 10 === 0) {
        const per = (Date.now() - t0) / 1000 / Math.max(1, state.pushed - done0);
        log(`${state.pushed} commits in ${state.sessions} sessions, ${state.merged} squashed, ${Object.keys(expect).length} expected; ${per.toFixed(2)} s a commit at ${running} at once; admission 429s ${state.admission ?? 0}, base retries ${state.baseRetries ?? 0}, merge retries ${state.mergeRetries ?? 0}`);
      }
    }
  }
  // `<out>/par`, read every 30 s, raises the sessions at once without a restart.
  let running = 0;
  const all = [];
  const spawn = () => { running++; all.push(worker().finally(() => running--)); };
  for (let i = 0; i < PAR; i++) spawn();
  const tick = MODE === "late" ? null : setInterval(() => {
    const want = existsSync(join(OUT, "par")) ? Number(readFileSync(join(OUT, "par"), "utf8")) : PAR;
    if (running < want && !draining && planned < total) log(`sessions at once: ${running} -> ${want}`);
    while (running < want && !draining && planned < total) spawn();
  }, 30_000);
  while (all.length) await Promise.all(all.splice(0));
  clearInterval(tick);
  saveAll();
  if (draining) { log(`drained at ${state.pushed} commits, ${Object.keys(expect).length} expected`); process.exit(5); }
  log(`${MODE}: ${state.pushed} commits, ${state.sessions} sessions, ${state.merged} squash merges, ${Object.keys(expect).length} expected, kinds ${JSON.stringify(state.kinds)}; admission 429s ${state.admission ?? 0}, base retries ${state.baseRetries ?? 0}, merge retries ${state.mergeRetries ?? 0}`);
} else if (MODE === "adopt") {
  // After a push that was stopped without draining (its sessions in flight lived only in memory): every
  // `refs/heads/claude/*` tip on the server that expect.json does not hold is a session whose pushed commits the server
  // acknowledged, so each becomes expected as `finish` would make it: its task (from the `Graftyard-Session` trailer
  // of a run session, or the one named for it) completed, its pull request found or opened, and every commit on the
  // ref above main's history expected to that task or pull request. The count is then recomputed from expect.json.
  const a = patOf("l10a");
  const V1 = `/api/graftyard/v1/repos/${FULL}`;
  const expect = JSON.parse(readFileSync(join(OUT, "expect.json"), "utf8"));
  const tips = git(["ls-remote", "origin", "refs/heads/claude/*"], a).trim().split("\n").filter(Boolean).map((l) => l.split("\t"));
  const adopted = [];
  for (const [tip, ref] of tips) {
    if (expect[tip]) continue;
    const sid = ref.replace("refs/heads/claude/", "");
    git(["fetch", "-q", "--no-write-fetch-head", "origin", `+${ref}:refs/l010/adopt/${sid}`, "+refs/heads/main:refs/l010/adopt-main"], a);
    const shas = git(["rev-list", "--reverse", `refs/l010/adopt/${sid}`, "--not", "refs/l010/adopt-main"], a).trim().split("\n").filter(Boolean);
    const msg = git(["log", "-1", "--format=%B", tip], a);
    const kind = msg.match(/^l010 (\w+) /)?.[1];
    if (!kind || !shas.length) throw new Error(`adopt ${ref}: not a session (${kind}, ${shas.length} commits)`);
    const named = msg.match(/Graftyard-Session: \S+\/_graftyard\/sessions\/(\S+)/)?.[1];
    // A task's id is `<app>.<session>`; a run session's commits name it.
    const task = kind === "forged" ? null : named && kind === "run" ? named : `${state.app}.${sid}`;
    const token = kind === "forged" ? a : ghs();
    let pr = must(await api("GET", `/api/v3/repos/${FULL}/pulls?state=all&head=${ORG.login}:claude/${sid}`, a), `pulls ${sid}`)[0];
    if (!pr) {
      const hdr = task ? { "x-graftyard-agent-session": task } : {};
      pr = must(await api("POST", `/api/v3/repos/${FULL}/pulls`, token,
        { title: `l010 ${kind} ${sid}`, head: `claude/${sid}`, base: "main", body: `session ${sid}`, draft: true }, hdr), `pr ${sid}`);
    }
    if (task) must(await api("PATCH", `${V1}/tasks/${task}`, ghs(), { state: "completed" }), `complete ${task}`, 409);
    for (const sha of shas) expect[sha] = kind === "run" ? `session:${task}` : `pr:${pr.number}`;
    state.kinds[kind] = (state.kinds[kind] ?? 0) + shas.length;
    adopted.push({ sid, kind, commits: shas.length, pr: pr.number, task });
    git(["update-ref", "-d", `refs/l010/adopt/${sid}`], a);
  }
  // A squash merge that committed after the last save: a commit on main's first-parent line no expectation names,
  // whose title ends in its pull request's number.
  git(["fetch", "-q", "--no-write-fetch-head", "origin", "+refs/heads/main:refs/l010/adopt-main"], a);
  const squashes = [];
  for (const sha of git(["rev-list", "--first-parent", "refs/l010/adopt-main"], a).trim().split("\n")) {
    const n = expect[sha] ? null : git(["log", "-1", "--format=%s", sha], a).match(/\(#(\d+)\)$/)?.[1];
    if (n) { expect[sha] = `pr:${n}`; state.merged = (state.merged ?? 0) + 1; squashes.push(sha); }
  }
  if (squashes.length) log(`adopted ${squashes.length} squash commits: ${squashes.join(" ")}`);
  state.pushed = Object.values(expect).length - (state.merged ?? 0);
  state.adopted = [...(state.adopted ?? []), ...adopted];
  save(); writeFileSync(join(OUT, "expect.json"), JSON.stringify(expect));
  log(`adopted ${adopted.length} sessions, ${adopted.reduce((n, x) => n + x.commits, 0)} commits: ${JSON.stringify(adopted)}`);
  log(`now ${state.pushed} commits pushed, ${Object.keys(expect).length} expected`);
} else if (MODE === "resolve") {
  const label = rest[1];
  const a = patOf("l10a");
  const expect = JSON.parse(readFileSync(join(OUT, "expect.json"), "utf8"));
  // `late` reads only the late session's commits (their answers on the source, before the restore).
  const onlyLate = label === "late";
  const shas = onlyLate ? [...(state.late ?? [])] : [...Object.keys(expect), ...(state.late ?? [])];
  const got = {};
  let next = 0, done = 0;
  const t0 = Date.now();
  async function one(sha) {
    const r = await api("GET", `/api/v3/repos/${FULL}/commits/${sha}`, a, undefined, { accept: AGENT_MT });
    // GitHub answers a sha the repository lacks 422 "No commit found for SHA".
    if (r.status === 404 || r.status === 422 && /No commit found/.test(r.body?.message ?? "")) return "missing";
    if (r.status !== 200) return `error ${r.status}`;
    const p = r.body?.graftyard_provenance;
    if (!p) return "no graftyard_provenance";
    const linked = (p.sources ?? []).find((x) => x.kind === "session" && x.linked);
    if (linked) return `session:${linked.id}`;
    return p.pr?.number ? `pr:${p.pr.number}` : "none";
  }
  await Promise.all(Array.from({ length: Number(process.env.L010_READS ?? 8) }, async () => {
    while (next < shas.length) {
      const sha = shas[next++];
      got[sha] = await one(sha);
      if (++done % 1000 === 0) log(`${done} of ${shas.length} read`);
    }
  }));
  const keys = onlyLate ? [] : Object.keys(expect);
  const wrong = keys.filter((s) => got[s] !== expect[s]);
  const resolved = keys.filter((s) => /^(session|pr):/.test(got[s])).length;
  const late = Object.fromEntries((state.late ?? []).map((s) => [s, got[s]]));
  const lateBad = process.env.LATE_ABSENT ? Object.values(late).filter((v) => v !== "missing").length : 0;
  const report = { label, at: new Date().toISOString(), secs: Math.round((Date.now() - t0) / 1000), commits: keys.length, resolved,
    asExpected: keys.length - wrong.length, sessions: keys.filter((s) => got[s].startsWith("session:")).length,
    prs: keys.filter((s) => got[s].startsWith("pr:")).length, kinds: state.kinds, merged: state.merged,
    wrong: wrong.length, wrongSample: wrong.slice(0, 10).map((s) => ({ sha: s, want: expect[s], got: got[s] })), late, got };
  writeFileSync(join(OUT, `resolve-${label}.json`), JSON.stringify(report));
  log(`${label}: ${resolved} of ${keys.length} resolve to a session or PR, ${report.asExpected} as expected (${report.sessions} sessions, ${report.prs} PRs); late: ${JSON.stringify(Object.values(late))}`);
  for (const w of report.wrongSample) log(`  WRONG ${w.sha}: want ${w.want}, got ${w.got}`);
  const lateMissing = onlyLate && Object.values(late).some((v) => !/^(session|pr):/.test(v));
  process.exit(wrong.length || lateBad || lateMissing ? 1 : 0);
} else {
  console.error("usage: l010.mjs setup|push|late|resolve <edge> ...");
  process.exit(2);
}
