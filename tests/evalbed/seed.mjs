// evalbed's seed (`run.sh`): through the edge's own `/_bed/identity` as the operator, on an evaluation install whose
// `Release` group holds a real genesis, one user owner `ev` with its login rows, the evaluation install's `Solo`
// `Placement` record on site 0, an opened `Authz` chain, an `Identity` chain, one empty repository `r` with its
// `RepoOwner` row, and a stored PAT, each system group created on first use (`"create": true`). The pushes, the pull
// request, the lease and the feed go through the product routes in `run.sh`.
// Writes <out>/seed.json and <out>/pat (0600), never printing the token.
//   node tests/evalbed/seed.mjs <edge url> <bed token> <out dir>
import { createHash, randomBytes } from "node:crypto";
import { writeFileSync } from "node:fs";

const [EDGE, BED, OUT] = process.argv.slice(2);
const OP = { account: null, key: null };
const SOLO = { name: "Solo", sites: [0], home: 0, generation: 1, moving_from: null, at: 1 };
const OWNER = 7250001, LOGIN = "ev", REPO = "r";

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const repoShard = (r) => shard("graftyard/names/repo/", be64(r));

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

async function commit(chain, op, ...allowed) {
  const r = await fetch(`${EDGE}/_bed/identity`, {
    method: "POST", headers: { "x-bed-token": BED },
    body: JSON.stringify({ chain, create: chain.startsWith("names:") || chain.startsWith("tokens:"), cmd: { cred: OP, op } }),
  });
  const t = await r.text();
  let v; try { v = JSON.parse(t); } catch { throw new Error(`${chain} ${Object.keys(op)[0]}: ${r.status} ${t.slice(0, 400)}`); }
  if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 400)}`);
  }
  return v.outcome;
}

const tok = token();
await commit(`names:${accountShard(OWNER)}`, { PutAccount: { id: OWNER, suspended: false, sessions_not_before: 0 } });
await commit(`names:${accountShard(OWNER)}`, { InitPlacement: { owner: OWNER, record: SOLO } }, "RecordExists");
await commit(`names:${loginShard(LOGIN)}`, { ClaimLogin: { login: LOGIN, kind: "User", account: OWNER } }, "Taken");
await commit(`names:${accountShard(OWNER)}`, { SetAccountLogin: { account: OWNER, login: LOGIN } });
await commit(`authz:${OWNER}`, { Open: { kind: "User", enterprise: null } }, "AlreadyOpened");
await commit(`identity:${OWNER}`, { Create: { login: LOGIN, kind: "User", created: Date.now() } }, "AlreadyCreated");
const made = await commit(`authz:${OWNER}`, { CreateRepo: { name: REPO } });
const repo = made?.ok?.out?.Repo?.repo;
if (!repo) throw new Error(`CreateRepo: ${JSON.stringify(made)}`);
await commit(`names:${repoShard(repo)}`, { RepoOwner: { repo, owner: OWNER } });
await commit(`tokens:${tok.shard}`, { Store: { hash: tok.hash, kind: "Pat", account: OWNER, scopes: 1, expires: null } });
await commit(`identity:${OWNER}`, { AddCredential: { credential: { Token: { hash: tok.hash, kind: "Pat" } }, title: "evalbed" } });
writeFileSync(`${OUT}/pat`, tok.text, { mode: 0o600 });
writeFileSync(`${OUT}/seed.json`, JSON.stringify({ login: LOGIN, repo: REPO, id: repo, owner: OWNER }), { mode: 0o600 });
console.log(`seeded ${LOGIN}/${REPO} (repo ${repo}), Solo on site 0`);
