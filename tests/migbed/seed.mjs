// REST `/migrations`' seed (`tests/migbed/run.sh`, and the hosted row on graft-m7w4): through a test-faults edge's
// `/_bed/identity` as the operator, users `m7xa` (the org's admin), `m7xm` (a plain member) and `m7xo` (outside the
// org), each with a PAT, and org `m7x`. Then through the API as m7xa: `m7x/one` and `m7x/two` (issues and a comment
// each, two branches and a tag), `m7xa/own` (the user export's), `m7x/big`, one commit of `BIG_MIB` random MiB
// (default 40), over `EXPORT_PACK_MAX`, and `m7x/mid`, one of `MID_MIB` (default 24), under it. `--mk` makes each system chain with the bed's `/mk` (migbed); without it a
// `names:` or `tokens:` chain is created on first use, as a hosted install that stopped its precreate loop needs.
// Idempotent where it can be. Writes <out>/seed.json (0600: the tokens; never printed).
//   node tests/migbed/seed.mjs <edge> <bed token file> <out dir> [--mk]
import { createHash, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [EDGE, BEDFILE, OUT, ...flags] = process.argv.slice(2);
const MK = flags.includes("--mk");
const BED = readFileSync(BEDFILE, "utf8").trim();
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const INSTALL = 1;
const ORG = { id: 7500010, login: "m7x" };
const USERS = [{ id: 7500001, login: "m7xa" }, { id: 7500002, login: "m7xm" }, { id: 7500003, login: "m7xo" }];
const BIG_MIB = Number(process.env.BIG_MIB ?? 40);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => `names:${shard("graftyard/names/account/", be64(id))}`;
const loginShard = (l) => `names:${shard("graftyard/names/login/", Buffer.from(l.toLowerCase()))}`;

function token() {
  const A = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  let s = "";
  while (s.length < 30) for (const b of randomBytes(32)) if (b < 248 && s.length < 30) s += A[b % 62];
  let crc = 0xffffffff;
  for (const c of Buffer.from(s)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A[v % 62]; v = Math.floor(v / 62); }
  return `ghp_${s}${tail.join("")}`;
}

const made = new Set();
async function mk(chain) {
  if (!MK || made.has(chain)) return;
  const r = await fetch(`${EDGE}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(TRI))}`);
  const v = await r.json();
  if (v.role !== "leader") throw new Error(`mk ${chain}: ${JSON.stringify(v)}`);
  made.add(chain);
}

async function commit(chain, op, ...allowed) {
  if (/^(names|tokens):/.test(chain)) await mk(chain);
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/_bed/identity`, { method: "POST", headers: { "x-bed-token": BED },
      body: JSON.stringify({ chain, create: !MK && /^(names|tokens):/.test(chain), cmd: { cred: OP, op } }),
      signal: AbortSignal.timeout(120_000) });
    const t = await r.text();
    let v; try { v = JSON.parse(t); } catch { v = null; }
    if (!v?.outcome && i < 3) { await sleep(3000 * (i + 1)); continue; }
    const why = v?.outcome?.refused?.err ?? `${r.status} ${t.slice(0, 300)}`;
    if (!v?.outcome?.ok && !allowed.some((a) => JSON.stringify(why).includes(a))) throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(why)}`);
    return v.outcome;
  }
}

async function account(o, kind) {
  await commit(accountShard(o.id), { PutAccount: { id: o.id, suspended: false, sessions_not_before: 0 } });
  await commit(accountShard(o.id), { InitPlacement: { owner: o.id, record: TRI } }, "RecordExists");
  await commit(loginShard(o.login), { ClaimLogin: { login: o.login, kind, account: o.id } }, "Taken");
  await commit(accountShard(o.id), { SetAccountLogin: { account: o.id, login: o.login } });
  await commit(`authz:${o.id}`, { Open: { kind, enterprise: null } }, "AlreadyOpened");
}

