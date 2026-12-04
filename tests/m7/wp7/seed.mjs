// M7-WP7's hosted restore row (`tests/m7/results/m7-wp7-restore.md`): the source install's writes, through a
// test-faults edge's `/_bed/identity` as the operator (as `tests/m7/wp11/seed.mjs` does) and the public routes.
//   node tests/m7/wp7/seed.mjs a <edge> <bed token file> <out dir>   set A, before the cutoff
//   node tests/m7/wp7/seed.mjs b <edge> <bed token file> <out dir>   set B, after the cutoff
// Set A: users `m7ra` and `m7rb`, each with a login, `Placement`, `Authz`, `Identity` and two PATs (`keep`, `late`);
// an org `m7rorg` with `m7ra` as admin; `m7ra`'s user-owned repository `own` with two pushes over HTTPS; the org's
// repository `orgrepo` with one push; `m7ra`'s `big` with six inline pushes of 900 KB (BIG_PUSHES, 0 to leave it out);
// and two SSH keys on `m7ra` through `POST /user/keys` (`keep`, `late`). Set B:
// `m7ra`'s `late` PAT revoked and its `late` SSH key removed (`DELETE /user/keys/{id}`), one more push to `own`, a
// new repository `after`, and `m7rb`'s login renamed nowhere (left as is). Writes <out>/seed.json (ids, heads, key
// ids) and <out>/<login>-<name>.pat and <out>/<name>.key (0600). Tokens go in headers and a credential helper only.
import { createHash, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [STEP, EDGE, BEDFILE, OUT] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const USERS = [[7310001, "m7ra"], [7310002, "m7rb"]];
const ORG = [7310010, "m7rorg"];
// `big`'s pushes; BIG_PUSHES=0 leaves it out, as the first pair ran.
const BIG_PUSHES = Number(process.env.BIG_PUSHES ?? 6), BIG_BYTES = 900_000;
mkdirSync(OUT, { recursive: true, mode: 0o700 });
const state = existsSync(`${OUT}/seed.json`) ? JSON.parse(readFileSync(`${OUT}/seed.json`)) : { users: {}, keys: {}, repos: {} };
const save = () => writeFileSync(`${OUT}/seed.json`, JSON.stringify(state, null, 2), { mode: 0o600 });
const log = (m) => console.log(`${new Date().toISOString()} ${m}`);

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const repoShard = (r) => shard("graftyard/names/repo/", be64(r));

function token() {
  const A = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  let secret = "";
  while (secret.length < 30) for (const b of randomBytes(32)) if (b < 248 && secret.length < 30) secret += A[b % 62];
  let crc = 0xffffffff;
  for (const c of Buffer.from(secret)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A[v % 62]; v = Math.floor(v / 62); }
  return `ghp_${secret}${tail.join("")}`;
}
const tokenHash = (text) => createHash("sha256").update("graftyard/token/").update(text.slice(4, 34)).digest();

async function commit(chain, op, ...allowed) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/_bed/identity`, {
      method: "POST", headers: { "x-bed-token": BED },
      body: JSON.stringify({ chain, create: chain.startsWith("names:") || chain.startsWith("tokens:"), cmd: { cred: OP, op } }),
      signal: AbortSignal.timeout(120_000),
    });
    const t = await r.text();
    let v; try { v = JSON.parse(t); } catch { v = null; }
    if (!v && i < 3) { await new Promise((ok) => setTimeout(ok, 3000 * (i + 1))); continue; }
    if (!v) throw new Error(`${chain} ${Object.keys(op)[0]}: ${r.status} ${t.slice(0, 400)}`);
    if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
      throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 400)}`);
    }
    return v.outcome;
  }
}

