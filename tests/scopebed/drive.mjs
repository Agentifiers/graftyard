// scopebed's requests (`run.sh`): BF-88 through the edge's own wasm, as gh and git send them.
// Seeds, as the operator through `/_bed/identity`: the install's org with site admin `ssite`, org `korg` with its admin
// `kadmin`, and `korg/priv`, a private repository (no settings row is private). `kadmin` gets four `ghp_`s, stored as
// 0x11.6 stores them: `read:org` only, `public_repo`, `repo`, and `repo workflow delete_repo admin:org
// admin:public_key` (`all`); and `old`, stored as before (`scopes: 1`). `ssite` impersonates `kadmin` asking `read:user`
// (`POST /admin/users/kadmin/authorizations`). Each token is sent to:
//   a private repository read (`GET /repos/korg/priv`) and write (`POST .../issues`), an org read
//   (`GET /orgs/korg/teams`) and write (`POST /orgs/korg/teams`), a key add (`POST /user/keys`), a workflow push (git
//   receive-pack of a commit adding `.github/workflows/ci.yml`), and a repository delete (`DELETE /repos/korg/r-<t>`,
//   a repository made for it), then `GET /user` for its `X-OAuth-Scopes`.
// Each answer is checked against what the token's scopes allow: within them it works (2xx, or the push's `ok`); outside
// them it is 403 with `X-Accepted-OAuth-Scopes` naming what it needs (a private repository's read is 404, as GHES hides
// one from a token without `repo`), and a refused push is git's `ng`. `old` reaches everything `repo` did before. The
// replies that render GHES shapes are written to `$GRAFTYARD_REPLIES` for `crates/api/gh/validate.py` when it is set.
// No token is printed.
//   node tests/scopebed/drive.mjs <front url> <shard-server url>
import { createHash, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [F] = process.argv.slice(2);
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const INSTALL = 1, ORG = 7400001, ADMIN = 7400002, SITE = 7400003;
const LOGINS = { [INSTALL]: "kinstall", [ORG]: "korg", [ADMIN]: "kadmin", [SITE]: "ssite" };
// ScopeSet's bits (`crates/identity/src/tokens.rs`, `NAMES`): bit i is NAMES[i]; bit 40 marks a named set.
const NAMES = ["repo", "repo:status", "repo_deployment", "public_repo", "repo:invite", "security_events",
  "admin:repo_hook", "write:repo_hook", "read:repo_hook", "admin:org", "write:org", "read:org", "admin:public_key",
  "write:public_key", "read:public_key", "admin:org_hook", "gist", "notifications", "user", "read:user", "user:email",
  "user:follow", "delete_repo", "write:packages", "read:packages", "delete:packages", "admin:gpg_key", "write:gpg_key",
  "read:gpg_key", "workflow"];
const named = (...s) => 2 ** 40 + s.reduce((n, x) => n + 2 ** NAMES.indexOf(x), 0);

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const repoShard = (id) => shard("graftyard/names/repo/", be64(id));
const REPLIES = process.env.GRAFTYARD_REPLIES;

let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };

