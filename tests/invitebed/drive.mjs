// invitebed's requests (`run.sh`): M7-WP9's org invitation by email through the edge's own wasm. Seeds, as the
// operator through `/_bed/identity`: org `iorg`, its owner `iowner` (Admin), and users `ijo` and `iother`, each with a
// PAT. Then checks, in order:
//   1. a non-admin's invite is answered as for an org it cannot see (404); a bad address is 422 `invalid`;
//   2. the owner invites jo@invite.test: 201 with the address, `login: null`, role `direct_member`; the same address
//      again is 422 `already_invited`; the invitation mail goes to the address through the `EMAIL` binding (the dev
//      log's send_email line: To and Subject), its HTML part filled with the org, the inviter and the link;
//   3. the list shows the invitation with `email: null` (the fold keeps only the digest);
//   4. before `ijo` verifies the address, `GET /user/memberships/orgs/iorg` is 404 and the accept is 404;
//   5. `ijo` verifies it through the real `/_t/ui/login/verify` (a code seeded as the edge's `Issue` would), and then
//      sees a pending membership; `iother`, who never verified it, still sees 404 and cannot accept;
//   6. `ijo` accepts (`PATCH {state: "active"}`): active, a member to the owner, the invitation gone from the list;
//   7. a second invitation is cancelled by the owner (`DELETE`, 204) and is gone; a cancelled id again is 404;
//   8. a signup through `/_t/ui/signup` answers 201, its `Identity` and `Authz` created at once (F215), and the new
//      account is refused sign-in until its address is verified;
//   9. `ijo`'s password sign-in from a new browser mails the sign-in notice to the verified address and sets the
//      device cookie; the same browser again sends none.
// No token or code is printed.
//   node tests/invitebed/drive.mjs <front url> <bed dir>
import { createHash, pbkdf2Sync, randomBytes } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";

const [F, B] = process.argv.slice(2);
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const ORG = 7400001, OWNER = 7400002, JO = 7400003, OTHER = 7400004;
const LOGINS = { [ORG]: "iorg", [OWNER]: "iowner", [JO]: "ijo", [OTHER]: "iother" };
const ADDRESS = "jo@invite.test";

const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shard = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shard("graftyard/names/account/", be64(id));
const loginShard = (l) => shard("graftyard/names/login/", Buffer.from(l.toLowerCase()));
const emailDigest = (a) => createHash("sha256").update("graftyard/names/email/").update(a).digest();
const emailShard = (a) => emailDigest(a).readUInt32BE(0) % 1024;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

let bad = 0;
const check = (ok, line) => { console.log(`${ok ? "ok  " : "FAIL"} ${line}`); if (!ok) bad++; };

