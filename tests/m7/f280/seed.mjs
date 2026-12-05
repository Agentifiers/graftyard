// F280's residency row seed (`tests/m7/results/f280-residency-hosted-plan.md`, step 2), through a test-faults edge's
// `/_bed/identity` as the operator, as `tests/m7/wp10/seed.mjs` does. Run after the edge day: the pushes to the
// `Eu2w` org must go through F317's push tee.
//   - `Tri` users `${P}tri` and `${P}tri2`, each with an `Identity` chain and a PAT;
//   - `Eu2w` orgs `${P}eu` and `${P}eu2` on sites [1, 2, 0], home 1 (weur and apac Full, enam the Witness), both
//     administered by `${P}tri`;
//   - `${P}tri/r`, `${P}eu/home` and `${P}eu/a` created over REST, each pushed over HTTPS with `main`, `dev` and tag
//     `v1`; `r` and `home` carry a 1.5 MiB file, so their pack is stored, not inline (`INLINE_MAX`, 1 MiB).
// Idempotent: rows that exist are kept, a PAT already in <out> is reused, and a repository with a `main` is not pushed
// again. Writes <out>/seed.json and <out>/<login>.pat (0600), never printing a token.
//   node tests/m7/f280/seed.mjs <edge url> <bed token file> <out dir> [--revoke]
// `--revoke` revokes both PATs on their `Tokens` shards and reads each back as 401.
import { createHash, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// The logins' prefix and account ids' base: f280 and 7928000 for the first row, a fresh pair for a rerun.
const P = process.env.P ?? "f280";
const IDS = Number(process.env.IDS ?? 7928000);

const [EDGE, BEDFILE, OUT, FLAG] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const EU2W = { name: "Eu2w", sites: [1, 2, 0], home: 1, generation: 1, moving_from: null, at: 5 };
const USERS = [[IDS + 1, `${P}tri`], [IDS + 2, `${P}tri2`], [IDS + 3, `${P}tri3`]];
const ORGS = [[IDS + 11, `${P}eu`], [IDS + 12, `${P}eu2`]];

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const tokenHash = (text) => createHash("sha256").update("graftyard/token/").update(text.slice(4, 34)).digest();
const tokenShard = (h) => `tokens:${h.readUInt32BE(0) % 3072}`;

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
    if (!v) throw new Error(`${chain} ${Object.keys(op)[0]}: ${r.status} ${t.slice(0, 300)}`);
    if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
      throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 300)}`);
    }
    return v.outcome;
  }
}

async function api(method, path, tok, body) {
  const r = await fetch(`${EDGE}${path}`, {
    method, signal: AbortSignal.timeout(120_000),
    headers: { accept: "application/vnd.github+json", "user-agent": "graftyard-f280/1", authorization: `token ${tok}`,
      ...(body ? { "content-type": "application/json" } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  const t = await r.text();
  let b; try { b = JSON.parse(t); } catch { b = t.slice(0, 200); }
  return { status: r.status, body: b };
}

const pat = (login) => readFileSync(`${OUT}/${login}.pat`, "utf8").trim();

if (FLAG === "--revoke") {
  for (const [, login] of USERS) {
    const p = `${OUT}/${login}.pat`;
    if (!existsSync(p)) continue;
    const h = tokenHash(pat(login));
    await commit(tokenShard(h), { Revoke: { hash: [...h] } });
    console.log(`${login}: revoked; GET /user ${(await api("GET", "/api/v3/user", pat(login))).status}`);
  }
  process.exit(0);
}

const out = existsSync(`${OUT}/seed.json`) ? JSON.parse(readFileSync(`${OUT}/seed.json`, "utf8")) : { accounts: {}, repos: {} };
const now = Date.now();
for (const [id, login, kind, record] of [...USERS.map((u) => [...u, "User", TRI]), ...ORGS.map((o) => [...o, "Org", EU2W])]) {
  await commit(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: id } }, "Taken");
  await commit(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
  await commit(`authz:${id}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
  if (kind === "Org") {
    await commit(`authz:${id}`, { SetMember: { user: USERS[0][0], role: "Admin" } });
  } else {
    await commit(`identity:${id}`, { Create: { login, kind, created: now } }, "AlreadyCreated");
    const p = `${OUT}/${login}.pat`;
    if (!existsSync(p)) {
      const text = token();
      const h = tokenHash(text);
      await commit(tokenShard(h), { Store: { hash: [...h], kind: "Pat", account: id, scopes: 1, expires: null } });
      await commit(`identity:${id}`, { AddCredential: { credential: { Token: { hash: [...h], kind: "Pat" } }, title: "f280 PAT" } });
      writeFileSync(p, text, { mode: 0o600 });
    }
  }
  out.accounts[login] = id;
  console.log(`${login} = ${id} (${record.name})`);
}

// A repository over REST, then one HTTPS push of `main`, `dev` and tag `v1` unless it already has a `main`.
function git(dir, tokFile, args, cwd) {
  return execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${join(dir, "cred.sh")}`,
    "-c", "user.name=f280", "-c", "user.email=f280@x", ...args],
  { cwd, env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 }).toString();
}
async function repo(owner, name, big) {
  const tok = pat(`${P}tri`);
  let r = await api("GET", `/api/v3/repos/${owner}/${name}`, tok);
  if (r.status === 404) {
    const path = owner === `${P}tri` ? "/api/v3/user/repos" : `/api/v3/orgs/${owner}/repos`;
    r = await api("POST", path, tok, { name, private: false });
    if (r.status !== 201) throw new Error(`create ${owner}/${name}: ${r.status} ${JSON.stringify(r.body).slice(0, 200)}`);
  }
  out.repos[`${owner}/${name}`] = { id: r.body.id, node_id: r.body.node_id };
  const dir = mkdtempSync(join(tmpdir(), "f280-"));
  try {
    writeFileSync(join(dir, "tok"), tok, { mode: 0o600 });
    writeFileSync(join(dir, "cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${join(dir, "tok")}")"\n`, { mode: 0o700 });
    const url = `${EDGE}/${owner}/${name}.git`;
    if (git(dir, null, ["ls-remote", url, "refs/heads/main"], dir).trim()) { console.log(`${owner}/${name}: has main, kept`); return; }
    const wt = join(dir, "wt");
    git(dir, null, ["init", "-q", "-b", "main", wt], dir);
    writeFileSync(join(wt, "README.md"), `# ${owner}/${name}\n`);
    if (big) writeFileSync(join(wt, "big.bin"), randomBytes(1536 * 1024));
    git(dir, null, ["add", "-A"], wt); git(dir, null, ["commit", "-q", "-m", "one"], wt);
    git(dir, null, ["tag", "v1"], wt);
    git(dir, null, ["checkout", "-q", "-b", "dev"], wt);
    writeFileSync(join(wt, "dev.txt"), "dev\n");
    git(dir, null, ["add", "-A"], wt); git(dir, null, ["commit", "-q", "-m", "dev"], wt);
    git(dir, null, ["push", "-q", url, "main", "dev", "v1"], wt);
    console.log(`${owner}/${name} = ${r.body.id}: pushed main, dev, v1${big ? " with 1.5 MiB" : ""}`);
  } finally { rmSync(dir, { recursive: true, force: true }); }
}
await repo(`${P}tri`, "r", true);
await repo(`${P}eu`, "home", true);
await repo(`${P}eu`, "a", false);
writeFileSync(`${OUT}/seed.json`, JSON.stringify(out, null, 1), { mode: 0o600 });
console.log(`seed: ${JSON.stringify(out.repos)}`);