mkdirSync(OUT, { recursive: true });
if (MK) await mk("ids");
await commit(accountShard(INSTALL), { InitPlacement: { owner: INSTALL, record: TRI } }, "RecordExists");
await commit(`authz:${INSTALL}`, { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
const seedPath = `${OUT}/seed.json`;
const seed = existsSync(seedPath) ? JSON.parse(readFileSync(seedPath, "utf8")) : { users: {} };
for (const u of USERS) {
  await account(u, "User");
  await commit(`identity:${u.id}`, { Create: { login: u.login, kind: "User", created: Date.now() } }, "AlreadyCreated");
  if (!seed.users[u.login]) {
    const text = token();
    const h = createHash("sha256").update("graftyard/token/").update(text.slice(4, 34)).digest();
    await commit(`tokens:${h.readUInt32BE(0) % 3072}`, { Store: { hash: [...h], kind: "Pat", account: u.id, scopes: 1, expires: null } });
    seed.users[u.login] = { id: u.id, token: text };
    writeFileSync(seedPath, JSON.stringify(seed), { mode: 0o600 });
  }
  console.log(`${u.login} = ${u.id}`);
}
await account(ORG, "Org");
await commit(`authz:${ORG.id}`, { SetMember: { user: USERS[0].id, role: "Admin" } });
await commit(`authz:${ORG.id}`, { SetMember: { user: USERS[1].id, role: "Member" } });
console.log(`${ORG.login} = ${ORG.id}: m7xa admin, m7xm member`);

const PAT = seed.users.m7xa.token;
async function api(method, path, body) {
  for (let i = 0; ; i++) {
    const r = await fetch(`${EDGE}/api/v3${path}`, { method, headers: { authorization: `token ${PAT}`, accept: "application/vnd.github+json",
      "content-type": "application/json", "user-agent": "graftyard-migbed" }, body: body && JSON.stringify(body), signal: AbortSignal.timeout(120_000) });
    const t = await r.text();
    if (r.status >= 500 && i < 4) { await sleep(3000 * (i + 1)); continue; }
    let b; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 200); }
    return { status: r.status, body: b };
  }
}

const dir = mkdtempSync(join(tmpdir(), "migbed-git-"));
writeFileSync(join(dir, ".tok"), PAT, { mode: 0o600 });
writeFileSync(join(dir, ".cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${dir}/.tok")"\n`, { mode: 0o700 });
const git = (args, cwd) => execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${dir}/.cred.sh`,
  "-c", "user.name=m7xa", "-c", "user.email=m7xa@m7x.example", "-c", "http.postBuffer=524288000", ...args],
  { cwd, stdio: ["ignore", "pipe", "pipe"], env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, maxBuffer: 1 << 26 }).toString();

async function repo(full, history) {
  const [owner, name] = full.split("/");
  let id = (await api("GET", `/repos/${full}`)).body?.id;
  if (!id) {
    const made = await api("POST", owner === ORG.login ? `/orgs/${owner}/repos` : "/user/repos", { name, private: true });
    if (made.status !== 201) throw new Error(`create ${full}: ${made.status} ${JSON.stringify(made.body).slice(0, 200)}`);
    id = made.body.id;
  }
  const url = `${EDGE}/${full}.git`;
  if (!git(["ls-remote", url], dir).includes("refs/heads/main")) {
    const wt = join(dir, name);
    git(["init", "-q", "-b", "main", wt], dir);
    history(wt);
    git(["push", "-q", "--all", url], wt);
    git(["push", "-q", "--tags", url], wt);
  }
  console.log(`${full} = repo:${id}`);
  return id;
}

function small(wt) {
  for (let n = 0; n < 4; n++) {
    writeFileSync(join(wt, "f.txt"), `line\n`.repeat(100 + n * 7) + `edit ${n}\n`);
    git(["add", "-A"], wt);
    git(["commit", "-q", "-m", `c${n}`], wt);
  }
  git(["tag", "-a", "v1.0", "-m", "v1.0"], wt);
  git(["branch", "fix", "HEAD~1"], wt);
}

const repos = {};
for (const full of ["m7x/one", "m7x/two", "m7xa/own"]) {
  repos[full] = await repo(full, small);
  const have = await api("GET", `/repos/${full}/issues?state=all&per_page=100`);
  for (let n = (Array.isArray(have.body) ? have.body.length : 0) + 1; n <= 3; n++) {
    const r = await api("POST", `/repos/${full}/issues`, { title: `${full} issue ${n}`, body: `see #${Math.max(1, n - 1)}` });
    if (r.status !== 201) throw new Error(`issue ${full}#${n}: ${r.status} ${JSON.stringify(r.body).slice(0, 200)}`);
    if (n === 1) await api("POST", `/repos/${full}/issues/1/comments`, { body: "a comment on #1" });
  }
}
const MID_MIB = Number(process.env.MID_MIB ?? 24);
for (const [name, mib] of [["big", BIG_MIB], ["mid", MID_MIB]]) {
  repos[`m7x/${name}`] = await repo(`m7x/${name}`, (wt) => {
    writeFileSync(join(wt, `${name}.bin`), randomBytes(mib << 20));
    git(["add", "-A"], wt);
    git(["commit", "-q", "-m", `${mib} MiB of random bytes`], wt);
  });
}
rmSync(dir, { recursive: true, force: true });
seed.org = ORG;
seed.repos = repos;
writeFileSync(seedPath, JSON.stringify(seed), { mode: 0o600 });
console.log("seeded");
