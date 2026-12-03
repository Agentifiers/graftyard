// BF-83's seed (`tests/m7/results/m7-wp11-bf83.md`): through a test-faults edge's `/_bed/identity` as the operator, as
// `tests/lifeboatbed/seed.mjs` does, three users (`m7o` the owner, `m7r1` the code owner, `m7r2` another reviewer),
// each with its login, `Placement` record, opened `Authz` chain, an `Identity` chain whose `Created` names it, a stored
// PAT on that chain, and a verified address `<login>@bf83.example` (added, a verify code issued and spent, and its
// `Names` claim), then the owner's repository `bf83` with its `RepoOwner` row. Verifying by operator stands in for the
// mail link, which no test install sends. Idempotent: rows that exist are kept, and a PAT already in <out> is reused.
// Writes <out>/seed.json (the logins, ids, addresses, and the repository id) and <out>/<login>.pat (0600), never
// printing a token.
//   node tests/m7/wp11/seed.mjs <edge url> <bed token file> <out dir>
import { createHash, randomBytes } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const [EDGE, BEDFILE, OUT] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const USERS = [[7300001, "m7o"], [7300002, "m7r1"], [7300003, "m7r2"]];
const REPO = "bf83";

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const repoShard = (r) => shard("graftyard/names/repo/", be64(r));
const emailDigest = (a) => createHash("sha256").update("graftyard/names/email/").update(a.toLowerCase()).digest();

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

const out = { users: {} };
const now = Date.now();
for (const [id, login] of USERS) {
  const email = `${login}@bf83.example`;
  await commit(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind: "User", account: id } }, "Taken");
  await commit(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
  await commit(`authz:${id}`, { Open: { kind: "User", enterprise: null } }, "AlreadyOpened");
  await commit(`identity:${id}`, { Create: { login, kind: "User", created: now } }, "AlreadyCreated");
  const patPath = `${OUT}/${login}.pat`;
  if (!existsSync(patPath)) {
    const text = token();
    const h = tokenHash(text);
    await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: id, scopes: 1, expires: null } });
    await commit(`identity:${id}`, { AddCredential: { credential: { Token: { hash: [...h], kind: "Pat" } }, title: "bf83 PAT" } });
    writeFileSync(patPath, text, { mode: 0o600 });
  }
  const code = [...randomBytes(32)];
  await commit(`identity:${id}`, { Email: { Add: email } });
  const issued = await commit(`identity:${id}`, { Email: { Issue: { hash: code, code: { code: { Verify: email }, expires: now + 3_600_000 } } } }, "BadAddress");
  if (issued?.ok) await commit(`identity:${id}`, { Email: { Use: { hash: code, password: null } } });
  const d = emailDigest(email);
  await commit(`names:${shard("graftyard/names/email/", d)}`, { ClaimEmail: { email: [...d], account: id } }, "Taken");
  out.users[login] = { id, email };
  console.log(`${login} = ${id}, ${email} verified`);
}
const [owner, ownerLogin] = USERS[0];
const made = await commit(`authz:${owner}`, { CreateRepo: { name: REPO } }, "Taken", "Exists");
const repo = made?.ok?.out?.Repo?.repo ?? (existsSync(`${OUT}/seed.json`) ? JSON.parse(readFileSync(`${OUT}/seed.json`)).repo : null);
if (!repo) throw new Error(`CreateRepo: ${JSON.stringify(made)}`);
await commit(`names:${repoShard(repo)}`, { RepoOwner: { repo, owner } });
Object.assign(out, { owner: ownerLogin, name: REPO, repo });
writeFileSync(`${OUT}/seed.json`, JSON.stringify(out, null, 2), { mode: 0o600 });
console.log(`seeded ${ownerLogin}/${REPO} (repo ${repo})`);
