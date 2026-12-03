// BF-82's seed (`tests/m7/results/m7-wp10-bf82.md`): through a test-faults edge's `/_bed/identity` as the operator, as
// `tests/m7/wp11/seed.mjs` does: org `bf82org`, its owner `bf82own` (Admin), member `bf82mem` (Member, granted read on
// the private repository `bf82org/priv`, since the org has no base permission), outside collaborator `bf82col`, and
// `bf82new`, the new person who runs `gh auth login`. Each user has a login, `Placement`, an opened `Authz` chain, an
// `Identity` chain with a web password, and a PAT for the API checks. Idempotent: rows that exist are kept, and a PAT
// already in <out> is reused. Writes <out>/seed.json, <out>/password (0600) and <out>/<login>.pat (0600), never
// printing a secret.
//   node tests/m7/wp10/seed.mjs <edge url> <bed token file> <out dir>
import { createHash, pbkdf2Sync, randomBytes } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const [EDGE, BEDFILE, OUT] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const ORG = [7400001, "bf82org"];
const USERS = [[7400002, "bf82own"], [7400003, "bf82mem"], [7400004, "bf82col"], [7400005, "bf82new"]];

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const repoShard = (r) => shard("graftyard/names/repo/", be64(r));
const b64 = (b) => Buffer.from(b).toString("base64").replace(/=+$/, "");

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

const pwPath = `${OUT}/password`;
if (!existsSync(pwPath)) writeFileSync(pwPath, randomBytes(18).toString("base64url"), { mode: 0o600 });
const PASSWORD = readFileSync(pwPath, "utf8").trim();
const salt = randomBytes(16);
const HASH = `$pbkdf2-sha256$100000$${b64(salt)}$${b64(pbkdf2Sync(PASSWORD, salt, 100000, 32, "sha256"))}`;

const out = { org: ORG[1], users: {} };
const now = Date.now();
for (const [id, login, kind] of [[...ORG, "Org"], ...USERS.map((u) => [...u, "User"])]) {
  await commit(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: id } }, "Taken");
  await commit(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
  await commit(`authz:${id}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
  if (kind === "Org") continue;
  await commit(`identity:${id}`, { Create: { login, kind, created: now } }, "AlreadyCreated");
  await commit(`identity:${id}`, { SetPassword: { hash: HASH } });
  const patPath = `${OUT}/${login}.pat`;
  if (!existsSync(patPath)) {
    const text = token();
    const h = tokenHash(text);
    await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: id, scopes: 1, expires: null } });
    await commit(`identity:${id}`, { AddCredential: { credential: { Token: { hash: [...h], kind: "Pat" } }, title: "bf82 PAT" } });
    writeFileSync(patPath, text, { mode: 0o600 });
  }
  out.users[login] = id;
  console.log(`${login} = ${id}`);
}
const [org] = ORG;
await commit(`authz:${org}`, { SetMember: { user: USERS[0][0], role: "Admin" } });
await commit(`authz:${org}`, { SetMember: { user: USERS[1][0], role: "Member" } });
const made = await commit(`authz:${org}`, { CreateRepo: { name: "priv" } }, "Taken", "Exists");
const repo = made?.ok?.out?.Repo?.repo ?? (existsSync(`${OUT}/seed.json`) ? JSON.parse(readFileSync(`${OUT}/seed.json`)).repo : null);
if (!repo) throw new Error(`CreateRepo: ${JSON.stringify(made)}`);
await commit(`names:${repoShard(repo)}`, { RepoOwner: { repo, owner: org } });
await commit(`authz:${org}`, { SetGrant: { repo, user: USERS[1][0], permission: "Read" } });
Object.assign(out, { repo });
writeFileSync(`${OUT}/seed.json`, JSON.stringify(out, null, 2), { mode: 0o600 });
console.log(`seeded bf82org/priv (repo ${repo})`);
