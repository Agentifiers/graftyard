// managedbed's requests (`run.sh`): managed mode's public-service rules through the edge's own wasm. Edge 0 runs with
// `MANAGED=on` and `RATE_LIMITS=on`, edge 1 with neither. Seeds, as the operator through `/_bed/identity`: users
// `mold` (created two days ago) and `mnew` (created now), each with a PAT; then through edge 1, which counts nothing,
// `mold/pub` (public) and `mnew/r`. Each limit is brought to one below its cap by a flush to its `RateCounter` (the
// front's `/rate/flush`, as another isolate's count would arrive), so a check costs two requests, not hundreds:
//   1. anonymous git: from one address, edge 0's upload-pack advertisements are admitted to `ANON_GIT_HOUR` (600) and
//      the next is 429 with `Retry-After` and no git byte; the same address on edge 1, an authenticated fetch from it
//      on edge 0, and another address on edge 0 are 200;
//   2. concurrency: with the address's `ANON_GIT_CONCURRENT` (8) leases held, an anonymous upload-pack POST is 429;
//      with one free it goes through (the bed runs no git cache shard, so it ends at the shard's 503 with
//      `Retry-After`), and its lease is given back once its answer ends;
//   3. signup: from one address, the signup past `SIGNUP_IP_HOUR` (5) is 429 with `Retry-After`, edge 1 still signs up;
//      past an autonomous system's `SIGNUP_ASN_HOUR` (100; the front sets `cf.asn` from `x-bed-asn`), another
//      address's in it is 429 too, and one in another autonomous system signs up;
//   4. repository creation and forks: past an owner's `CREATES_HOUR` (50), `POST /user/repos` and a fork into it are
//      429; edge 1 creates and forks;
//   5. a new account's content limits: `mnew`'s label write past 20 a minute is 429, while `mold`'s at the same count
//      goes through (80), and `mnew`'s on edge 1 too.
// No token is printed.
//   node tests/managedbed/drive.mjs <front url> <bed dir>
import { createHash, randomBytes } from "node:crypto";

const [F] = process.argv.slice(2);
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const OLD = 7500001, NEW = 7500002;
const LOGINS = { [OLD]: "mold", [NEW]: "mnew" };
const DAY = 24 * 3600 * 1000;

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };

