// capbed's seed (`run.sh`), coldwrite's seed for two owners: through the bed's front (`front.mjs`), the system groups
// a push reads are made with `/mk`, then each owner (`capa`, the capped account, and `capb`, the one pushing normally)
// with its login and `AccountLogin` rows (the cap refusal names the pusher by the latter), `Placement` row, opened
// `Authz` chain, one repository and its `RepoOwner` row, the install account's `Placement` row and `Authz`, and one
// stored PAT per owner, all committed through the edge's own `/_bed/identity`.
// Writes <out>/seed.json (0600: the tokens, never printed): per owner its login, repository, id, and token.
//   node tests/capbed/seed.mjs <front url> <bed token> <out dir>
import { createHash, randomBytes } from "node:crypto";
import { writeFileSync } from "node:fs";

const [FRONT, BED, OUT] = process.argv.slice(2);
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const INSTALL = 1;
const OWNERS = [{ id: 7000001, login: "capa", repo: "r" }, { id: 7000002, login: "capb", repo: "r" }];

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

const made = new Set();
async function mk(chain) {
  if (made.has(chain)) return;
  const r = await fetch(`${FRONT}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(TRI))}`);
  const v = await r.json();
  if (v.role !== "leader") throw new Error(`mk ${chain}: ${JSON.stringify(v)}`);
  made.add(chain);
}

async function commit(chain, op, ...allowed) {
  const r = await fetch(`${FRONT}/_bed/identity`, {
    method: "POST", headers: { "x-bed-token": BED }, body: JSON.stringify({ chain, cmd: { cred: OP, op } }),
  });
  const v = await r.json();
  if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 400)}`);
  }
  return v.outcome;
}

await mk("ids");
await mk(`names:${accountShard(INSTALL)}`);
await commit(`names:${accountShard(INSTALL)}`, { InitPlacement: { owner: INSTALL, record: TRI } }, "RecordExists");
await commit(`authz:${INSTALL}`, { Open: { kind: "Org", enterprise: null } });
const out = {};
for (const o of OWNERS) {
  const tok = token();
  for (const c of [`names:${accountShard(o.id)}`, `names:${loginShard(o.login)}`, `tokens:${tok.shard}`]) await mk(c);
  await commit(`names:${accountShard(o.id)}`, { PutAccount: { id: o.id, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(o.id)}`, { InitPlacement: { owner: o.id, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(o.login)}`, { ClaimLogin: { login: o.login, kind: "User", account: o.id } });
  // The account's login row, which the cap refusal reads to name the pusher.
  await commit(`names:${accountShard(o.id)}`, { SetAccountLogin: { account: o.id, login: o.login } });
  await commit(`authz:${o.id}`, { Open: { kind: "User", enterprise: null } });
  const c = await commit(`authz:${o.id}`, { CreateRepo: { name: o.repo } });
  const repo = c?.ok?.out?.Repo?.repo;
  if (!repo) throw new Error(`CreateRepo: ${JSON.stringify(c)}`);
  await mk(`names:${repoShard(repo)}`);
  await commit(`names:${repoShard(repo)}`, { RepoOwner: { repo, owner: o.id } });
  await commit(`tokens:${tok.shard}`, { Store: { hash: tok.hash, kind: "Pat", account: o.id, scopes: 1, expires: null } });
  out[o.login] = { token: tok.text, login: o.login, repo: o.repo, id: repo, account: o.id };
  console.log(`seeded ${o.login}/${o.repo} (repo ${repo})`);
}
writeFileSync(`${OUT}/seed.json`, JSON.stringify(out), { mode: 0o600 });
