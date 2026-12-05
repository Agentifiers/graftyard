// The managed row's driver (`tests/m7/results/m7-wp3-managed-row-plan.md`): managedbed's and tenantbed's checks
// through a managed front to a cell whose edge runs `MANAGED=on` and whose controller runs `TENANT_KEYS=on`. The same
// checks run in local workerd (`bed.sh`, `mode: "bed"`) and hosted (`row.sh run`, `mode: "hosted"`); only the client's
// address differs. In the bed the front's zone takes it from `x-bed-ip`. Hosted, it is the orb's own, and its IPv4 and
// IPv6 addresses are the two keys (an IPv6 address counts as its /64).
//
//   node tests/m7/managed/driver.mjs run  <row.json>   # seed, then every check
//   node tests/m7/managed/driver.mjs undo <row.json>   # the row Apps' GraftyardRun rows dropped, read back
//
// <row.json>: {mode, tag, front, cell, controller, ratebed, front_bed, cell_bed, status_token, ratebed_token, out,
// front_sites, cell_sites, front_mk?, cell_mk?, checks?}. `checks: "content"` seeds only the users and runs check 4. The tokens are read from files when they name one (hosted: 0600 files).
// `state_dir` (hosted, outside the checkout) holds each run's state, with the row Apps' private keys `undo` signs with;
// without it, `out`. `front_mk` and `cell_mk` (the bed only) make each system group the seed writes; a hosted install creates them.
// GRAFTYARD_BIN names the CLI. Writes <out>/requests.jsonl (one line per request: status, the rate and trace headers,
// 300 bytes of body) and <out>/run.json. No token or key is printed.
//
// Seeds, as the operator through the bed routes: on the front's install `Authz`, two row Apps `mrow-<tag>-agent` and
// `mrow-<tag>-workspace` (row debris once the row ends: their records and slugs stay in history, their GraftyardRun
// rows are undone) and `mrow-<tag>-ci`, not an agent App; on the front's `Names` and `Tokens`, users `mold-<tag>` and
// `mnew-<tag>` and orgs `ta-`, `tb-` and `tc-<tag>`, each with a `Placement` row naming the cell's sites, a PAT for
// each user and the workspace App's installation on each org; in the cell, their `Authz` chains, `mold`'s `Identity`
// two days old and `mnew`'s new, and `mold/pub` (public) and `mnew/r`. Then `graftyard agents tenant` for `ta` and `tb`
// against the controller, and each `SetTenantAppKey` committed. Checks, every request to the front:
//   1. anonymous git (the cell's `RateKey::Git`): with the address's window filled to 598 of 600, upload-pack
//      advertisements of mold/pub answer 200, 200, then 429 with `Retry-After` and no git byte; the second address,
//      an authenticated one, and a front owner's read are not refused;
//   2. concurrency: with 8 leases held on the second address, an upload-pack POST is 429 `concurrent`; with one free
//      it is not refused, and its lease comes back;
//   3. creations and forks: at 49 of 50 into mold, a create is 201, the next 429, and a fork into mold 429;
//   4. the front's content count (`decisions/DECISIONS.md`, "`front-content`"): aligned to the start of mnew's content
//      minute, label writes alternating mnew/r in the cell and mfront/f, which the front serves itself (cell 0), until
//      the first 429 or 20 + 20 x N + 5 (N the front isolates seen, at most 100), then 3 more. Pass: the first 429 at
//      the 21st write or later and at or before 20 + 20 x N, each write after it 429 with `Retry-After`, no 429 on a
//      cell write carries the cell's `x-graft-rate-isolate`, the cell's counter for mnew holds 0, and the front's holds
//      exactly the 201s. mold sends as many (at most 80), all 201. Writes that do not fit in the minute void the check;
//   5. tenant keys: each tenant's JWT (`/_controller/tenant-jwt/{org}`) mints for its own installation and is 401 on
//      the other's; the row App's own key is 401 on ta, tb and tc; `GET /orgs/{org}/installation` takes only the
//      tenant's own key; the non-agent App mints with its record's key; a second `agents tenant` answers the same keys,
//      the tenant route without the token gives no key, and tc's JWT is 404;
//   6. F245: tb's `OrgSlots` storage wiped (`/_controller/tenant-wipe/{org}`): its JWT is 404 at once; `agents tenant`
//      again, the new keys committed, and the times to each step and to the next 201 mint; the old JWT is 401 after;
//   7. F243: five label writes on mold/pub and the pages at per_page=2, with `x-graft-trace` kept on any answer of 400
//      or more.
// Exits 0 when every check passes, 1 on a failed check, and 3 on a 5xx no check expects (the row's stop).
import { createHash, createSign, generateKeyPairSync, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { appendFileSync, mkdirSync, readFileSync, readdirSync, writeFileSync, existsSync } from "node:fs";
import { request as httpsRequest } from "node:https";
import { request as httpRequest } from "node:http";
import { brotliDecompressSync, gunzipSync, inflateSync } from "node:zlib";

const [verb, cfgPath] = process.argv.slice(2);
const cfg = verb === "prefix" ? { out: "/tmp", mode: "bed" } : JSON.parse(readFileSync(cfgPath, "utf8"));
const secret = (v) => (existsSync(v) ? readFileSync(v, "utf8").trim() : v);
const FRONT_BED = secret(cfg.front_bed), CELL_BED = secret(cfg.cell_bed);
const STATUS = secret(cfg.status_token), RATEBED = secret(cfg.ratebed_token);
const BED = cfg.mode === "bed";
if (verb !== "prefix") mkdirSync(cfg.out, { recursive: true, mode: 0o700 });
const LOG = `${cfg.out}/requests.jsonl`;
const T = cfg.tag;
const STATE_DIR = cfg.state_dir ?? cfg.out;
const STATE = `${STATE_DIR}/state-${T}.json`;
const ONLY_CONTENT = cfg.checks === "content";
const OP = { account: null, key: null };
const DAY = 24 * 3600 * 1000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let bad = 0, stop = false, voided = false;
const results = [];
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); results.push({ ok: !!ok, line }); if (!ok) bad++; };