async function mk(chain) {
  const r = await fetch(`${F}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(TRI))}`);
  const v = await r.json();
  if (v.role !== "leader") throw new Error(`mk ${chain}: ${JSON.stringify(v)}`);
}
async function commit(chain, op, ...allowed) {
  const r = await fetch(`${F}/_bed/identity`, { method: "POST", headers: { "x-bed-token": "cw-bed" },
    body: JSON.stringify({ chain, cmd: { cred: OP, op } }) });
  const v = await r.json();
  if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 300)}`);
  }
  return v.outcome;
}
function token() {
  const A = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  const secret = Array.from(randomBytes(30), (b) => A[b % 62]).join("");
  let crc = 0xffffffff;
  for (const c of Buffer.from(secret)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A[v % 62]; v = Math.floor(v / 62); }
  const h = createHash("sha256").update("graftyard/token/").update(secret).digest();
  return { text: `ghp_${secret}${tail.join("")}`, hash: [...h], shard: h.readUInt32BE(0) % 3072 };
}
// `TokenFields` with nothing set: a `ghp_`'s row carries none of them.
const FIELDS = { sso_orgs: [], app: null, client: null, permissions: null, resource_owner: null, repos: null,
  paired: null, grant: null, write: null };
async function pat(account, scopes) {
  const t = token();
  await mk(`tokens:${t.shard}`).catch(() => {});
  const op = { StoreWith: { hash: t.hash, kind: "Pat", account, scopes, expires: null, fields: FIELDS } };
  await commit(`tokens:${t.shard}`, op);
  return t.text;
}

// ---- seed ----
await mk("ids");
for (const a of [INSTALL, ORG, ADMIN, SITE]) {
  const login = LOGINS[a], kind = a === INSTALL || a === ORG ? "Org" : "User";
  for (const c of new Set([`names:${accountShard(a)}`, `names:${loginShard(login)}`])) await mk(c);
  await commit(`names:${accountShard(a)}`, { PutAccount: { id: a, suspended: false, sessions_not_before: 0 } }, "Exists");
  await commit(`names:${accountShard(a)}`, { InitPlacement: { owner: a, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: a } }, "Taken");
  await commit(`names:${accountShard(a)}`, { SetAccountLogin: { account: a, login } }, "Exists");
  await commit(`authz:${a}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
  if (kind === "User") await commit(`identity:${a}`, { Create: { login, kind, created: Date.now() } }, "AlreadyCreated");
}
await commit(`authz:${INSTALL}`, { SetMember: { user: SITE, role: "Admin" } });
await commit(`authz:${ORG}`, { SetMember: { user: ADMIN, role: "Admin" } });
async function repo(name) {
  const id = (await commit(`authz:${ORG}`, { CreateRepo: { name } }))?.ok?.out?.Repo?.repo;
  await mk(`names:${repoShard(id)}`);
  await commit(`names:${repoShard(id)}`, { RepoOwner: { repo: id, owner: ORG } });
  return id;
}
await repo("priv");
const T = {
  readorg: await pat(ADMIN, named("read:org")),
  public: await pat(ADMIN, named("public_repo")),
  repo: await pat(ADMIN, named("repo")),
  all: await pat(ADMIN, named("repo", "workflow", "delete_repo", "admin:org", "admin:public_key")),
  old: await pat(ADMIN, 1),
};
const site = await pat(SITE, 1);

// ---- HTTP ----
async function http(method, path, { body, tok } = {}) {
  const headers = { "user-agent": "scopebed", accept: "application/vnd.github+json", "x-cw-host": "1" };
  if (tok) headers.authorization = `token ${tok}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  const r = await fetch(`${F}/api/v3${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text, h: (k) => r.headers.get(k) };
}
const keep = (c, method, path, r) => REPLIES && writeFileSync(`${REPLIES}/scopebed_${c}.rest.json`,
  JSON.stringify({ method, path, status: r.status, body: r.json }));

// The impersonation token, asked with `read:user`: its reply says what it stores.
const imp = await http("POST", "/admin/users/kadmin/authorizations", { tok: site, body: { scopes: ["read:user"] } });
check(imp.status === 201 && JSON.stringify(imp.json?.scopes) === '["read:user"]' && imp.h("x-oauth-scopes") === "read:user",
  `impersonation asked read:user: ${imp.status} scopes ${JSON.stringify(imp.json?.scopes)} header ${imp.h("x-oauth-scopes")}`);
keep("impersonate", "POST", "/admin/users/{username}/authorizations", imp);
T.imp = imp.json?.token;

// One commit adding a workflow, and its pack, made with git.
const g = mkdtempSync(join(tmpdir(), "scopebed-git-"));
const env = { ...process.env, GIT_AUTHOR_NAME: "k", GIT_AUTHOR_EMAIL: "k@x", GIT_COMMITTER_NAME: "k", GIT_COMMITTER_EMAIL: "k@x" };
const git = (...a) => execFileSync("git", ["-C", g, ...a], { env });
git("init", "-q");
execFileSync("sh", ["-c", `mkdir -p ${g}/.github/workflows && echo 'on: push' > ${g}/.github/workflows/ci.yml`]);
git("add", ".");
git("commit", "-qm", "ci");
const tip = git("rev-parse", "HEAD").toString().trim();
const pack = execFileSync("sh", ["-c", `git -C ${g} rev-list --objects HEAD | git -C ${g} pack-objects --stdout -q`]);
const pkt = (s) => { const b = Buffer.from(s); return Buffer.concat([Buffer.from((b.length + 4).toString(16).padStart(4, "0")), b]); };
async function push(tok, ref) {
  const body = Buffer.concat([pkt(`${"0".repeat(40)} ${tip} ${ref}\0 report-status agent=git/2.43\n`), Buffer.from("0000"), pack]);
  const r = await fetch(`${F}/korg/priv.git/git-receive-pack`, { method: "POST", body, headers: {
    authorization: "Basic " + Buffer.from(`x:${tok}`).toString("base64"), "x-cw-host": "1",
    "content-type": "application/x-git-receive-pack-request" } });
  const t = Buffer.from(await r.arrayBuffer()).toString("latin1");
  return { status: r.status, ok: t.includes(`ok ${ref}`), text: t.replace(/[^\x20-\x7e\n]/g, "").slice(0, 200) };
}