async function mk(chain) {
  const r = await fetch(`${F}/mk?chain=${chain}&record=${encodeURIComponent(JSON.stringify(TRI))}`);
  const v = await r.json();
  if (v.role !== "leader") throw new Error(`mk ${chain}: ${JSON.stringify(v)}`);
}
async function commit(chain, op, ...allowed) {
  const r = await fetch(`${F}/_bed/identity`, { method: "POST", headers: { "x-bed-token": "cw-bed" },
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

// ---- seed ----
const pats = {};
await mk("ids");
await mk(`names:${accountShard(1)}`);
await commit(`names:${accountShard(1)}`, { InitPlacement: { owner: 1, record: TRI } }, "RecordExists");
await commit("authz:1", { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
for (const a of [ORG, OWNER, JO, OTHER]) {
  const login = LOGINS[a], kind = a === ORG ? "Org" : "User";
  for (const c of new Set([`names:${accountShard(a)}`, `names:${loginShard(login)}`])) await mk(c);
  await commit(`names:${accountShard(a)}`, { PutAccount: { id: a, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(a)}`, { InitPlacement: { owner: a, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: a } });
  await commit(`names:${accountShard(a)}`, { SetAccountLogin: { account: a, login } });
  await commit(`authz:${a}`, { Open: { kind, enterprise: null } });
  if (kind === "User") {
    await commit(`identity:${a}`, { Create: { login, kind, created: Date.now() } }, "AlreadyCreated");
    const t = token();
    await mk(`tokens:${t.shard}`).catch(() => {});
    await commit(`tokens:${t.shard}`, { Store: { hash: t.hash, kind: "Pat", account: a, scopes: 1, expires: null } });
    pats[a] = t.text;
  }
}
await commit(`authz:${ORG}`, { SetMember: { user: OWNER, role: "Admin" } });
await mk(`names:${emailShard(ADDRESS)}`).catch(() => {});

// ---- HTTP helpers ----
async function http(method, path, { body, pat, cookie } = {}) {
  const headers = { "user-agent": "invitebed", accept: "application/json", "x-cw-host": "1" };
  if (pat) headers.authorization = `token ${pat}`;
  if (cookie) headers.cookie = cookie;
  if (body !== undefined) headers["content-type"] = "application/json";
  const r = await fetch(`${F}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, cookies: r.headers.getSetCookie() };
}
const code = (r) => r.json?.errors?.[0]?.code;
const invite = (pat, body) => http("POST", "/api/v3/orgs/iorg/invitations", { pat, body });
const list = () => http("GET", "/api/v3/orgs/iorg/invitations", { pat: pats[OWNER] });
const mine = (a) => http("GET", "/api/v3/user/memberships/orgs/iorg", { pat: pats[a] });
const accept = (a) => http("PATCH", "/api/v3/user/memberships/orgs/iorg", { pat: pats[a], body: { state: "active" } });

// ---- 1. who may invite ----
const stranger = await invite(pats[JO], { email: "x@invite.test" });
check(stranger.status === 404, `a non-admin's invite: ${stranger.status}`);
const garbled = await invite(pats[OWNER], { email: "not an address" });
check(garbled.status === 422 && code(garbled) === "invalid", `a bad address: ${garbled.status} ${code(garbled)}`);

// ---- 2. the invitation and its mail ----
const sent = await invite(pats[OWNER], { email: ADDRESS, role: "direct_member" });
const id = sent.json?.id;
check(sent.status === 201 && sent.json?.email === ADDRESS && sent.json?.login === null && sent.json?.role === "direct_member"
  && sent.json?.inviter?.login === "iowner", `invited ${ADDRESS}: ${sent.status}, email ${sent.json?.email}, inviter ${sent.json?.inviter?.login}`);
const twice = await invite(pats[OWNER], { email: ADDRESS.toUpperCase() });
check(twice.status === 422 && code(twice) === "already_invited", `the same address again: ${twice.status} ${code(twice)}`);
let mail = "";
for (let i = 0; i < 20 && !mail; i++) {
  const log = readFileSync(`${B}/dev.log`, "utf8");
  const at = log.lastIndexOf(`To: ${ADDRESS}`);
  if (at >= 0) mail = log.slice(Math.max(0, log.lastIndexOf("send_email binding called", at)), at + 400);
  else await sleep(250);
}
const subject = /Subject: (.*)/.exec(mail)?.[1]?.trim();
const htmlPath = /HTML: (\S+)/.exec(mail)?.[1];
const html = htmlPath ? readFileSync(htmlPath, "utf8") : "";
check(subject === "iowner invited you to join iorg", `the invitation mail to ${ADDRESS}: "${subject}"`);
check(html.includes("https://cw.example/orgs/iorg/invitation") && html.includes("iowner") && !/\{\{\w+\}\}/.test(html),
  `its HTML names the inviter and the accept link, no placeholder left (${html.length} bytes)`);
// Kept past the bed's stop (wrangler removes its temp files), for a screenshot of the mail as sent.
if (html) writeFileSync(`${B}/invitation-sent.html`, html);

// ---- 3. the list ----
const l1 = await list();
const row = l1.json?.find?.((r) => r.id === id);
check(l1.status === 200 && row && row.email === null && row.login === null, `listed by id with email null: ${l1.status}`);

// ---- 4. before the address is verified ----
const early = await mine(JO);
const earlyAccept = await accept(JO);
check(early.status === 404 && earlyAccept.status === 404, `unverified: membership ${early.status}, accept ${earlyAccept.status}`);

// ---- 5. verify through the edge's own route ----
await commit(`identity:${JO}`, { Email: { Add: ADDRESS } });
const secret = Array.from(randomBytes(30), (b) => A62[b % 62]).join("");
const hash = [...createHash("sha256").update("graftyard/code/").update(secret).digest()];
await commit(`identity:${JO}`, { Email: { Issue: { hash, code: { code: { Verify: ADDRESS }, expires: Date.now() + 600000 } } } });
const verified = await http("POST", "/_t/ui/login/verify", { body: { account: JO, code: secret } });
check(verified.status === 200 && verified.json?.email === ADDRESS, `ijo verifies ${ADDRESS}: ${verified.status}`);
const pending = await mine(JO);
check(pending.status === 200 && pending.json?.state === "pending" && pending.json?.role === "member",
  `ijo's membership: ${pending.status} ${pending.json?.state} ${pending.json?.role}`);
const otherSees = await mine(OTHER);
const otherAccept = await accept(OTHER);
check(otherSees.status === 404 && otherAccept.status === 404, `iother: membership ${otherSees.status}, accept ${otherAccept.status}`);

// ---- 6. accept ----
const joined = await accept(JO);
check(joined.status === 200 && joined.json?.state === "active", `ijo accepts: ${joined.status} ${joined.json?.state}`);
const seen = await http("GET", "/api/v3/orgs/iorg/memberships/ijo", { pat: pats[OWNER] });
check(seen.status === 200 && seen.json?.state === "active" && seen.json?.role === "member", `the owner sees ijo: ${seen.status} ${seen.json?.role}`);
const l2 = await list();
check(l2.status === 200 && !l2.json?.some?.((r) => r.id === id), `the accepted invitation left the list (${l2.json?.length})`);

// ---- 7. cancel ----
const second = await invite(pats[OWNER], { email: "sam@invite.test", role: "admin" });
check(second.status === 201 && second.json?.role === "admin", `a second invitation, as owner: ${second.status} ${second.json?.role}`);
const cancel = await http("DELETE", `/api/v3/orgs/iorg/invitations/${second.json?.id}`, { pat: pats[OWNER] });
const l3 = await list();
const again = await http("DELETE", `/api/v3/orgs/iorg/invitations/${second.json?.id}`, { pat: pats[OWNER] });
check(cancel.status === 204 && !l3.json?.some?.((r) => r.id === second.json?.id) && again.status === 404,
  `cancelled: ${cancel.status}, then listed ${l3.json?.length}, again ${again.status}`);

// ---- 8. a signup (F215: `Identity` and `Authz` created at once) ----
const t0 = Date.now();
const su = await http("POST", "/_t/ui/signup", { body: { login: "inew", email: "new@invite.test", password: "a long passphrase" } });
const suMs = Date.now() - t0;
const early2 = await http("POST", "/_t/ui/login/session", { body: { login: "inew", password: "a long passphrase" } });
check(su.status === 201 && su.json?.login === "inew" && early2.status === 403,
  `signup: ${su.status} in ${suMs} ms; sign-in before verify ${early2.status} (the account's Identity holds its address)`);

// ---- 9. the sign-in notice on a password sign-in ----
const salt = randomBytes(16);
const b64 = (b) => Buffer.from(b).toString("base64").replace(/=+$/, "");
const pw = "jo's long passphrase";
await commit(`identity:${JO}`, { SetPassword: { hash: `$pbkdf2-sha256$100000$${b64(salt)}$${b64(pbkdf2Sync(pw, salt, 100000, 32, "sha256"))}` } });
const mailsTo = (to) => readFileSync(`${B}/dev.log`, "utf8").split(`To: ${to}`).length - 1;
const before = mailsTo(ADDRESS);
const fresh = await http("POST", "/_t/ui/login/session", { body: { login: "ijo", password: pw } });
const device = fresh.cookies.find((c) => c.startsWith("__Host-gy_device="))?.split(";")[0];
let notice = "";
for (let i = 0; i < 20 && !notice; i++) {
  const log = readFileSync(`${B}/dev.log`, "utf8");
  const at = log.lastIndexOf(`To: ${ADDRESS}`);
  if (mailsTo(ADDRESS) > before) notice = /Subject: (.*)/.exec(log.slice(log.lastIndexOf("send_email binding called", at), at + 400))?.[1]?.trim() ?? "";
  else await sleep(250);
}
check(fresh.status === 200 && device && notice === "A new sign-in to ijo",
  `a password sign-in from a new browser: ${fresh.status}, device cookie ${Boolean(device)}, notice "${notice}"`);
const known = await http("POST", "/_t/ui/login/session", { body: { login: "ijo", password: pw }, cookie: device });
await sleep(2000);
check(known.status === 200 && !known.cookies.some((c) => c.startsWith("__Host-gy_device=")) && mailsTo(ADDRESS) === before + 1,
  `the same browser again: ${known.status}, no new notice (${mailsTo(ADDRESS) - before} in all)`);

console.log(`${bad} unexpected answers`);
process.exit(bad ? 1 : 0);