// ---- requests ----
// One request; `family` picks the address hosted (4 or 6), `ip` the address in the bed. Answers {status, json, text,
// headers}. A 5xx no check expects is the row's stop.
function http(url, { method = "GET", headers = {}, body, family, ip, expect5xx = false } = {}) {
  const u = new URL(url);
  const h = { "user-agent": "graftyard-mrow/1", "accept-encoding": "identity", ...headers };
  if (BED && ip) h["x-bed-ip"] = ip;
  let b = body;
  if (body !== undefined && !Buffer.isBuffer(body) && typeof body !== "string") { h["content-type"] ??= "application/json"; b = JSON.stringify(body); }
  if (b !== undefined) h["content-length"] = Buffer.byteLength(b);
  const t0 = Date.now();
  return new Promise((resolve, reject) => {
    const req = (u.protocol === "https:" ? httpsRequest : httpRequest)(u, { method, headers: h, family: BED ? undefined : family, timeout: 120000 }, (res) => {
      const chunks = [];
      res.on("data", (c) => chunks.push(c));
      res.on("end", () => {
        const raw = Buffer.concat(chunks);
        const enc = res.headers["content-encoding"];
        const text = enc === "gzip" ? gunzipSync(raw) : enc === "br" ? brotliDecompressSync(raw) : enc === "deflate" ? inflateSync(raw) : raw;
        const headers = res.headers;
        const keep = Object.fromEntries(Object.entries(headers).filter(([k]) =>
          /^(x-ratelimit|retry-after|link|x-graft-rate-isolate)/.test(k) || (res.statusCode >= 400 && /^(x-graft-trace|server-timing)$/.test(k))));
        appendFileSync(LOG, JSON.stringify({ at: t0, url: u.pathname + u.search, method, family: family ?? null, status: res.statusCode,
          headers: keep, body: text.toString().slice(0, 300), ms: Date.now() - t0 }) + "\n");
        if (res.statusCode >= 500 && !expect5xx) {
          console.log(`STOP ${method} ${u.pathname}: ${res.statusCode} ${JSON.stringify(text.toString().slice(0, 200))}`);
          stop = true;
        }
        let json = null;
        try { json = JSON.parse(text.toString()); } catch {}
        resolve({ status: res.statusCode, json, text, headers });
      });
    });
    req.on("timeout", () => req.destroy(new Error("timeout")));
    req.on("error", reject);
    if (b !== undefined) req.write(b);
    req.end();
  });
}

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const names = {
  account: (id) => `names:${shard("graftyard/names/account/", be64(id))}`,
  login: (l) => `names:${shard("graftyard/names/login/", Buffer.from(l.toLowerCase()))}`,
  slug: (s) => `names:${shard("graftyard/names/app-slug/", Buffer.from(s))}`,
  app: (id) => `names:${shard("graftyard/names/app/", be64(id))}`,
  installation: (id) => `names:${shard("graftyard/names/installation/", be64(id))}`,
  repo: (id) => `names:${shard("graftyard/names/repo/", be64(id))}`,
};
const A62 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
function pat() {
  const s = Array.from(randomBytes(30), (b) => A62[b % 62]).join("");
  let crc = 0xffffffff;
  for (const c of Buffer.from(s)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A62[v % 62]; v = Math.floor(v / 62); }
  const h = createHash("sha256").update("graftyard/token/").update(s).digest();
  return { text: `ghp_${s}${tail.join("")}`, hash: [...h], shard: h.readUInt32BE(0) % 3072 };
}
const b64 = (x) => Buffer.from(x).toString("base64url");
function jwt(app, privateKey) {
  const now = Math.floor(Date.now() / 1000);
  const h = b64(JSON.stringify({ alg: "RS256", typ: "JWT" })), p = b64(JSON.stringify({ iat: now - 30, exp: now + 540, iss: app }));
  return `${h}.${p}.${b64(createSign("RSA-SHA256").update(`${h}.${p}`).sign(privateKey))}`;
}
const tri = (sites) => ({ name: "Tri", sites, home: sites[0], generation: 1, moving_from: null, at: 1 });
const made = new Set();
async function mk(base, chain, sites) {
  if (!base || made.has(`${base} ${chain}`)) return;
  const r = await http(`${base}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(tri(sites)))}`);
  if (r.json?.role !== "leader") throw new Error(`mk ${chain}: ${r.status} ${r.text.toString().slice(0, 200)}`);
  made.add(`${base} ${chain}`);
}
// The operator's command through an edge's `/_bed/identity` (test-faults). The front's system chains are made first in
// the bed; an owner chain's group is made by the route itself.
async function commit(where, chain, op, ...allowed) {
  const [base, bed] = where === "front" ? [cfg.front, FRONT_BED] : [cfg.cell, CELL_BED];
  if (where === "front" && !/^(authz|identity):/.test(chain)) await mk(cfg.front_mk, chain, cfg.front_sites);
  const r = await http(`${base}/_bed/identity`, { method: "POST", headers: { "x-bed-token": bed }, body: { chain, cmd: { cred: OP, op } } });
  const out = r.json?.outcome;
  if (!out?.ok && !allowed.some((a) => JSON.stringify(out ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]} at ${where}: ${r.status} ${r.text.toString().slice(0, 300)}`);
  }
  return out;
}
const rate = (op, key, body) => http(`${cfg.ratebed}/rate/${op}?key=${encodeURIComponent(key)}`,
  { method: body === undefined ? "GET" : "POST", headers: { "x-ratebed-token": RATEBED }, body });
// The counter's window holding now (`graftyard_wire::rate::window_start`), and a flush from an isolate of its own that
// brings the count to `own`. Waits out a window about to turn, so the check runs inside one.
async function fill(key, resource, len, own) {
  const off = BigInt("0x" + createHash("sha256").update(key).digest("hex").slice(0, 16)) % BigInt(len);
  const at = () => BigInt(Math.floor(Date.now() / 1000));
  const startOf = (now) => (now < off ? off - BigInt(len) : (now - off) / BigInt(len) * BigInt(len) + off);
  let now = at(), start = startOf(now);
  if (Number(start) + len - Number(now) < 20) { await sleep((Number(start) + len - Number(now) + 1) * 1000); now = at(); start = startOf(now); }
  const flush = async (n) => (await rate("flush", key, { isolate: `mrow-${cfg.tag}-${key}-${resource}`, counts: [{ resource, window: Number(start), own: n }] })).json?.totals?.[0]?.total;
  const have = await flush(0);
  const got = await flush(Math.max(0, own - have));
  if (got !== own) throw new Error(`fill ${key} ${resource}: ${have} then ${got}, not ${own}`);
}

// The client addresses: in the bed, two documentation addresses; hosted, the orb's one egress address as Cloudflare
// sees it (every connection leaves through one proxy, so there is no second address: `b` is null and the
// other-address control runs in the bed only).
async function addresses() {
  if (BED) return { a: { ip: "203.0.113.7", key: "203.0.113.7" }, b: { ip: "2001:db8:7:1::5", key: "2001:db8:7:1::/64" } };
  const ip = (await http("https://cloudflare.com/cdn-cgi/trace")).text.toString().match(/^ip=(.+)$/m)?.[1];
  if (!ip) throw new Error("no egress address from /cdn-cgi/trace");
  return { a: { key: ip.includes(":") ? prefix64(ip) : ip }, b: null };
}

// `graftyard_wire::IpPrefix::parse` of an IPv6 address: its /64, the last four segments zeroed, in RFC 5952's form
// (the first longest run of two or more zero segments as `::`), as Rust's `Ipv6Addr` displays it.
function prefix64(v6) {
  const [l, r] = v6.includes("::") ? v6.split("::") : [v6, null];
  const L = l ? l.split(":") : [], R = r ? r.split(":") : [];
  const seg = r === null ? L : [...L, ...Array(8 - L.length - R.length).fill("0"), ...R];
  const n = seg.map((x, i) => (i < 4 ? parseInt(x, 16) : 0));
  let best = [-1, 0];
  for (let i = 0; i < 8;) {
    if (n[i] !== 0) { i++; continue; }
    let j = i; while (j < 8 && n[j] === 0) j++;
    if (j - i > best[1] && j - i >= 2) best = [i, j - i];
    i = j;
  }
  const hx = n.map((x) => x.toString(16));
  const out = best[0] < 0 ? hx.join(":") : `${hx.slice(0, best[0]).join(":")}::${hx.slice(best[0] + best[1]).join(":")}`;
  return `${out}/64`;
}
if (verb === "prefix") { console.log(prefix64(cfgPath)); process.exit(0); }
async function run() {
  const t0 = Date.now();
  const at = { start: new Date(t0).toISOString() };
  // ---- seed: the row's Apps on the front's install `Authz` ----
  const INSTALL = 1;
  await mk(cfg.front_mk, "ids", cfg.front_sites);
  await mk(cfg.cell_mk, "ids", cfg.cell_sites);
  await commit("front", names.account(INSTALL), { InitPlacement: { owner: INSTALL, record: tri(cfg.front_sites) } }, "RecordExists");
  await commit("front", `authz:${INSTALL}`, { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
  const PERMS = { contents: "Write", metadata: "Read" };
  const apps = {};
  for (const kind of ONLY_CONTENT ? [] : ["agent", "workspace", "ci"]) {
    const slug = `mrow-${T}-${kind}`;
    const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
    const out = await commit("front", names.slug(slug), { ClaimSlug: { slug, owner: INSTALL } });
    const id = out?.ok?.out?.App;
    if (!id) throw new Error(`ClaimSlug ${slug}: ${JSON.stringify(out)}`);
    const record = { id, slug, name: slug, client: `Iv1.${id.toString(16).padStart(16, "0")}`,
      keys: [{ id: 1, public: [...publicKey.export({ type: "spki", format: "der" })], created: Date.now() }], permissions: PERMS,
      events: [], webhook: null, webhook_secret: null, client_secrets: [], callbacks: [], public: true };
    await commit("front", `authz:${INSTALL}`, { PutApp: { record } });
    await commit("front", names.app(id), { RegisterApp: { app: id, owner: INSTALL } });
    if (kind !== "ci") await commit("front", `authz:${INSTALL}`, { PutAgentApp: { app: id, kind: "GraftyardRun", confine: null } });
    apps[kind] = { id, slug, privateKey, pem: privateKey.export({ type: "pkcs8", format: "pem" }) };
  }
  console.log(`row Apps on the front's install Authz: ${Object.values(apps).map((a) => `${a.slug} (${a.id})`).join(", ")}`);
  // ---- seed: users and orgs, routed to the cell by their `Placement` ----
  // Ids with the front's own cell bits (0), each new per run, which the front's `Ids` never leases (block 0 offsets
  // past the genesis's few).
  const base = 7_000_000 + (Date.now() % 100_000) * 10;
  const ids = ONLY_CONTENT ? { mold: base + 1, mnew: base + 2 } : { mold: base + 1, mnew: base + 2, ta: base + 3, tb: base + 4, tc: base + 5 };
  const login = (k) => `${k}-${T}`;
  const inst = { ta: base + 6, tb: base + 7, tc: base + 8, ci: base + 9 };
  const pats = {};
  for (const [k, id] of Object.entries(ids)) {
    const kind = k.startsWith("m") ? "User" : "Org";
    await commit("front", names.account(id), { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
    await commit("front", names.account(id), { InitPlacement: { owner: id, record: tri(cfg.cell_sites) } }, "RecordExists");
    await commit("front", names.login(login(k)), { ClaimLogin: { login: login(k), kind, account: id } });
    await commit("front", names.account(id), { SetAccountLogin: { account: id, login: login(k) } });
    await commit("cell", `authz:${id}`, { Open: { kind, enterprise: null } });
    if (kind === "User") {
      const created = k === "mold" ? Date.now() - 2 * DAY : Date.now();
      await commit("cell", `identity:${id}`, { Create: { login: login(k), kind, created } }, "AlreadyCreated");
      const t = pat();
      await commit("front", `tokens:${t.shard}`, { Store: { hash: t.hash, kind: "Pat", account: id, scopes: 1, expires: null } });
      pats[k] = t.text;
    } else {
      await commit("front", names.installation(inst[k]), { RegisterInstallation: { id: inst[k], app: apps.workspace.id, owner: id } });
      await commit("cell", `authz:${id}`, { Install: { id: inst[k], row: { app: apps.workspace.id, repos: "All", permissions: PERMS }, app_owner: INSTALL } });
    }
  }
  if (!ONLY_CONTENT) {
    await commit("front", names.installation(inst.ci), { RegisterInstallation: { id: inst.ci, app: apps.ci.id, owner: ids.ta } });
    await commit("cell", `authz:${ids.ta}`, { Install: { id: inst.ci, row: { app: apps.ci.id, repos: "All", permissions: PERMS }, app_owner: INSTALL } });
  }
  // `mfront`: an owner placed on the front's own sites (cell 0), whose repository the front's edge serves itself; mold
  // and mnew get write on it, so one caller's writes alternate between the cell and the front.
  ids.mfront = base + 10;
  {
    const id = ids.mfront, l = login("mfront");
    await commit("front", names.account(id), { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
    await commit("front", names.account(id), { InitPlacement: { owner: id, record: tri(cfg.front_sites) } }, "RecordExists");
    await commit("front", names.login(l), { ClaimLogin: { login: l, kind: "User", account: id } });
    await commit("front", names.account(id), { SetAccountLogin: { account: id, login: l } });
    await commit("front", `authz:${id}`, { Open: { kind: "User", enterprise: null } });
    const t = pat();
    await commit("front", `tokens:${t.shard}`, { Store: { hash: t.hash, kind: "Pat", account: id, scopes: 1, expires: null } });
    pats.mfront = t.text;
  }
  const repos = {};
  // Through the front, as a client creates one: routed to the cell by the caller, `RepoOwner` written on the front.
  for (const [k, name, priv] of [["mold", "pub", false], ["mnew", "r", true], ["mfront", "f", false]]) {
    const r = await http(`${cfg.front}/api/v3/user/repos`, { method: "POST", headers: { authorization: `token ${pats[k]}`, accept: "application/vnd.github+json" },
      body: { name, private: priv } });
    if (r.status !== 201 || !r.json?.id) throw new Error(`create ${k}/${name}: ${r.status} ${r.text.toString().slice(0, 300)}`);
    repos[k] = r.json.id;
  }
  check(Math.floor(repos.mold / 2 ** 45) === 1 && Math.floor(repos.mnew / 2 ** 45) === 1, `the cell's repositories carry cell bits 1: ${repos.mold}, ${repos.mnew}`);
  check(Math.floor(repos.mfront / 2 ** 45) === 0, `mfront's repository carries the front's bits 0: ${repos.mfront}`);
  for (const k of ["mold", "mnew"]) await commit("front", `authz:${ids.mfront}`, { SetGrant: { repo: repos.mfront, user: ids[k], permission: "Write" } });
  writeFileSync(STATE, JSON.stringify({ apps: Object.fromEntries(Object.entries(apps).map(([k, a]) => [k, { id: a.id, slug: a.slug, pem: a.pem }])), ids, inst, repos }), { mode: 0o600 });
  console.log(`seeded ${Object.keys(ids).map(login).join(", ")} with Placement on ${cfg.cell_sites}; repos ${repos.mold}, ${repos.mnew}`);
  at.seeded = Date.now() - t0;

  // ---- `graftyard agents tenant` for ta and tb, and the operator's commits ----
  const tokenFile = `${cfg.out}/status.token`;
  writeFileSync(tokenFile, STATUS, { mode: 0o600 });
  const tenant = (k) => execFileSync(process.env.GRAFTYARD_BIN, ["agents", "tenant", "--controller", cfg.controller, "--token-file", tokenFile,
    "--org", login(k), "--owner-ids", String(ids[k]), "--app-ids", `${apps.agent.id},${apps.workspace.id}`, "--out", cfg.out], { encoding: "utf8" });
  const keysOf = (k) => JSON.parse(readFileSync(`${cfg.out}/agents-tenant-${login(k)}.request.json`, "utf8"));
  const commitKeys = async (k) => { for (const r of keysOf(k)) await commit("cell", r.chain, r.cmd.op); };
  if (!ONLY_CONTENT) for (const k of ["ta", "tb"]) { console.log(tenant(k).trim().replace(cfg.out, "<out>")); await commitKeys(k); }

  const H = (bearer) => ({ authorization: bearer, accept: "application/vnd.github+json", "user-agent": "graftyard-mrow/1" });
  const api = (method, path, { bearer, body, family, ip, headers } = {}) =>
    http(`${cfg.front}/api/v3${path}`, { method, headers: { ...(bearer ? H(bearer) : { accept: "application/vnd.github+json" }), ...headers }, body, family, ip });
  const { a: A, b: Bv6 } = await addresses();
  console.log(`client addresses: ${BED ? `${A.key}, ${Bv6.key}` : "the orb's one egress address"}`);

  if (!ONLY_CONTENT) {
  const gitH = { "git-protocol": "version=2", "user-agent": "git/2.43.0", accept: "*/*" };
  // ---- 1. anonymous git: concurrent negotiations (on a key with no window spent) ----
  const pkt = (s) => { const b = Buffer.from(s); return Buffer.concat([Buffer.from((b.length + 4).toString(16).padStart(4, "0")), b]); };
  const lsRefs = Buffer.concat([pkt("command=ls-refs\n"), Buffer.from("0001"), pkt("peel\n"), pkt("ref-prefix refs/heads/\n"), Buffer.from("0000")]);
  const post = (addr) => http(`${cfg.front}/${login("mold")}/pub.git/git-upload-pack`, { method: "POST", body: lsRefs,
    headers: { ...gitH, "content-type": "application/x-git-upload-pack-request" }, family: addr.family, ip: addr.ip, expect5xx: true });
  const C = Bv6 ?? A;
  const gkey = `rate:git:${C.key}`;
  const held0 = (await rate("push_state", gkey)).json?.leases ?? 0;
  for (let i = held0; i < 8; i++) await rate("hold", gkey, { id: `mrow-${i}`, max: 100 });
  const full = await post(C);
  check(full.status === 429 && /concurrent/.test(full.text.toString()) && full.headers["retry-after"] === "5",
    `with 8 leases held, an anonymous POST: ${full.status} retry-after ${full.headers["retry-after"]}`);
  await rate("release", gkey, { id: `mrow-${held0}` });
  const through = await post(C);
  let held = -1;
  for (let i = 0; i < 40 && held !== 7; i++) { await sleep(250); held = (await rate("push_state", gkey)).json?.leases; }
  check(through.status !== 429 && held === 7, `with one free: ${through.status}, then ${held} leases held (its own given back)`);
  for (let i = 0; i < 8; i++) await rate("release", gkey, { id: `mrow-${i}` });

  // ---- 2. anonymous git: the hour window ----
  const adv = (addr, bearer) => http(`${cfg.front}/${login("mold")}/pub.git/info/refs?service=git-upload-pack`,
    { headers: { ...gitH, ...(bearer ? { authorization: bearer } : {}) }, family: addr.family, ip: addr.ip, expect5xx: true });
  await fill(`rate:git:${A.key}`, "core", 3600, 598);
  const g = [await adv(A), await adv(A), await adv(A)];
  check(g[0].status !== 429 && g[1].status !== 429 && g[2].status === 429,
    `anonymous advertisements at 598 of 600: ${g.map((x) => x.status).join(", ")}`);
  check(Number(g[2].headers["retry-after"]) > 0 && !g[2].text.toString().includes("version 2") && /^text\/plain/.test(g[2].headers["content-type"] ?? ""),
    `the 429 carries retry-after ${g[2].headers["retry-after"]} and no git byte`);
  const other = Bv6 ? await adv(Bv6) : null, authed = await adv(A, `token ${pats.mold}`);
  check((!other || other.status !== 429) && authed.status !== 429,
    `${other ? `the other address ${other.status}, ` : "(one egress address hosted: no other-address control) "}an authenticated one from the spent address ${authed.status}`);
  const meta = await http(`${cfg.front}/api/v3/meta`, { family: A.family, ip: A.ip });
  check(meta.status === 200, `the front's own /meta from the spent address: ${meta.status}`);
  at.git = g.map((x) => x.status).concat(other?.status ?? null, authed.status);

  // ---- 3. repository creation and forks ----
  await fill(`rate:creates:${ids.mold}`, "core", 3600, 49);
  const c1 = await api("POST", "/user/repos", { bearer: `token ${pats.mold}`, body: { name: `c1-${Date.now() % 100000}` } });
  await sleep(2500);
  const c2 = await api("POST", "/user/repos", { bearer: `token ${pats.mold}`, body: { name: `c2-${Date.now() % 100000}` } });
  const fk = await api("POST", `/repos/${login("mold")}/pub/forks`, { bearer: `token ${pats.mold}`, body: { name: `fk-${Date.now() % 100000}` } });
  check(c1.status === 201 && c2.status === 429 && fk.status === 429, `creations into mold at 49 of 50: ${c1.status}, ${c2.status}; a fork ${fk.status}`);
  check(Number(c2.headers["retry-after"]) > 0, `the creation's 429 carries retry-after ${c2.headers["retry-after"]}`);

  }
  // ---- 4. the front's content count ("`front-content`") ----
  // Label writes alternate mnew/r (cell 1) and mfront/f (served by the front itself, cell 0), aligned to the start of
  // the caller's content minute, until the first 429 or 20 + 20 x N + 5 (N the distinct front isolates seen), then 3
  // more. The front isolate is the cell answer's `x-graft-front-isolate`, or the front-served answer's own
  // `x-graft-rate-isolate`. A 429 on a cell write that carries `x-graft-rate-isolate` but no `x-graft-front-isolate`
  // came from the cell.
  const minuteOf = (key) => {
    const off = Number(BigInt("0x" + createHash("sha256").update(key).digest("hex").slice(0, 16)) % 60n);
    const now = Math.floor(Date.now() / 1000);
    const start = now < off ? off - 60 : Math.floor((now - off) / 60) * 60 + off;
    return { off, start };
  };
  const burst = async (k, n0) => {
    const key = `rate:user:${ids[k]}`;
    const { start } = minuteOf(key);
    const next = start + 60;
    await sleep(Math.max(0, next * 1000 - Date.now()) + 300);
    const window = next, ends = (next + 60) * 1000;
    const out = [], isolates = new Set();
    let first429 = 0, extra = 0, limit = n0 ?? 25 + 20;
    for (let i = 1; ; i++) {
      if (n0 ? i > n0 : (first429 ? extra >= 3 : i > limit)) break;
      const [owner, repo] = i % 2 ? [k, k === "mnew" ? "r" : "pub"] : ["mfront", "f"];
      const t = Date.now();
      const r = await api("POST", `/repos/${login(owner)}/${repo}/labels`, { bearer: `token ${pats[k]}`, body: { name: `fc${i}-${Date.now() % 100000}`, color: "ffffff" } });
      const cellWrite = owner !== "mfront";
      const front = cellWrite ? r.headers["x-graft-front-isolate"] : r.headers["x-graft-rate-isolate"];
      if (front) isolates.add(front);
      out.push({ i, cell: cellWrite ? 1 : 0, status: r.status, retry: r.headers["retry-after"] ?? null, front: front ?? null,
        cellIsolate: cellWrite ? r.headers["x-graft-rate-isolate"] ?? null : null, at: t, done: Date.now() });
      if (r.status === 429 && !first429) first429 = i;
      else if (first429) extra++;
      if (!n0 && !first429) limit = Math.min(100, 20 + 20 * Math.max(1, isolates.size) + 5);
    }
    const fits = out.every((w) => w.done <= ends);
    return { window, out, isolates: isolates.size, first429, fits };
  };
  const nb = await burst("mnew");
  const N = nb.isolates, f = nb.first429;
  const after = nb.out.filter((w) => w.i > f);
  console.log(`MEASURE front-content: mnew ${nb.out.length} writes in its minute (fits ${nb.fits}), first 429 at ${f || "none"}, N ${N} front isolates; ${JSON.stringify(nb.out.map((w) => `${w.cell}:${w.status}`))}`);
  if (!nb.fits) { console.log(`VOID mnew's ${nb.out.length} writes did not fit inside one content minute: the check is void, not failed`); voided = true; }
  check(f >= 21 && f <= 20 + 20 * N, `mnew's first 429 at write ${f} (pass: 21 to ${20 + 20 * N}, N ${N})${f === 21 ? "; exactly 21 meets the strict line" : ""}`);
  check(f > 0 && after.every((w) => w.status === 429 && Number(w.retry) > 0) && Number(nb.out[f - 1].retry) > 0,
    `every write from the first 429 on is 429 with retry-after: ${JSON.stringify(nb.out.slice(Math.max(0, f - 1)).map((w) => `${w.status}/${w.retry}`))}`);
  const fromCell = nb.out.filter((w) => w.status === 429 && w.cell === 1 && (!w.front || w.cellIsolate));
  check(fromCell.length === 0, `no 429 on a cell write came from the cell: ${fromCell.length}`);
  const ok201 = nb.out.filter((w) => w.status === 201);
  check(new Set(ok201.map((w) => w.cell)).size === 2, `both the cell and the front took mnew's writes before the limit: ${ok201.filter((w) => w.cell === 1).length} and ${ok201.filter((w) => w.cell === 0).length}`);
  // An isolate sends its last counts beside its next request on the key, once FLUSH_EVERY_MS (1 s) has passed, and drops
  // them when the window turns: three reads by mnew inside the window flush what its writes left unsent.
  for (let i = 0; i < 3 && Date.now() < (nb.window + 57) * 1000; i++) { await sleep(1100); await api("GET", "/user", { bearer: `token ${pats.mnew}` }); }
  await sleep(500);
  const frontTotal = (await http(`${cfg.front}/_bed/rate_total?user=${ids.mnew}&window=${nb.window}`, { headers: { "x-bed-token": FRONT_BED } })).json?.totals?.find((t) => t.resource === "content_minute")?.total;
  check(frontTotal === ok201.length, `the front's counter for mnew's content minute holds the 201s exactly: ${frontTotal}, 201s ${ok201.length}`);
  const cellTotal = (await rate("flush", `rate:user:${ids.mnew}`, { isolate: `mrow-${T}-read`, counts: [{ resource: "content_minute", window: nb.window, own: 0 }] })).json?.totals?.[0]?.total;
  check(cellTotal === 0, `the cell's counter for mnew's content minute holds 0: ${cellTotal}`);
  const ob = await burst("mold", Math.min(80, nb.out.length));
  console.log(`MEASURE front-content: mold ${ob.out.length} writes (fits ${ob.fits}): ${JSON.stringify(ob.out.map((w) => `${w.cell}:${w.status}`))}`);
  check(ob.fits && ob.out.every((w) => w.status === 201), `mold (two days old) sends ${ob.out.length}, all 201: ${ob.out.filter((w) => w.status === 201).length}`);
  at.content = { mnew: nb, mold: ob, frontTotal, cellTotal, N, first429: f };
  if (!ONLY_CONTENT) {
  // ---- 5. tenant keys ----
  const tenantJwt = async (k, token = STATUS) => {
    const r = await http(`${cfg.controller}/_controller/tenant-jwt/${login(k)}`, { method: "POST", headers: { "x-controller-token": token }, body: { app: "WORKSPACE", id: apps.workspace.id }, expect5xx: true });
    return { status: r.status, jwt: r.json?.jwt };
  };
  const first = JSON.stringify(keysOf("ta").map((r) => r.cmd.op.SetTenantAppKey.key.public));
  tenant("ta");
  check(JSON.stringify(keysOf("ta").map((r) => r.cmd.op.SetTenantAppKey.key.public)) === first, "a second agents tenant for ta answers the keys its OrgSlots drew first");
  const ja = (await tenantJwt("ta")).jwt, jb = (await tenantJwt("tb")).jwt;
  check(!!ja && !!jb, "the controller's OrgSlots signed a JWT for ta and for tb");
  const jc = jwt(apps.workspace.id, apps.workspace.privateKey);
  const mint = (i, j) => api("POST", `/app/installations/${i}/access_tokens`, { bearer: `Bearer ${j}`, body: {} });
  for (const [k, j, own, oth] of [["ta", ja, inst.ta, inst.tb], ["tb", jb, inst.tb, inst.ta]]) {
    const a = await mint(own, j), b = await mint(oth, j);
    check(a.status === 201 && a.json?.token?.startsWith("ghs_"), `${k}'s key on its own installation: ${a.status}`);
    check(b.status === 401, `${k}'s key on the other tenant's installation: ${b.status}`);
  }
  for (const k of ["ta", "tb", "tc"]) {
    const r = await mint(inst[k], jc);
    check(r.status === 401, `the row App's own key on ${k}'s installation: ${r.status}`);
  }
  for (const [k, j, want] of [["ta", ja, 200], ["ta", jb, 401], ["tb", jb, 200], ["ta", jc, 401]]) {
    const r = await api("GET", `/orgs/${login(k)}/installation`, { bearer: `Bearer ${j}` });
    check(r.status === want && (want !== 200 || r.json?.id === inst[k]), `GET /orgs/${k}/installation: ${r.status}, want ${want}`);
  }
  const ci = await mint(inst.ci, jwt(apps.ci.id, apps.ci.privateKey));
  check(ci.status === 201, `the non-agent App with its record's key: ${ci.status}`);
  const noTok = await http(`${cfg.controller}/_controller/tenant/${login("ta")}`, { method: "POST", body: "{}", expect5xx: true });
  check(noTok.status !== 200 && !noTok.text.toString().includes('"agent"'), `the tenant route without the token: ${noTok.status}, no key`);
  const none = await tenantJwt("tc");
  check(none.status === 404 && !none.jwt, `a JWT for tc, whose keys were never drawn: ${none.status}`);

  // ---- 6. F245: tb's OrgSlots storage lost ----
  const w0 = Date.now();
  const wiped = await http(`${cfg.controller}/_controller/tenant-wipe/${login("tb")}`, { method: "POST", headers: { "x-controller-token": STATUS }, body: "{}" });
  const gone = await tenantJwt("tb");
  check(wiped.status === 200 && gone.status === 404, `tb's OrgSlots wiped (${wiped.status}): its JWT ${gone.status}`);
  const lost = await mint(inst.tb, jb);
  check(lost.status === 201, `tb's JWT signed before the wipe still mints until a new key commits: ${lost.status}`);
  tenant("tb");
  const w1 = Date.now();
  await commitKeys("tb");
  const w2 = Date.now();
  const jb2 = (await tenantJwt("tb")).jwt;
  let m2 = { status: 0 }, tries = 0;
  for (; tries < 30; tries++) { m2 = await mint(inst.tb, jb2); if (m2.status === 201) break; await sleep(1000); }
  const w3 = Date.now();
  const old = await mint(inst.tb, jb);
  check(m2.status === 201 && old.status === 401, `after the rerun and the commit, tb's new key mints (${m2.status}) and the old is ${old.status}`);
  at.f245 = { tenant_ms: w1 - w0, commit_ms: w2 - w1, first_mint_ms: w3 - w2, mint_tries: tries + 1, wipe_to_mint_ms: w3 - w0 };
  console.log(`MEASURE F245: wipe to agents tenant ${w1 - w0} ms, commit ${w2 - w1} ms, to the next 201 mint ${w3 - w2} ms (${tries + 1} tries); ${w3 - w0} ms in all`);

  // ---- 7. F243: label writes and pages through the front ----
  const want = Array.from({ length: 5 }, (_, i) => `f243-${T}-${i}`);
  const made5 = [];
  for (const name of want) made5.push((await api("POST", `/repos/${login("mold")}/pub/labels`, { bearer: `token ${pats.mold}`, body: { name, color: "ededed" } })).status);
  check(made5.every((s) => s === 201), `five label writes through the front: ${made5}`);
  let url = `/repos/${login("mold")}/pub/labels?per_page=2`;
  const seen = [], pages = [];
  while (url && pages.length < 40) {
    const r = await api("GET", url, { bearer: `token ${pats.mold}` });
    pages.push([url, r.status]);
    if (r.status !== 200) break;
    seen.push(...r.json.map((x) => x.name));
    const nxt = /<([^>]+)>; rel="next"/.exec(r.headers.link ?? "")?.[1];
    url = nxt ? nxt.replace(/^https?:\/\/[^/]+\/api\/v3/, "") : null;
  }
  check(pages.every(([, s]) => s === 200) && pages.slice(1).every(([u]) => u.startsWith(`/repositories/${repos.mold}/labels`))
    && want.every((n) => seen.filter((x) => x === n).length === 1), `the pages at per_page=2: ${pages.length}, each 200 and by id after the first, the five labels once each`);
  const errs = readFileSync(LOG, "utf8").trim().split("\n").map((l) => JSON.parse(l)).filter((l) => l.at >= t0 && l.status >= 400 && l.headers["x-graft-trace"]);
  console.log(`answers of 400 or more with x-graft-trace kept: ${errs.length}`);

  }
  writeFileSync(`${cfg.out}/run-${T}.json`, JSON.stringify({ at, results, apps: Object.values(apps).map((a) => ({ slug: a.slug, id: a.id })) }, null, 1));
}

async function undo() {
  // Every run's row Apps under this out folder (a rerun seeds new ones), then the read back on the last run's.
  const runs = readdirSync(STATE_DIR).filter((f) => /^state-.*\.json$/.test(f)).map((f) => JSON.parse(readFileSync(`${STATE_DIR}/${f}`, "utf8")))
    .filter((r) => r.apps.agent);
  if (!runs.length) { console.log("no row Apps to undo (a content-only run seeds none)"); return; }
  for (const r of runs) for (const k of ["agent", "workspace"]) await commit("front", "authz:1", { DeleteAgentApp: { app: r.apps[k].id } });
  for (const r of runs) console.log(`row debris kept in the front's install Authz history: ${Object.values(r.apps).map((a) => `${a.slug} (${a.id})`).join(", ")}`);
  const s = JSON.parse(readFileSync(STATE, "utf8"));
  // Read back: neither row App is a GraftyardRun App on the cell's edge any more, so the record's own key verifies
  // again (`for_owner`), and a JWT signed with a key nobody holds answers 401 as before.
  console.log(`DeleteAgentApp committed for ${s.apps.agent.slug} and ${s.apps.workspace.slug}`);
  // Read back through the cell's edge: the workspace App is no GraftyardRun App now, so on tc, which has no tenant key,
  // its record's own key mints again, where the run's check 2 answered 401.
  const key = (await import("node:crypto")).createPrivateKey(s.apps.workspace.pem);
  let m = { status: 0 };
  for (let i = 0; i < 10 && m.status !== 201; i++) {
    m = await http(`${cfg.front}/api/v3/app/installations/${s.inst.tc}/access_tokens`, { method: "POST", body: {},
      headers: { authorization: `Bearer ${jwt(s.apps.workspace.id, key)}`, accept: "application/vnd.github+json" } });
    if (m.status !== 201) await sleep(1000);
  }
  check(m.status === 201, `after the undo, the row App's record key mints on tc again: ${m.status}`);
}

try {
  if (verb === "run") await run();
  else if (verb === "undo") await undo();
  else { console.log("usage: driver.mjs run|undo <row.json>"); process.exit(2); }
} catch (e) {
  console.log(`FAIL ${e.message}`);
  bad++;
}
console.log(stop ? "STOP: an unexpected 5xx" : bad ? `${bad} failed` : voided ? "VOID: the content check did not fit its minute" : "every check passed");
process.exit(stop ? 3 : bad ? 1 : voided ? 4 : 0);