async function mk(chain) {
  const r = await fetch(`${F}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(TRI))}`);
  const v = await r.json();
  if (v.role !== "leader") throw new Error(`mk ${chain}: ${JSON.stringify(v)}`);
}
async function commit(chain, op, ...allowed) {
  const r = await fetch(`${F}/_bed/identity`, { method: "POST", headers: { "x-bed-token": "cw-bed", "x-cw-edge": "1" },
    body: JSON.stringify({ chain, cmd: { cred: OP, op } }) });
  const v = await r.json();
  if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 300)}`);
  }
  return v.outcome;
}
const A62 = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
function token() {
  const secret = Array.from(randomBytes(30), (b) => A62[b % 62]).join("");
  let crc = 0xffffffff;
  for (const c of Buffer.from(secret)) { crc ^= c; for (let k = 0; k < 8; k++) crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1)); }
  let v = (crc ^ 0xffffffff) >>> 0;
  const tail = Array(6).fill("0");
  for (let i = 5; i >= 0; i--) { tail[i] = A62[v % 62]; v = Math.floor(v / 62); }
  const h = createHash("sha256").update("graftyard/token/").update(secret).digest();
  return { text: `ghp_${secret}${tail.join("")}`, hash: [...h], shard: h.readUInt32BE(0) % 3072 };
}

// The window holding now for a counter named `name` (`graftyard_wire::rate::window_start`), and a flush that brings
// its count to `own`, from an isolate of its own. Waits out a window about to turn, so the checks run in one.
async function fill(name, resource, len, own) {
  const off = BigInt("0x" + createHash("sha256").update(name).digest("hex").slice(0, 16)) % BigInt(len);
  let now = BigInt(Math.floor(Date.now() / 1000));
  let start = now < off ? off - BigInt(len) : (now - off) / BigInt(len) * BigInt(len) + off;
  if (Number(start) + len - Number(now) < 15) {
    await sleep((Number(start) + len - Number(now) + 1) * 1000);
    now = BigInt(Math.floor(Date.now() / 1000));
    start = (now - off) / BigInt(len) * BigInt(len) + off;
  }
  const flush = async (n) => {
    const body = { isolate: `bed-${name}-${resource}`, counts: [{ resource, window: Number(start), own: n }] };
    const r = await fetch(`${F}/rate/flush?key=${encodeURIComponent(name)}`, { method: "POST", body: JSON.stringify(body) });
    return (await r.json()).totals?.[0]?.total;
  };
  // What the edges counted already (a repository create's `InitRepo` is an issue-family write), then the rest.
  const have = await flush(0);
  const got = await flush(own - have);
  if (got !== own) throw new Error(`fill ${name} ${resource}: ${have} then ${got}, not ${own}`);
}
const leases = async (name) => (await (await fetch(`${F}/rate/push_state?key=${encodeURIComponent(name)}`)).json()).leases;
const lease = (name, op, id) => fetch(`${F}/rate/${op}?key=${encodeURIComponent(name)}`, { method: "POST", body: JSON.stringify({ id, max: 100 }) });

async function http(edge, method, path, { body, pat, ip, headers = {} } = {}) {
  const h = { "user-agent": "managedbed", accept: "application/json", "x-cw-edge": String(edge), ...headers };
  if (pat) h.authorization = `token ${pat}`;
  if (ip) h["x-bed-ip"] = ip;
  let b = body;
  if (body !== undefined && !Buffer.isBuffer(body)) { h["content-type"] = "application/json"; b = JSON.stringify(body); }
  const r = await fetch(`${F}${path}`, { method, headers: h, body: b });
  const text = Buffer.from(await r.arrayBuffer());
  let json = null;
  try { json = JSON.parse(text.toString()); } catch {}
  return { status: r.status, json, text, headers: r.headers };
}

// ---- seed ----
const pats = {};
await mk("ids");
await mk(`names:${accountShard(1)}`);
await commit(`names:${accountShard(1)}`, { InitPlacement: { owner: 1, record: TRI } }, "RecordExists");
await commit("authz:1", { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
for (const a of [OLD, NEW]) {
  const login = LOGINS[a];
  for (const c of new Set([`names:${accountShard(a)}`, `names:${loginShard(login)}`])) await mk(c);
  await commit(`names:${accountShard(a)}`, { PutAccount: { id: a, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(a)}`, { InitPlacement: { owner: a, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind: "User", account: a } });
  await commit(`names:${accountShard(a)}`, { SetAccountLogin: { account: a, login } });
  await commit(`authz:${a}`, { Open: { kind: "User", enterprise: null } });
  const created = a === OLD ? Date.now() - 2 * DAY : Date.now();
  await commit(`identity:${a}`, { Create: { login, kind: "User", created } }, "AlreadyCreated");
  const t = token();
  await mk(`tokens:${t.shard}`).catch(() => {});
  await commit(`tokens:${t.shard}`, { Store: { hash: t.hash, kind: "Pat", account: a, scopes: 1, expires: null } });
  pats[a] = t.text;
}
const made = [await http(1, "POST", "/api/v3/user/repos", { pat: pats[OLD], body: { name: "pub", private: false } }),
  await http(1, "POST", "/api/v3/user/repos", { pat: pats[NEW], body: { name: "r" } })];
if (made.some((m) => m.status !== 201)) throw new Error(`seed repos: ${made.map((m) => `${m.status} ${m.text.toString().slice(0, 200)}`)}`);
console.log("seeded mold/pub (public) and mnew/r");

// ---- 1. anonymous git: the hour window ----
const IP = "203.0.113.7", IP2 = "203.0.113.8";
const adv = (edge, ip, pat) => http(edge, "GET", "/mold/pub.git/info/refs?service=git-upload-pack",
  { ip, pat, headers: { "git-protocol": "version=2", "user-agent": "git/2.43.0", accept: "*/*" } });
await fill(`rate:git:${IP}`, "core", 3600, 598);
const g = [await adv(0, IP), await adv(0, IP), await adv(0, IP)];
check(g[0].status === 200 && g[1].status === 200 && g[2].status === 429,
  `anonymous advertisements at 598 of 600: ${g.map((x) => x.status).join(", ")}`);
check(Number(g[2].headers.get("retry-after")) > 0 && !g[2].text.toString().includes("version 2")
  && g[2].headers.get("content-type")?.startsWith("text/plain"),
  `the 429 carries retry-after ${g[2].headers.get("retry-after")} and no git byte: ${JSON.stringify(g[2].text.toString())}`);
const [ctl, authed, other] = [await adv(1, IP), await adv(0, IP, pats[OLD]), await adv(0, IP2)];
check(ctl.status === 200 && authed.status === 200 && other.status === 200,
  `the same address on edge 1 ${ctl.status}, authenticated on edge 0 ${authed.status}, another address ${other.status}`);

// ---- 2. anonymous git: concurrent negotiations ----
const IP3 = "203.0.113.9";
const pkt = (s) => { const b = Buffer.from(s); return Buffer.concat([Buffer.from((b.length + 4).toString(16).padStart(4, "0")), b]); };
const lsRefs = Buffer.concat([pkt("command=ls-refs\n"), Buffer.from("0001"), pkt("peel\n"), pkt("ref-prefix refs/heads/\n"), Buffer.from("0000")]);
const post = (edge, ip) => http(edge, "POST", "/mold/pub.git/git-upload-pack", { ip, body: lsRefs,
  headers: { "git-protocol": "version=2", "user-agent": "git/2.43.0", "content-type": "application/x-git-upload-pack-request", accept: "*/*" } });