// What each token may do, from GHES 3.22's scope rules: [read private, write private, org read, org write, key add,
// workflow push, delete].
const MAY = {
  readorg: [0, 0, 1, 0, 0, 0, 0],
  public: [0, 0, 0, 0, 0, 0, 0],
  repo: [1, 1, 0, 0, 0, 0, 0],
  all: [1, 1, 1, 1, 1, 1, 1],
  imp: [0, 0, 0, 0, 0, 0, 0],
  old: [1, 1, 1, 1, 1, 1, 1],
};
const WANT_HEADER = {
  readorg: "read:org", public: "public_repo", repo: "repo",
  all: "admin:org, admin:public_key, delete_repo, repo, workflow", imp: "read:user", old: "repo",
};
let n = 0;
for (const [name, tok] of Object.entries(T)) {
  const may = MAY[name];
  const refused = (r, accepted, what) => {
    const ok = r.status === 403 && r.h("x-accepted-oauth-scopes") === accepted && r.h("x-oauth-scopes") === WANT_HEADER[name];
    check(ok, `${name} ${what}: refused ${r.status}, accepted [${r.h("x-accepted-oauth-scopes")}], has [${r.h("x-oauth-scopes")}]`);
  };
  const works = (r, what, ...statuses) => check(statuses.includes(r.status), `${name} ${what}: ${r.status}`);
  // A private repository: hidden without `repo`, as GHES hides it.
  const read = await http("GET", "/repos/korg/priv", { tok });
  if (may[0]) works(read, "private read", 200); else check(read.status === 404, `${name} private read hidden: ${read.status}`);
  if (name === "repo") keep("repo_read", "GET", "/repos/{owner}/{repo}", read);
  // A write asks `public_repo` or `repo`; with `public_repo` alone the private repository stays hidden.
  const issue = await http("POST", "/repos/korg/priv/issues", { tok, body: { title: `t ${name}` } });
  if (may[1]) works(issue, "private write", 201);
  else if (name === "public") check(issue.status === 404, `${name} private write hidden: ${issue.status}`);
  else refused(issue, "public_repo, repo", "private write");
  if (name === "imp") keep("refused_write", "POST", "/repos/{owner}/{repo}/issues", issue);
  const teams = await http("GET", "/orgs/korg/teams", { tok });
  if (may[2]) works(teams, "org read", 200); else refused(teams, "admin:org, read:org, write:org", "org read");
  const team = await http("POST", "/orgs/korg/teams", { tok, body: { name: `team-${name}` } });
  if (may[3]) works(team, "org write", 201); else refused(team, "admin:org", "org write");
  if (name === "readorg") { keep("refused_org_write", "POST", "/orgs/{org}/teams", team); }
  execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", name, "-f", join(g, `k-${name}`)]);
  const key = readFileSync(join(g, `k-${name}.pub`), "utf8").trim();
  const k = await http("POST", "/user/keys", { tok, body: { title: name, key } });
  if (may[4]) works(k, "key add", 201); else refused(k, "admin:public_key, write:public_key", "key add");
  if (name === "readorg") keep("refused_key_add", "POST", "/user/keys", k);
  // git sees a token without `public_repo` or `repo` refused with 403, a private repository hidden from `public_repo`
  // alone with 404, and `repo` without `workflow` refused per ref with `ng`, as GitHub refuses it.
  const p = await push(tok, `refs/heads/ci-${name}`);
  const ng = p.text.split("\n").find((l) => l.includes("ng ")) ?? "";
  if (may[5]) check(p.status === 200 && p.ok, `${name} workflow push: ${p.status} ${p.ok ? "ok" : p.text}`);
  else if (name === "repo") check(p.status === 200 && !p.ok && ng.includes("without `workflow` scope"), `${name} workflow push refused: ${ng}`);
  else if (name === "public") check(p.status === 404, `${name} workflow push hidden: ${p.status}`);
  else check(p.status === 403 && !p.ok, `${name} workflow push refused: ${p.status} ${p.text.trim().slice(0, 80)}`);
  await repo(`r-${name}`);
  const del = await http("DELETE", `/repos/korg/r-${name}`, { tok });
  if (may[6]) works(del, "repository delete", 204); else refused(del, "delete_repo", "repository delete");
  if (name === "repo") keep("refused_delete", "DELETE", "/repos/{owner}/{repo}", del);
  const me = await http("GET", "/user", { tok });
  check(me.status === 200 && me.h("x-oauth-scopes") === WANT_HEADER[name],
    `${name} GET /user X-OAuth-Scopes: [${me.h("x-oauth-scopes")}], want [${WANT_HEADER[name]}]`);
  n++;
}
console.log(`${n} tokens, ${bad} failures`);
process.exit(bad ? 1 : 0);
