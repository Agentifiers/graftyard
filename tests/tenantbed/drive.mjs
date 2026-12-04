// tenantbed's requests (`run.sh`): managed mode's per-tenant App keys through the edge's and the controller's own wasm.
// Seeds, as the operator through `/_bed/identity`, on top of coldwrite's seed: the cell's `graftyard-agent` and
// `graftyard-workspace` Apps, owned by the install account with one cell key each (made here) and `GraftyardRun`
// `AgentApp` rows; a third App, `octo-ci`, not an agent App; orgs `ta`, `tb` and `tc`, each with `graftyard-workspace`
// installed, and `ta` with `octo-ci` too. Then `graftyard agents tenant` for `ta` and `tb` asks the controller for each
// org's keys, which its `OrgSlots` draws, and its `SetTenantAppKey` requests are committed. `tc` gets no tenant key.
// The tenants' JWTs come from the controller's own `OrgSlots` (`/_controller/tenant-jwt/{org}`, test-faults), as a
// `TaskBox` gets them. Checks, on edge 0 (`MANAGED=on`):
//   1. each tenant's JWT mints for its own installation (201) and is 401 on the other tenant's;
//   2. the cell's own key is 401 on every tenant, `tc` (no tenant key) included;
//   3. `GET /orgs/{org}/installation` answers the tenant's own JWT and is 401 to the other's;
//   4. `octo-ci`, not an agent App, mints with its record's key as before;
// on edge 1 (no `MANAGED`), the control: the cell's key mints for `ta` as on main, and `ta`'s tenant key does not;
// and from the controller: a second `agents tenant` answers the same keys (a drawn key is never replaced), a request
// without its token gets no key, and a JWT for an org with no drawn key is 404; F245's wipe of tb's `OrgSlots`
// storage (test-faults, with the token only) leaves tb with no key until `agents tenant` draws new ones. No key or
// token is printed.
//   GRAFTYARD_BIN=<graftyard> node tests/tenantbed/drive.mjs <front url> <bed dir>
import { createHash, createSign, generateKeyPairSync } from "node:crypto";
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";

const [F, B] = process.argv.slice(2);
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const INSTALL = 1;
const ORGS = { ta: 7700001, tb: 7700002, tc: 7700003 };
const INST = { ta: 7790001, tb: 7790002, tc: 7790003, ci: 7790011 };
const STATUS = "tb-status";

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const names = {
  account: (id) => `names:${shard("graftyard/names/account/", be64(id))}`,
  login: (l) => `names:${shard("graftyard/names/login/", Buffer.from(l.toLowerCase()))}`,
  slug: (s) => `names:${shard("graftyard/names/app-slug/", Buffer.from(s))}`,
  app: (id) => `names:${shard("graftyard/names/app/", be64(id))}`,
  installation: (id) => `names:${shard("graftyard/names/installation/", be64(id))}`,
};

let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };

const made = new Set();
async function mk(chain) {
  if (made.has(chain)) return;
  const r = await fetch(`${F}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(TRI))}`);
  const v = await r.json();
  if (v.role !== "leader") throw new Error(`mk ${chain}: ${JSON.stringify(v)}`);
  made.add(chain);
}
async function commit(chain, op, ...allowed) {
  if (chain.startsWith("names:")) await mk(chain);
  const r = await fetch(`${F}/_bed/identity`, { method: "POST", headers: { "x-bed-token": "cw-bed", "x-cw-edge": "1" },
    body: JSON.stringify({ chain, cmd: { cred: OP, op } }) });
  const v = await r.json();
  if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 300)}`);
  }
  return v.outcome;
}

const b64 = (x) => Buffer.from(x).toString("base64url");
function jwt(app, privateKey) {
  const now = Math.floor(Date.now() / 1000);
  const h = b64(JSON.stringify({ alg: "RS256", typ: "JWT" })), p = b64(JSON.stringify({ iat: now - 30, exp: now + 540, iss: app }));
  return `${h}.${p}.${b64(createSign("RSA-SHA256").update(`${h}.${p}`).sign(privateKey))}`;
}

// ---- the cell's Apps, as `graftyard agents init` registers them ----
const PERMS = { contents: "Write", metadata: "Read" };
const apps = {};
for (const slug of ["graftyard-agent", "graftyard-workspace", "octo-ci"]) {
  const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
  const out = await commit(names.slug(slug), { ClaimSlug: { slug, owner: INSTALL } });
  const id = out?.ok?.out?.App;
  if (!id) throw new Error(`ClaimSlug ${slug}: ${JSON.stringify(out)}`);
  const der = publicKey.export({ type: "spki", format: "der" });
  const record = { id, slug, name: slug, client: `Iv1.${id.toString(16).padStart(16, "0")}`,
    keys: [{ id: 1, public: [...der], created: Date.now() }], permissions: PERMS, events: [], webhook: null,
    webhook_secret: null, client_secrets: [], callbacks: [], public: true };
  await commit(`authz:${INSTALL}`, { PutApp: { record } });
  await commit(names.app(id), { RegisterApp: { app: id, owner: INSTALL } });
  if (slug !== "octo-ci") await commit(`authz:${INSTALL}`, { PutAgentApp: { app: id, kind: "GraftyardRun", confine: null } });
  apps[slug] = { id, privateKey };
}
const WS = apps["graftyard-workspace"].id;

// ---- the tenants ----
for (const [login, id] of Object.entries(ORGS)) {
  await commit(names.account(id), { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
  await commit(names.account(id), { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
  await commit(names.login(login), { ClaimLogin: { login, kind: "Org", account: id } });
  await commit(names.account(id), { SetAccountLogin: { account: id, login } });
  await commit(`authz:${id}`, { Open: { kind: "Org", enterprise: null } });
  await commit(names.installation(INST[login]), { RegisterInstallation: { id: INST[login], app: WS, owner: id } });
  await commit(`authz:${id}`, { Install: { id: INST[login], row: { app: WS, repos: "All", permissions: PERMS }, app_owner: INSTALL } });
}
const CI = apps["octo-ci"].id;
await commit(names.installation(INST.ci), { RegisterInstallation: { id: INST.ci, app: CI, owner: ORGS.ta } });
await commit(`authz:${ORGS.ta}`, { Install: { id: INST.ci, row: { app: CI, repos: "All", permissions: PERMS }, app_owner: INSTALL } });

// ---- `graftyard agents tenant` for ta and tb, and the operator's commits ----
const tokenFile = `${B}/status.token`;
writeFileSync(tokenFile, STATUS, { mode: 0o600 });
const tenant = (org) => execFileSync(process.env.GRAFTYARD_BIN, ["agents", "tenant", "--controller", F, "--token-file", tokenFile,
  "--org", org, "--owner-ids", String(ORGS[org]), "--app-ids", `${apps["graftyard-agent"].id},${WS}`, "--out", B], { encoding: "utf8" });
const keysOf = (org) => JSON.parse(readFileSync(`${B}/agents-tenant-${org}.request.json`, "utf8"));
for (const org of ["ta", "tb"]) {
  console.log(tenant(org).trim());
  for (const r of keysOf(org)) await commit(r.chain, r.cmd.op);
}
const first = JSON.stringify(keysOf("ta").map((r) => r.cmd.op.SetTenantAppKey.key.public));
tenant("ta");
check(JSON.stringify(keysOf("ta").map((r) => r.cmd.op.SetTenantAppKey.key.public)) === first,
  "a second agents tenant for ta answers the keys its OrgSlots drew the first time");

// ---- the tenants' JWTs, from their `OrgSlots` ----
async function tenantJwt(org, token = STATUS) {
  const r = await fetch(`${F}/_controller/tenant-jwt/${org}`, { method: "POST", headers: { "x-controller-token": token },
    body: JSON.stringify({ app: "WORKSPACE", id: WS }) });
  const v = await r.json().catch(() => ({}));
  return { status: r.status, jwt: v.jwt };
}
const ja = (await tenantJwt("ta")).jwt, jb = (await tenantJwt("tb")).jwt;
check(!!ja && !!jb, "the controller's OrgSlots signed a JWT for ta and for tb");
const jc = jwt(WS, apps["graftyard-workspace"].privateKey);

async function call(edge, method, path, bearer) {
  const r = await fetch(`${F}${path}`, { method, headers: { authorization: `Bearer ${bearer}`, accept: "application/vnd.github+json",
    "content-type": "application/json", "user-agent": "tenantbed", "x-cw-edge": String(edge) }, body: method === "POST" ? "{}" : undefined });
  const v = await r.json().catch(() => ({}));
  return { status: r.status, v };
}
const mint = (edge, inst, bearer) => call(edge, "POST", `/api/v3/app/installations/${inst}/access_tokens`, bearer);

// 1. Each tenant's key mints for its own installation only.
for (const [who, j, own, other] of [["ta", ja, INST.ta, INST.tb], ["tb", jb, INST.tb, INST.ta]]) {
  const a = await mint(0, own, j), b = await mint(0, other, j);
  check(a.status === 201 && a.v.token?.startsWith("ghs_bed_"), `managed: ${who}'s key on its own installation: ${a.status}`);
  check(b.status === 401, `managed: ${who}'s key on the other tenant's installation: ${b.status} ${b.v.message ?? ""}`);
}
// 2. The cell's key reaches no tenant, the one with no tenant key included.
for (const org of ["ta", "tb", "tc"]) {
  const r = await mint(0, INST[org], jc);
  check(r.status === 401, `managed: the cell's own key on ${org}'s installation: ${r.status}`);
}
// 3. The installation lookups the controller makes take the tenant's key.
for (const [org, j, want] of [["ta", ja, 200], ["ta", jb, 401], ["tb", jb, 200], ["ta", jc, 401]]) {
  const r = await call(0, "GET", `/api/v3/orgs/${org}/installation`, j);
  check(r.status === want && (want !== 200 || r.v.id === INST[org]), `managed: GET /orgs/${org}/installation: ${r.status}, want ${want}`);
}
// 4. An App that is not an agent App mints as before.
const ci = await mint(0, INST.ci, jwt(CI, apps["octo-ci"].privateKey));
check(ci.status === 201, `managed: octo-ci with its record's key: ${ci.status}`);
// The control: without MANAGED the record's keys, as on main.
const c1 = await mint(1, INST.ta, jc), c2 = await mint(1, INST.ta, ja);
check(c1.status === 201, `not managed: the cell's key on ta: ${c1.status}`);
check(c2.status === 401, `not managed: ta's tenant key is not the record's: ${c2.status}`);
// The controller's own refusals.
const noTok = await fetch(`${F}/_controller/tenant/ta`, { method: "POST", body: "{}" });
const noTokBody = await noTok.text();
check(noTok.status !== 200 && !noTokBody.includes('"agent"'), `the tenant route without the token: ${noTok.status}, no key`);
const none = await tenantJwt("tc");
check(none.status === 404 && !none.jwt, `a JWT for tc, whose keys were never drawn: ${none.status}`);
// F245's wipe (test-faults): tb's `OrgSlots` storage lost. Its JWT is 404 until `agents tenant` draws new keys, which
// differ from the lost ones; without the token the wipe does nothing.
const noWipe = await fetch(`${F}/_controller/tenant-wipe/tb`, { method: "POST", body: "{}" });
check(noWipe.status !== 200 && (await tenantJwt("tb")).status === 200, `the wipe without the token: ${noWipe.status}, tb keeps its keys`);
const lostKeys = JSON.stringify(keysOf("tb").map((r) => r.cmd.op.SetTenantAppKey.key.public));
const wiped = await fetch(`${F}/_controller/tenant-wipe/tb`, { method: "POST", headers: { "x-controller-token": STATUS }, body: "{}" });
const afterWipe = await tenantJwt("tb");
check(wiped.status === 200 && afterWipe.status === 404, `tb's OrgSlots wiped (${wiped.status}): its JWT ${afterWipe.status}`);
tenant("tb");
check(JSON.stringify(keysOf("tb").map((r) => r.cmd.op.SetTenantAppKey.key.public)) !== lostKeys && (await tenantJwt("tb")).status === 200,
  "agents tenant after the wipe draws new keys for tb");

console.log(`${bad} failed`);
process.exit(bad ? 1 : 0);
