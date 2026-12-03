// BF-64's seed on graft-m7ev (`tests/m7/results/m7-wp5-bf64.md`): through the test-faults edge's `/_bed/identity` as
// the operator, as `tests/m7/wp10/seed.mjs` does, two orgs `bf64a` and `bf64b` and a user `bf64u`, an admin of both,
// each owner's `Placement` the evaluation install's `Solo` record on site 0, so every owner group starts `Solo`. The user
// gets an `Identity` chain and a PAT. Then, through the product edge's own routes under that PAT, one repository per
// owner with a README commit (`bf64a/r1`, `bf64b/r2`, `bf64u/r3`) and issue #1 on each, which the writer comments on.
// Idempotent: rows that exist are kept, and the PAT in <out> is reused. Writes <out>/seed.json and <out>/bf64u.pat
// (0600), never printing a secret.
//   node tests/m7/hosted/bf64-seed.mjs <edge url> <bed token file> <out dir>
import { createHash, randomBytes } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const [EDGE, BEDFILE, OUT] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const SOLO = { name: "Solo", sites: [0], home: 0, generation: 1, moving_from: null, at: 1 };
const ORGS = [[7640001, "bf64a"], [7640002, "bf64b"]];
const USER = [7640003, "bf64u"];
const REPOS = [["bf64a", "r1", "org"], ["bf64b", "r2", "org"], ["bf64u", "r3", "user"]];

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));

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

const patPath = `${OUT}/bf64u.pat`;
const pat = () => readFileSync(patPath, "utf8").trim();
async function api(method, path, body) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/api/v3${path}`, {
      method, body: body ? JSON.stringify(body) : undefined, signal: AbortSignal.timeout(180_000),
      headers: { authorization: `token ${pat()}`, accept: "application/vnd.github+json", "content-type": "application/json" },
    });
    const v = await r.json().catch(() => null);
    if (r.status >= 500 && i < 3) { await new Promise((ok) => setTimeout(ok, 5000 * (i + 1))); continue; }
    return { status: r.status, v };
  }
}

const now = Date.now();
const owners = [...ORGS.map((o) => [...o, "Org"]), [...USER, "User"]];
for (const [id, login, kind] of owners) {
  await commit(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record: SOLO } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: id } }, "Taken");
  await commit(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
  await commit(`authz:${id}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
  console.log(`${kind} ${login} = ${id}`);
}
const [uid, ulogin] = USER;
await commit(`identity:${uid}`, { Create: { login: ulogin, kind: "User", created: now } }, "AlreadyCreated");
if (!existsSync(patPath)) {
  const text = token();
  const h = tokenHash(text);
  await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: uid, scopes: 1, expires: null } });
  await commit(`identity:${uid}`, { AddCredential: { credential: { Token: { hash: [...h], kind: "Pat" } }, title: "bf64 PAT" } });
  writeFileSync(patPath, text, { mode: 0o600 });
}
for (const [oid] of ORGS) await commit(`authz:${oid}`, { SetMember: { user: uid, role: "Admin" } });

const out = { owners: Object.fromEntries(owners.map(([id, login]) => [login, id])), repos: {} };
for (const [owner, name, via] of REPOS) {
  let r = await api("GET", `/repos/${owner}/${name}`);
  if (r.status === 404) {
    // `BF64_INIT=0` (the local bed, which runs no git shard container) creates it with no README commit.
    const c = await api("POST", via === "org" ? `/orgs/${owner}/repos` : "/user/repos", { name, auto_init: process.env.BF64_INIT !== "0" });
    // A create that answered 5xx after its name committed reads back below; it is not created twice.
    if (c.status !== 201 && c.status < 500) throw new Error(`create ${owner}/${name}: ${c.status} ${JSON.stringify(c.v).slice(0, 300)}`);
    r = c.status === 201 ? c : await api("GET", `/repos/${owner}/${name}`);
    if (r.status !== 200 && r.status !== 201) throw new Error(`create ${owner}/${name}: ${c.status}, then GET ${r.status}`);
  }
  const id = r.v.id;
  let i = await api("GET", `/repos/${owner}/${name}/issues/1`);
  if (i.status === 404) {
    i = await api("POST", `/repos/${owner}/${name}/issues`, { title: "bf64 writer" });
    if (i.status !== 201) throw new Error(`issue ${owner}/${name}: ${i.status} ${JSON.stringify(i.v).slice(0, 300)}`);
  }
  out.repos[`${owner}/${name}`] = { id, issue: i.v.number };
  console.log(`repository ${owner}/${name} (${id}), issue #${i.v.number}`);
}
writeFileSync(`${OUT}/seed.json`, JSON.stringify(out, null, 2), { mode: 0o600 });
