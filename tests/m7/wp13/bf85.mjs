// BF-85 on a test install (build/BUILD-PLAN.md, M7-WP13; tests/m7/results/bf85.md). Seeds what the row needs through
// the install's tools edge as the operator, as tests/m1/integ/seed.ts does, then drives the product edge as the
// people BF-85 names:
//
// - `site`: a site admin, an admin of the install account's org (account 1). `other`: a user who is not.
// - `bfown`, a user, owns private repositories `p1` (the repair target), `r1`, `r89`, `r91`.
// - `bforg`, an org, and `bfu89`, `bfu91`, `bfuser`, users, are the accounts deleted and undeleted.
// Every login is `bf85-<role>` (`site` is a reserved name). Run N (BF85_RUN, from 1) gets its own `p1`, `r89`, `r91`,
// `bfu89` and `bfu91`, suffixed `-N` past run 1, since a run leaves its day-91 objects past retention for good.
//
// Rows, each its own line of the JSON report on stdout. REST is under /api/v3, the admin routes under
// /api/graftyard/v1/admin. Each repository's history is a label: REST issue create needs 32.29, which graft-m2b does
// not enable, and a label create is the same issue-call write.
//   1. read  - `site` reads p1 (404 before an unlock), unlocks it, reads it and git-fetches it; `other` tries the same
//              and is refused 404 at every step.
//   2. repair - `site` creates a label on p1 under the unlock; the repository's site-admin audit names `site` for the
//              unlock and the bypass. `other`'s label is refused.
//   3. day 1  - a repository (r1), a user (bfuser) and an org (bforg) deleted with 90 days and undeleted at once; each
//              comes back with its history (r1's label; bforg's repository and its label). While deleted, bforg's
//              repository is 404 and bfuser's own repository create is refused.
//   4. day 89 - r89 and bfu89 deleted with `x-graft-test-retain-ms` = DAY_MS * 90 and undeleted after DAY_MS * 89.
//   5. day 91 - r91 and bfu91 deleted with DAY_MS * 90 and undeleted after DAY_MS * 91: each refused 409.
// DAY_MS, the scaled day, is 20 s by default (BF85_DAY_MS): it must be well over a commit's latency, and at 2 s run 1's
// day-89 undeletes landed after retention. Times are the members' own clocks: the edge writes `retain_until` from its
// `now`, and the undelete's leader refuses at its entry's time. Checks after a write wait out READ_CACHE (10 s).
// BF85_ONLY=read,day1,days runs some sections only.
//
//   BF85_HOME=~/.graft-m2b/bf85 GRAFT_TOOLS_EDGE=... GRAFT_EDGE=... BED_TOKEN_FILE=~/.graft-m2b/bed.token \
//     node tests/m7/wp13/bf85.mjs seed|run|teardown|audit
//
// `audit`, after teardown, reads the undeleted repositories' audit for their `undelete` entries naming the admin.
// Tokens are written to $BF85_HOME/tokens.json (mode 0600) and never printed.

