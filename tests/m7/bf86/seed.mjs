// BF-86's caps row seed (`tests/m7/bf86/caps-plan.md`): through a test-faults edge's `/_bed/identity` as the operator,
// as `tests/m7/wp10/seed.mjs` does, two users: `bf86capa`, the capped account, and `bf86capb`, the one pushing
// normally. Each gets its login and `AccountLogin` rows (the cap refusal names the pusher by the latter), `Placement`,
// an opened `Authz` chain, one repository `r` with its `RepoOwner` row, and a stored PAT. Idempotent: rows that exist
// are kept, and a seed already in <out> is reused. Writes <out>/seed.json (0600) in `tests/capbed/driver.py`'s shape,
// keyed by role (`capa`, `capb`), never printing a token.
//   node tests/m7/bf86/seed.mjs <edge url> <bed token file> <out dir>
import { createHash, randomBytes } from "node:crypto";
import { existsSync, readFileSync, writeFileSync } from "node:fs";

const [EDGE, BEDFILE, OUT] = process.argv.slice(2);
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const OWNERS = [["capa", 7860001, "bf86capa"], ["capb", 7860002, "bf86capb"]];
const seedPath = `${OUT}/seed.json`;
const out = existsSync(seedPath) ? JSON.parse(readFileSync(seedPath, "utf8")) : {};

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

for (const [role, id, login] of OWNERS) {
  if (out[role]?.token) { console.log(`kept ${login}/r (repo ${out[role].id})`); continue; }
  await commit(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind: "User", account: id } }, "Taken");
  await commit(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
  await commit(`authz:${id}`, { Open: { kind: "User", enterprise: null } }, "AlreadyOpened");
  const made = await commit(`authz:${id}`, { CreateRepo: { name: "r" } });
  const repo = made?.ok?.out?.Repo?.repo;
  if (!repo) throw new Error(`CreateRepo: ${JSON.stringify(made)}`);
  await commit(`names:${repoShard(repo)}`, { RepoOwner: { repo, owner: id } });
  const text = token();
  const h = tokenHash(text);
  await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: id, scopes: 1, expires: null } });
  out[role] = { token: text, login, repo: "r", id: repo, account: id };
  writeFileSync(seedPath, JSON.stringify(out), { mode: 0o600 });
  console.log(`seeded ${login}/r (repo ${repo})`);
}