async function api(method, path, pat, body) {
  const headers = { accept: "application/vnd.github+json", "user-agent": "graftyard-m7r", authorization: `token ${pat}` };
  if (body !== undefined) headers["content-type"] = "application/json";
  const r = await fetch(`${EDGE}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(120_000) });
  const t = await r.text();
  let b = null; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 300); }
  return { status: r.status, body: b };
}

const pat = (login, name) => readFileSync(`${OUT}/${login}-${name}.pat`, "utf8").trim();

/** One commit pushed over HTTPS to `full` (`owner/name`) as `login`'s keep PAT; the new head. `bytes` writes that many
 * random bytes as the file, which git cannot compress: under `INLINE_MAX` (1 MiB) the pack rides inline in its entry. */
function push(full, login, file, bytes) {
  const d = mkdtempSync(join(tmpdir(), "m7r-git-"));
  writeFileSync(join(d, "tok"), pat(login, "keep"), { mode: 0o600 });
  writeFileSync(join(d, "cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${d}/tok")"\n`, { mode: 0o700 });
  const g = (args, cwd = join(d, "wt")) => execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${d}/cred.sh`,
    "-c", "user.name=m7r", "-c", "user.email=m7r@x", ...args], { cwd, env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 }).toString();
  const url = `${EDGE}/${full}.git`;
  let cloned = false;
  for (let i = 0; i < 5 && !cloned; i++) {
    try { g(["clone", "-q", url, join(d, "wt")], d); cloned = true; } catch (e) { if (i === 4) throw new Error(`clone ${full}: ${e.stderr}`); execFileSync("sleep", ["3"]); }
  }
  writeFileSync(join(d, "wt", file), bytes ? randomBytes(bytes) : `${file} ${new Date().toISOString()} ${randomBytes(8).toString("hex")}\n`);
  g(["add", file]);
  g(["commit", "-q", "-m", `m7r ${file}`]);
  g(["push", "-q", "origin", "HEAD:refs/heads/main"]);
  return g(["rev-parse", "HEAD"]).trim();
}

async function repo(ownerPath, name) {
  const r = await api("POST", ownerPath, pat("m7ra", "keep"), { name, private: true, auto_init: true });
  if (r.status !== 201 && !(r.status === 422 && state.repos[name])) throw new Error(`create ${name}: ${r.status} ${JSON.stringify(r.body).slice(0, 300)}`);
  if (r.status === 201) state.repos[name] = { id: r.body.id, full: r.body.full_name, heads: [] };
  save();
  log(`repository ${state.repos[name].full} = repo:${state.repos[name].id} (${r.status})`);
}

if (STEP === "a") {
  const now = Date.now();
  for (const [id, login, kind] of [...USERS.map((u) => [...u, "User"]), [...ORG, "Org"]]) {
    await commit(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
    await commit(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
    await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: id } }, "Taken");
    await commit(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
    await commit(`authz:${id}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
    if (kind === "Org") continue;
    await commit(`identity:${id}`, { Create: { login, kind, created: now } }, "AlreadyCreated");
    for (const name of ["keep", "late"]) {
      const path = `${OUT}/${login}-${name}.pat`;
      if (existsSync(path)) continue;
      const text = token();
      const h = tokenHash(text);
      // `scopes: 1` without the NAMED bit is a legacy set, which grants every scope (`Scopes::allows`).
      await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: id, scopes: 1, expires: null } });
      await commit(`identity:${id}`, { AddCredential: { credential: { Token: { hash: [...h], kind: "Pat" } }, title: `m7r ${name}` } });
      writeFileSync(path, text, { mode: 0o600 });
      state.users[login] = { id, ...(state.users[login] ?? {}), [`${name}Shard`]: h.readUInt32BE(0) % 3072 };
    }
    state.users[login] = { ...(state.users[login] ?? {}), id };
    log(`${login} = ${id} with PATs keep and late`);
  }
  await commit(`authz:${ORG[0]}`, { SetMember: { user: USERS[0][0], role: "Admin" } });
  state.org = { id: ORG[0], login: ORG[1] };
  save();
  await repo("/api/v3/user/repos", "own");
  await repo(`/api/v3/orgs/${ORG[1]}/repos`, "orgrepo");
  for (const [name, file] of [["own", "a1.txt"], ["own", "a2.txt"], ["orgrepo", "a1.txt"]]) {
    state.repos[name].heads.push(push(state.repos[name].full, "m7ra", file));
    save();
    log(`push ${state.repos[name].full} ${file}: ${state.repos[name].heads.at(-1)}`);
  }
  // `big` (the restore-time row, `tests/m7/results/m7-wp7-restore-time-plan.md`): BIG_PUSHES inline pushes of BIG_BYTES
  // random bytes, about 5.3 MiB of rows, so the restore posts its chain in pages at `PAGE_BYTES` (4 MiB) and the run
  // measures `restore-pages` hosted.
  if (BIG_PUSHES > 0) {
    await repo("/api/v3/user/repos", "big");
    for (let i = state.repos.big.heads.length; i < BIG_PUSHES; i++) {
      state.repos.big.heads.push(push(state.repos.big.full, "m7ra", `big${i}.bin`, BIG_BYTES));
      save();
      log(`push ${state.repos.big.full} big${i}.bin (${BIG_BYTES} B): ${state.repos.big.heads.at(-1)}`);
    }
  }
  for (const name of ["keep", "late"]) {
    const key = `${OUT}/${name}.key`;
    if (!existsSync(key)) execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", `m7r-${name}`, "-f", key]);
    const r = await api("POST", "/api/v3/user/keys", pat("m7ra", "keep"), { title: `m7r ${name}`, key: readFileSync(`${key}.pub`, "utf8").trim() });
    if (r.status !== 201 && !state.keys[name]) throw new Error(`key ${name}: ${r.status} ${JSON.stringify(r.body).slice(0, 300)}`);
    if (r.status === 201) state.keys[name] = r.body.id;
    save();
    log(`ssh key ${name} = ${state.keys[name]} (${r.status})`);
  }
  for (const [login] of USERS.map((u) => [u[1]])) {
    for (const name of ["keep", "late"]) log(`GET /user as ${login} ${name}: ${(await api("GET", "/api/v3/user", pat(login, name))).status}`);
  }
  log(`GET /orgs/${ORG[1]}: ${(await api("GET", `/api/v3/orgs/${ORG[1]}`, pat("m7ra", "keep"))).status}`);
  state.a_done = new Date().toISOString();
  save();
} else if (STEP === "b") {
  const late = tokenHash(pat("m7ra", "late"));
  await commit(`tokens:${late.readUInt32BE(0) % 3072}`, { Revoke: { hash: [...late] } }, "AlreadyRevoked");
  log(`m7ra late PAT revoked: GET /user ${(await api("GET", "/api/v3/user", pat("m7ra", "late"))).status}`);
  const del = await api("DELETE", `/api/v3/user/keys/${state.keys.late}`, pat("m7ra", "keep"));
  log(`m7ra late SSH key removed: ${del.status}`);
  state.repos.own.heads.push(push(state.repos.own.full, "m7ra", "b1.txt"));
  save();
  log(`push ${state.repos.own.full} b1.txt: ${state.repos.own.heads.at(-1)}`);
  await repo("/api/v3/user/repos", "after");
  state.b_done = new Date().toISOString();
  save();
} else {
  throw new Error("usage: seed.mjs a|b <edge> <bed token file> <out dir>");
}