import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const [phase] = process.argv.slice(2);
const HOME = process.env.BF85_HOME ?? `${process.env.HOME}/.graft-m2b/bf85`;
const TOOLS = process.env.GRAFT_TOOLS_EDGE;
const EDGE = process.env.GRAFT_EDGE;
if (!TOOLS || !EDGE || !["seed", "run", "teardown", "audit"].includes(phase)) {
  throw new Error("usage: GRAFT_TOOLS_EDGE=.. GRAFT_EDGE=.. node bf85.mjs seed|run|teardown|audit");
}
const ROOT = new URL("../../../", import.meta.url).pathname;
const OPTOKEN = readFileSync(`${ROOT}tests/m0/.m0-token`, "utf8").trim();
const BED = readFileSync(process.env.BED_TOKEN_FILE ?? `${process.env.HOME}/.graft-m2b/bed.token`, "utf8").trim();
// One scaled day. It must be well over a commit's latency (several seconds on graft-m2b): at 2 s, run 1's day-89
// undeletes committed after their retention ended.
const DAY = Number(process.env.BF85_DAY_MS ?? 20000);
// Each run's day-89 and day-91 objects are new: an earlier run leaves its own past retention for good.
const RUN = Number(process.env.BF85_RUN ?? 1);
const sfx = RUN === 1 ? "" : `-${RUN}`;
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 5 };
const INSTALL = 1;
// Accounts in a block no other seed uses (seed.ts 7000001.., m3 7100001.., rows 72xxxxx).
const ID = { site: 7850001, other: 7850002, bfown: 7850003, bforg: 7850004, bfuser: 7850005, bfu89: 7850006 + 2 * (RUN - 1), bfu91: 7850007 + 2 * (RUN - 1) };
const USERS = ["site", "other", "bfown", "bfuser", "bfu89", "bfu91"];
// Logins carry a prefix: `site` and the like are reserved names.
const L = (role) => `bf85-${role}${/^bfu(89|91)$/.test(role) ? sfx : ""}`;
const P1 = `p1${sfx}`, R89 = `r89${sfx}`, R91 = `r91${sfx}`;
const REPOS = [P1, "r1", R89, R91];
// A revocation binds reads within READ_CACHE (crates/identity/src/cache.rs, 10 s); a check after one waits it out.
const PAST_CACHE = 11_000;
const log = (m) => console.error(`${new Date().toISOString()} ${m}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
mkdirSync(HOME, { recursive: true, mode: 0o700 });

async function tools(path, body) {
  for (let i = 0; ; i++) {
    try {
      const r = await fetch(TOOLS + path, { method: "POST", body: JSON.stringify(body), headers: { authorization: `Bearer ${OPTOKEN}` }, signal: AbortSignal.timeout(300_000) });
      const t = await r.text();
      if (!r.ok) throw new Error(`${r.status} ${t.slice(0, 300)}`);
      return JSON.parse(t);
    } catch (e) {
      if (i >= 4) throw e;
      log(`${path}: ${String(e).slice(0, 200)}; retrying`);
      await sleep(2000 * (i + 1));
    }
  }
}
function rid() {
  const A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let v = BigInt(Date.now()) & 0xffff_ffff_ffffn;
  for (const b of randomBytes(10)) v = (v << 8n) | BigInt(b);
  let out = "";
  for (let i = 25; i >= 0; i--) out += A[Number((v >> BigInt(5 * i)) & 31n)];
  return out;
}
// `identity:` chains go through the product edge's bed-token route, which finds them under their owner's record.
async function commit(chain, cmd) {
  if (chain.startsWith("identity:")) {
    const r = await fetch(`${EDGE}/_bed/identity`, { method: "POST", body: JSON.stringify({ chain, cmd }), headers: { "x-bed-token": BED }, signal: AbortSignal.timeout(120_000) });
    const v = await r.json();
    if (!v.outcome) throw new Error(`${chain}: ${JSON.stringify(v).slice(0, 300)}`);
    return v.outcome;
  }
  await tools("/create", { chain });
  const r = await tools("/commit", { chain, cmd, rid: rid() });
  if (!r.ok) throw new Error(`${chain}: ${JSON.stringify(r).slice(0, 300)}`);
  return r.outcome;
}
const refusal = (o) => o?.refused?.err?.split?.(/[ ({]/)[0];
async function must(chain, cmd, ...allowed) {
  const o = await commit(chain, cmd);
  if (!o?.ok && !allowed.includes(refusal(o) ?? "")) throw new Error(`${chain} ${JSON.stringify(cmd).slice(0, 120)}: ${JSON.stringify(o).slice(0, 300)}`);
  return o;
}
const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (login) => shard("graftyard/names/login/", Buffer.from(login.toLowerCase()));
const repoShard = (repo) => shard("graftyard/names/repo/", be64(repo));
function token() {
  const A = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
  let secret = "";
  while (secret.length < 30) for (const b of randomBytes(32)) if (b < 248 && secret.length < 30) secret += A[b % 62];
  let c = ~0;
  for (const ch of Buffer.from(secret)) { c ^= ch; for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0xedb88320 & -(c & 1)); }
  let v = (~c) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A[v % 62]; v = Math.floor(v / 62); }
  const h = createHash("sha256").update("graftyard/token/").update(secret).digest();
  return { text: `ghp_${secret}${tail.join("")}`, hash: [...h], shard: h.readUInt32BE(0) % 3072 };
}

const statePath = `${HOME}/state.json`, tokPath = `${HOME}/tokens.json`;
const state = existsSync(statePath) ? JSON.parse(readFileSync(statePath, "utf8")) : { repos: {} };
const save = () => writeFileSync(statePath, JSON.stringify(state, null, 2));

async function seed() {
  const accounts = [...USERS.map((u) => [ID[u], L(u), "User"]), [ID.bforg, L("bforg"), "Org"]];
  for (const [a, login, kind] of accounts) {
    await must(`names:${accountShard(a)}`, { cred: OP, op: { PutAccount: { id: a, suspended: false, sessions_not_before: 0 } } });
    await must(`names:${loginShard(login)}`, { cred: OP, op: { ClaimLogin: { login, kind, account: a } } }, "Taken");
    await must(`names:${accountShard(a)}`, { cred: OP, op: { SetAccountLogin: { account: a, login } } });
    await must(`names:${accountShard(a)}`, { cred: OP, op: { InitPlacement: { owner: a, record: TRI } } }, "RecordExists");
    await must(`authz:${a}`, { cred: OP, op: { Open: { kind, enterprise: null } } }, "AlreadyOpened");
    if (kind === "User") await must(`identity:${a}`, { cred: OP, op: { Create: { login, kind, created: Date.now() } } }, "AlreadyCreated");
    log(`${login} = ${a}`);
  }
  // The site admin: an admin of the install account's own org.
  await must(`authz:${INSTALL}`, { cred: OP, op: { SetMember: { user: ID.site, role: "Admin" } } });
  // bforg has a member and a repository, so its undelete is seen to bring both back.
  await must(`authz:${ID.bforg}`, { cred: OP, op: { SetMember: { user: ID.bfown, role: "Admin" } } });
  for (const [owner, name] of [...REPOS.map((r) => [ID.bfown, r]), [ID.bforg, "o1"]]) {
    const key = `${owner}/${name}`;
    if (!state.repos[key]) {
      const o = await commit(`authz:${owner}`, { cred: OP, op: { CreateRepo: { name } } });
      state.repos[key] = o?.ok?.out?.Repo?.repo ?? (await tools("/read", { chain: `authz:${owner}`, q: { repo: name } })).value?.repo?.repo;
      if (!state.repos[key]) throw new Error(`CreateRepo ${key}: ${JSON.stringify(o)}`);
      save();
    }
    await must(`names:${repoShard(state.repos[key])}`, { cred: OP, op: { RepoOwner: { repo: state.repos[key], owner } } });
    log(`${key} = ${state.repos[key]}`);
  }
  if (!existsSync(tokPath)) {
    const toks = {};
    for (const u of USERS) {
      const t = token();
      await must(`tokens:${t.shard}`, { cred: OP, op: { Store: { hash: t.hash, kind: "Pat", account: ID[u], scopes: 1, expires: null } } });
      await must(`identity:${ID[u]}`, { cred: OP, op: { AddCredential: { credential: { Token: { hash: t.hash, kind: "Pat" } }, title: `bf85 ${u}` } } });
      toks[u] = t.text;
    }
    writeFileSync(tokPath, JSON.stringify(toks), { mode: 0o600 });
  }
  log("seeded");
}

const toks = () => JSON.parse(readFileSync(tokPath, "utf8"));
async function api(who, method, path, body, extra = {}) {
  const headers = { accept: "application/vnd.github+json", "content-type": "application/json", ...extra };
  if (who) headers.authorization = `token ${toks()[who]}`;
  const t0 = Date.now();
  // REST is GHES-shaped under /api/v3; the admin routes are under /api/graftyard/v1.
  const url = EDGE + (path.startsWith("/api/") ? path : `/api/v3${path}`);
  const r = await fetch(url, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(120_000) });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text: text.slice(0, 300), ms: Date.now() - t0 };
}
const rows = [];
function row(name, pass, detail) {
  const r = { row: name, pass, ...detail };
  rows.push(r);
  console.log(JSON.stringify(r));
}
const reason = (why) => ({ reason: `BF-85 ${why}` });
const unlockBody = (why) => ({ ...reason(why), minutes: 30 });
const retain = (ms) => ({ "x-graft-test-retain-ms": String(ms), "x-bed-token": BED });

// A repository's history, enough to tell it came back whole: the labels its issue chain holds. Labels, not issues:
// REST issue create needs 32.29, which graft-m2b does not enable, and a label create is the same issue-call write.
async function history(owner, name) {
  const labels = await api("bfown", "GET", `/repos/${owner}/${name}/labels?per_page=100`);
  return { status: labels.status, labels: Array.isArray(labels.json) ? labels.json.map((l) => l.name).sort() : null };
}
function lsRemote(who, owner, name) {
  const url = new URL(`${EDGE}/${owner}/${name}.git`);
  url.username = "x";
  url.password = toks()[who];
  try {
    return { ok: true, refs: execFileSync("git", ["ls-remote", url.toString()], { encoding: "utf8", timeout: 120_000, stdio: ["ignore", "pipe", "pipe"] }).trim().split("\n").filter(Boolean).length };
  } catch (e) {
    return { ok: false, err: String(e.stderr ?? e).split("\n").find((l) => /fatal|not found|denied/i.test(l))?.slice(0, 120) ?? "failed" };
  }
}

// BF85_ONLY=read,day1,days runs those sections only; a re-run of one row is recorded as such in the results.
const ONLY = (process.env.BF85_ONLY ?? "read,day1,days").split(",");
async function run() {
  // 0. Every repository gets a label, the history an undelete must keep (422 on a re-run: it is there already).
  const live = [["bf85-bfown", P1], ["bf85-bfown", "r1"], ["bf85-bforg", "o1"], ...(ONLY.includes("days") ? [["bf85-bfown", R89], ["bf85-bfown", R91]] : [])];
  for (const [o, r] of live) {
    const i = await api("bfown", "POST", `/repos/${o}/${r}/labels`, { name: `bf85-history-${r}`, color: "ededed" });
    if (i.status !== 201 && i.status !== 422) throw new Error(`label on ${r}: ${i.status} ${i.text}`);
  }

  if (ONLY.includes("read")) {
    // 1 and 2. Read and repair p1, by the site admin and by a non-admin.
    const before = await api("site", "GET", `/repos/bf85-bfown/${P1}`);
    const otherUnlock = await api("other", "POST", `/api/graftyard/v1/admin/repos/bf85-bfown/${P1}/unlock`, unlockBody("unlock by a non-admin"));
    const unlock = await api("site", "POST", `/api/graftyard/v1/admin/repos/bf85-bfown/${P1}/unlock`, unlockBody("INC-85 read and repair"));
    const read = await api("site", "GET", `/repos/bf85-bfown/${P1}`);
    const fetchSite = lsRemote("site", "bf85-bfown", P1);
    const otherRead = await api("other", "GET", `/repos/bf85-bfown/${P1}`);
    const fetchOther = lsRemote("other", "bf85-bfown", P1);
    row("read", before.status === 404 && unlock.status === 201 && read.status === 200 && fetchSite.ok && otherUnlock.status === 404 && otherRead.status === 404 && !fetchOther.ok,
      { before: before.status, unlock: unlock.status, until: unlock.json?.until, read: read.status, fetch: fetchSite, other: { unlock: otherUnlock.status, read: otherRead.status, fetch: fetchOther } });
    const tag = Date.now().toString(36);
    const repair = await api("site", "POST", `/repos/bf85-bfown/${P1}/labels`, { name: `bf85-repair-${tag}`, color: "d73a4a" });
    const otherRepair = await api("other", "POST", `/repos/bf85-bfown/${P1}/labels`, { name: `bf85-other-${tag}`, color: "d73a4a" });
    const audit = await api("site", "GET", `/api/graftyard/v1/admin/repos/bf85-bfown/${P1}/audit`);
    const log_ = Array.isArray(audit.json) ? audit.json : [];
    const named = (action) => log_.some((e) => e.action === action && e.admin === L("site"));
    row("repair", repair.status === 201 && otherRepair.status === 404 && named("unlock") && named("bypass"),
      { repair: repair.status, label: repair.json?.name, other: otherRepair.status, audit: log_.map((e) => `${e.action} by ${e.admin}: ${String(e.reason).slice(0, 40)}`) });

  }
  if (ONLY.includes("day1")) {
    // 3. Day 1: delete with 90 days and undelete at once.
    const h1 = await history("bf85-bfown", "r1");
    const d1 = await api("bfown", "DELETE", "/repos/bf85-bfown/r1");
    await sleep(PAST_CACHE);
    const gone1 = await api("bfown", "GET", "/repos/bf85-bfown/r1");
    const otherUndel = await api("other", "POST", "/api/graftyard/v1/admin/repos/bf85-bfown/r1/undelete", reason("undelete by a non-admin"));
    const u1 = await api("site", "POST", "/api/graftyard/v1/admin/repos/bf85-bfown/r1/undelete", reason("day 1"));
    await sleep(PAST_CACHE);
    const back1 = await api("bfown", "GET", "/repos/bf85-bfown/r1");
    const h1b = await history("bf85-bfown", "r1");
    row("day1-repo", d1.status === 204 && gone1.status === 404 && otherUndel.status === 404 && u1.status === 200 && back1.status === 200 && JSON.stringify(h1) === JSON.stringify(h1b),
      { delete: d1.status, gone: gone1.status, other: otherUndel.status, undelete: u1.status, back: back1.status, history: [h1, h1b] });
    for (const role of ["bfuser", "bforg"]) {
      const login = L(role);
      const otherDel = await api("other", "DELETE", `/api/graftyard/v1/admin/accounts/${login}`, reason("delete by a non-admin"));
      const d = await api("site", "DELETE", `/api/graftyard/v1/admin/accounts/${login}`, reason(`day 1 ${login}`));
      const g = await api("site", "GET", `/api/graftyard/v1/admin/accounts/${login}`);
      await sleep(PAST_CACHE);
      // While deleted, an org's repositories resolve for no one, and a user's own commands are refused (its `Authz`
      // tombstone, then the `Audit` finisher's suspension of its account row). A read with its token and
      // `/users/{login}` are recorded, not judged: the edge checks neither the tombstone nor the suspension on a read
      // (F237).
      const t1 = Date.now();
      const own = role === "bforg" ? await api("bfown", "GET", "/repos/bf85-bforg/o1") : await api("bfuser", "POST", "/user/repos", { name: `bf85-while-deleted-${Date.now().toString(36)}`, private: true });
      const profile = role === "bfuser" ? { users: (await api("other", "GET", `/users/${login}`)).status, user: (await api("bfuser", "GET", "/user")).status } : undefined;
      const cut = Date.now() - t1;
      const u = await api("site", "POST", `/api/graftyard/v1/admin/accounts/${login}/undelete`, reason(`day 1 ${login}`));
      const t2 = Date.now();
      await sleep(PAST_CACHE);
      const b = await api("site", "GET", `/api/graftyard/v1/admin/accounts/${login}`);
      const own2 = role === "bforg" ? await history("bf85-bforg", "o1") : await api("bfuser", "GET", "/user");
      const restored = Date.now() - t2;
      row(`day1-${role}`, otherDel.status === 404 && d.status === 204 && g.json?.deleted && own.status >= 400 && u.status === 200 && b.json?.deleted === null && own2.status === 200,
        { other: otherDel.status, delete: d.status, deleted_by: g.json?.deleted?.deleted_by, while_deleted: own.status, cut_ms: cut, profile_while_deleted: profile, undelete: u.status, after: b.json, restored_ms: restored, own: own2.labels ?? own2.json?.login ?? own2.status, while_deleted_body: own.status >= 400 ? own.json?.message : own.json?.full_name });
    }

  }
  if (ONLY.includes("days")) {
    // 4 and 5. Day 89 and day 91 on the scaled day: deletes kept 90 scaled days, undeletes after 89 and after 91.
    const h89 = await history("bf85-bfown", R89);
    const t0 = Date.now();
    const r89 = await api("bfown", "DELETE", `/repos/bf85-bfown/${R89}`, undefined, retain(90 * DAY));
    const r91 = await api("bfown", "DELETE", `/repos/bf85-bfown/${R91}`, undefined, retain(90 * DAY));
    const u89 = await api("site", "DELETE", `/api/graftyard/v1/admin/accounts/${L("bfu89")}`, reason("day 89 user"), retain(90 * DAY));
    const u91 = await api("site", "DELETE", `/api/graftyard/v1/admin/accounts/${L("bfu91")}`, reason("day 91 user"), retain(90 * DAY));
    const listed = await api("site", "GET", "/api/graftyard/v1/admin/owners/bf85-bfown/deleted");
    await sleep(Math.max(0, t0 + 89 * DAY - Date.now()));
    const at89 = Date.now() - t0;
    const [ur89, uu89] = await Promise.all([
      api("site", "POST", `/api/graftyard/v1/admin/repos/bf85-bfown/${R89}/undelete`, reason("day 89")),
      api("site", "POST", `/api/graftyard/v1/admin/accounts/${L("bfu89")}/undelete`, reason("day 89")),
    ]);
    const done89 = Date.now() - t0;
    await sleep(Math.max(0, t0 + 91 * DAY - Date.now()));
    const at91 = Date.now() - t0;
    const [ur91, uu91] = await Promise.all([
      api("site", "POST", `/api/graftyard/v1/admin/repos/bf85-bfown/${R91}/undelete`, reason("day 91")),
      api("site", "POST", `/api/graftyard/v1/admin/accounts/${L("bfu91")}/undelete`, reason("day 91")),
    ]);
    await sleep(PAST_CACHE);
    const back89 = await history("bf85-bfown", R89);
    const gone91 = await api("bfown", "GET", `/repos/bf85-bfown/${R91}`);
    row("day89", r89.status === 204 && u89.status === 204 && ur89.status === 200 && uu89.status === 200 && back89.status === 200 && JSON.stringify(h89) === JSON.stringify(back89) && done89 < 90 * DAY,
      { day_ms: DAY, deletes: [r89.status, u89.status], listed: listed.json?.map?.((r) => r.full_name ?? r.name), undeleted_at_ms: at89, finished_ms: done89, repo: [ur89.status, ur89.ms], user: [uu89.status, uu89.ms], history: [h89, back89] });
    row("day91", r91.status === 204 && u91.status === 204 && ur91.status === 409 && uu91.status === 409 && gone91.status === 404,
      { undeleted_at_ms: at91, repo: [ur91.status, ur91.json?.message], user: [uu91.status, uu91.json?.message], still_gone: gone91.status });
  }
  const pass = rows.every((r) => r.pass);
  console.log(JSON.stringify({ bf85: pass ? "PASS" : "FAIL", rows: rows.map((r) => `${r.row} ${r.pass ? "pass" : "FAIL"}`) }));
  process.exitCode = pass ? 0 : 1;
}

// Teardown: the site admin leaves the install org, every BF-85 account is suspended and its tokens revoked, and the
// repositories are deleted (the purge route retires their chains, tests/fanout/purge.py, after this).
async function teardown() {
  await must(`authz:${INSTALL}`, { cred: OP, op: { SetMember: { user: ID.site, role: null } } });
  // Every run's accounts: run N's day-89 and day-91 users are 7850006 + 2(N - 1) and the one after.
  const ids = [...new Set([...[...USERS, "bforg"].map((u) => ID[u]), ...Array.from({ length: 2 * RUN }, (_, i) => 7850006 + i)])];
  for (const id of ids) {
    await must(`names:${accountShard(id)}`, { cred: OP, op: { PutAccount: { id, suspended: true, sessions_not_before: Date.now() } } });
  }
  log(`suspended the BF-85 accounts; repositories to purge: ${JSON.stringify(state.repos)}`);
  // The unlocked `git ls-remote` starts each run's p1 shard, which runs until torn down: run 1's and run 2's billed
  // until a sweep at 15:42Z. The sweep tears down every shard of the install and fails unless none is left running.
  execFileSync("python3", ["tests/fanout/teardown.py", "--sweep", "--shardkill"], {
    cwd: ROOT,
    stdio: "inherit",
    env: { ...process.env, INSTALL: "graft-m2b" },
  });
}

// After teardown: the repository undeletes' own audit entries (`RepoEvent::SiteAdmin { Undelete }`), read by a site
// admin granted for the read and removed after it.
async function audit() {
  await must(`authz:${INSTALL}`, { cred: OP, op: { SetMember: { user: ID.site, role: "Admin" } } });
  try {
    await sleep(PAST_CACHE);
    for (const name of ["r1", R89]) {
      const a = await api("site", "GET", `/api/graftyard/v1/admin/repos/bf85-bfown/${name}/audit`);
      const undeletes = (Array.isArray(a.json) ? a.json : []).filter((e) => e.action === "undelete");
      row(`audit-${name}`, a.status === 200 && undeletes.length > 0 && undeletes.every((e) => e.admin === L("site")),
        { status: a.status, undeletes: undeletes.map((e) => `${e.at} by ${e.admin}: ${e.reason}`) });
    }
  } finally {
    await must(`authz:${INSTALL}`, { cred: OP, op: { SetMember: { user: ID.site, role: null } } });
  }
}

await ({ seed, run, teardown, audit })[phase]();