const gkey = `rate:git:${IP3}`;
for (let i = 0; i < 8; i++) await lease(gkey, "hold", `bed-${i}`);
const full = await post(0, IP3);
check(full.status === 429 && /concurrent/.test(full.text.toString()) && full.headers.get("retry-after") === "5",
  `with 8 leases held, an anonymous POST: ${full.status} retry-after ${full.headers.get("retry-after")}`);
await lease(gkey, "release", "bed-0");
const through = await post(0, IP3);
let held = -1;
for (let i = 0; i < 20 && held !== 7; i++) { await sleep(250); held = await leases(gkey); }
check(through.status !== 429 && through.status !== 500 && held === 7,
  `with one free: ${through.status} retry-after ${through.headers.get("retry-after")}, then ${held} leases held (its own given back)`);
const ctl2 = await post(1, IP3);
check(ctl2.status === through.status, `the same POST on edge 1: ${ctl2.status}`);

// ---- 3. signup ----
const signup = (edge, ip, login, asn) => http(edge, "POST", "/_t/ui/signup",
  { ip, body: { login, email: `${login}@managed.test`, password: "a long passphrase" }, headers: asn ? { "x-bed-asn": String(asn) } : {} });
const SIP = "198.51.100.4";
await fill(`rate:signup:${SIP}`, "core", 3600, 4);
const s = [await signup(0, SIP, "msign1"), await signup(0, SIP, "msign2")];
check(s[0].status === 201 && s[1].status === 429 && Number(s[1].headers.get("retry-after")) > 0,
  `signups from one address at 4 of 5: ${s.map((x) => x.status).join(", ")}, retry-after ${s[1].headers.get("retry-after")}`);
const sctl = await signup(1, SIP, "msign3");
check(sctl.status === 201, `the same address on edge 1: ${sctl.status}`);
// The front sets the request's `cf.asn` from `x-bed-asn`, as Cloudflare sets it from the client's network.
const asn = 64512;
await fill(`rate:signup-asn:${asn}`, "core", 3600, 100);
const sasn = await signup(0, "198.51.100.5", "msign4", asn);
const sasn2 = await signup(0, "198.51.100.6", "msign5", asn + 1);
check(sasn2.status === 201, `an address in another autonomous system: ${sasn2.status}`);
check(sasn.status === 429, `another address in the same autonomous system (${asn}) past 100: ${sasn.status}`);

// ---- 4. repository creation and forks ----
await fill(`rate:creates:${OLD}`, "core", 3600, 49);
const c1 = await http(0, "POST", "/api/v3/user/repos", { pat: pats[OLD], body: { name: "c1" } });
const c2 = await http(0, "POST", "/api/v3/user/repos", { pat: pats[OLD], body: { name: "c2" } });
const fk = await http(0, "POST", "/api/v3/repos/mold/pub/forks", { pat: pats[OLD], body: { name: "fk0" } });
check(c1.status === 201 && c2.status === 429 && fk.status === 429,
  `creations into mold at 49 of 50: ${c1.status}, ${c2.status}; a fork ${fk.status}`);
const [cc, fc] = [await http(1, "POST", "/api/v3/user/repos", { pat: pats[OLD], body: { name: "c3" } }),
  await http(1, "POST", "/api/v3/repos/mold/pub/forks", { pat: pats[OLD], body: { name: "fk1" } })];
check(cc.status === 201 && fc.status === 202, `on edge 1: a create ${cc.status}, a fork ${fc.status}`);

// ---- 5. a new account's content limits ----
const label = (edge, a, owner, repo, n) => http(edge, "POST", `/api/v3/repos/${owner}/${repo}/labels`,
  { pat: pats[a], body: { name: `l${edge}-${n}-${Date.now() % 100000}`, color: "ffffff" } });
await fill(`rate:user:${NEW}`, "content_minute", 60, 19);
await fill(`rate:user:${OLD}`, "content_minute", 60, 19);
const n = [await label(0, NEW, "mnew", "r", 1), await label(0, NEW, "mnew", "r", 2)];
const o = [await label(0, OLD, "mold", "pub", 1), await label(0, OLD, "mold", "pub", 2)];
check(n[0].status === 201 && n[1].status === 429, `mnew (a day old at most) at 19 of 20 a minute: ${n.map((x) => x.status).join(", ")}`);
check(o.every((x) => x.status === 201), `mold (two days old) at the same count: ${o.map((x) => x.status).join(", ")}`);
const nctl = await label(1, NEW, "mnew", "r", 3);
check(nctl.status === 201, `mnew's label on edge 1: ${nctl.status}`);

console.log(bad ? `${bad} failed` : "every check passed");
process.exit(bad ? 1 : 0);
