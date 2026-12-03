// signinbed's requests (`run.sh`): M7-WP10 through the edge's own wasm, as the web pages, gh, and git clients send them.
// Seeds, as the operator through `/_bed/identity`: org `sorg`, its owner `sowner` (Admin), member `smember`, outside
// collaborator `scollab`, each user with a password and a PAT. Then checks, in order:
//   1. the owner cannot require two factors without one (GHES), and a password signs in an account with no factor;
//   2. a TOTP factor is added under the session and the first one answers 16 recovery codes;
//   3. a password then owes a second step: no session, a wrong code counts, a recovery code and a TOTP code each sign
//      in once and a replay of either is refused; the sessions list marks the current one, revokes another (its
//      cookie then signs nothing in) but not the one in use; `GET /orgs/sorg` shows the policy to members only;
//   4. members and collaborators read the private repository; the owner turns the requirement on; the collaborator
//      without a factor is removed (GHES), the member stays a member but is refused the repository (404), the owner
//      still reads it;
//   5. the sole owner cannot remove their last factor while the requirement is on;
//   6. the member adds a factor and reads again; promoted to admin (F221's hold), then made the only admin, the
//      member cannot remove their last factor either;
//   7. the device page approves gh's code under a session only (a PAT is refused), gh gets a token, a denied code
//      stays pending; the consent page refuses a foreign redirect, sends Authorize and Cancel to the app's redirect,
//      and the code it gives exchanges for a token once; a browser GET of `/login/oauth/authorize` is the web app's.
// No token, cookie or code is printed.
//   node tests/signinbed/drive.mjs <front url> <bed dir>
import { createHash, createHmac, pbkdf2Sync, randomBytes } from "node:crypto";

const [F] = process.argv.slice(2);
const OP = { account: null, key: null };
const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
const GH = "178c6fc778ccc68e1d6a";
const PASSWORD = "correct horse battery";
const ORG = 7300001, OWNER = 7300002, MEMBER = 7300003, COLLAB = 7300004;
const LOGINS = { [ORG]: "sorg", [OWNER]: "sowner", [MEMBER]: "smember", [COLLAB]: "scollab" };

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
  const r = await fetch(`${F}/_bed/identity`, { method: "POST", headers: { "x-bed-token": "cw-bed" },
    body: JSON.stringify({ chain, cmd: { cred: OP, op } }) });
  const v = await r.json();
  if (!v.outcome?.ok && !allowed.some((a) => JSON.stringify(v.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${JSON.stringify(v).slice(0, 300)}`);
  }
  return v.outcome;
}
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
const b64 = (b) => Buffer.from(b).toString("base64").replace(/=+$/, "");
function passwordHash(p) {
  const salt = randomBytes(16);
  return `$pbkdf2-sha256$100000$${b64(salt)}$${b64(pbkdf2Sync(p, salt, 100000, 32, "sha256"))}`;
}

// ---- seed ----
const pats = {};
const repoShard = (id) => shard("graftyard/names/repo/", be64(id));
await mk("ids");
await mk(`names:${accountShard(1)}`);
await commit(`names:${accountShard(1)}`, { InitPlacement: { owner: 1, record: TRI } }, "RecordExists");
await commit("authz:1", { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
for (const a of [ORG, OWNER, MEMBER, COLLAB]) {
  const login = LOGINS[a], kind = a === ORG ? "Org" : "User";
  for (const c of new Set([`names:${accountShard(a)}`, `names:${loginShard(login)}`])) await mk(c);
  await commit(`names:${accountShard(a)}`, { PutAccount: { id: a, suspended: false, sessions_not_before: 0 } });
  await commit(`names:${accountShard(a)}`, { InitPlacement: { owner: a, record: TRI } }, "RecordExists");
  await commit(`names:${loginShard(login)}`, { ClaimLogin: { login, kind, account: a } });
  await commit(`names:${accountShard(a)}`, { SetAccountLogin: { account: a, login } });
  await commit(`authz:${a}`, { Open: { kind, enterprise: null } });
  if (kind === "User") {
    await commit(`identity:${a}`, { Create: { login, kind, created: Date.now() } }, "AlreadyCreated");
    await commit(`identity:${a}`, { SetPassword: { hash: passwordHash(PASSWORD) } });
    const t = token();
    await mk(`tokens:${t.shard}`).catch(() => {});
    await commit(`tokens:${t.shard}`, { Store: { hash: t.hash, kind: "Pat", account: a, scopes: 1, expires: null } });
    pats[a] = t.text;
  }
}
await commit(`authz:${ORG}`, { SetMember: { user: OWNER, role: "Admin" } });
await commit(`authz:${ORG}`, { SetMember: { user: MEMBER, role: "Member" } });
// The private repository, as coldwrite's seed makes one: no settings row is private.
const repoId = (await commit(`authz:${ORG}`, { CreateRepo: { name: "priv" } }))?.ok?.out?.Repo?.repo;
await mk(`names:${repoShard(repoId)}`);
await commit(`names:${repoShard(repoId)}`, { RepoOwner: { repo: repoId, owner: ORG } });
// The org has no base permission, so the member reads `priv` through a grant, as a team's would give.
await commit(`authz:${ORG}`, { SetGrant: { repo: repoId, user: MEMBER, permission: "Read" } });

// ---- HTTP helpers ----
async function http(method, path, { body, pat, cookie, accept, form } = {}) {
  const headers = { "user-agent": "signinbed", accept: accept ?? "application/json" };
  if (pat) headers.authorization = `token ${pat}`;
  if (cookie) Object.assign(headers, { cookie, "x-graftyard-web": "1" });
  if (body !== undefined) headers["content-type"] = form ? "application/x-www-form-urlencoded" : "application/json";
  // On the install's host name, as a client names it (bf77bed's front does the same).
  headers["x-cw-host"] = "1";
  const r = await fetch(`${F}${path}`, { method, headers, redirect: "manual",
    body: body === undefined ? undefined : form ? new URLSearchParams(body).toString() : JSON.stringify(body) });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text, cookies: r.headers.getSetCookie?.() ?? [] };
}
const ui = (m, p, o) => http(m, `/_t/ui/${p}`, o);
const sessionOf = (r) => r.cookies.map((c) => c.split(";")[0]).find((c) => c.startsWith("__Host-gy_session="));
async function signIn(a) {
  const r = await ui("POST", "login/session", { body: { login: LOGINS[a], password: PASSWORD } });
  return { r, cookie: sessionOf(r) };
}
const unbase32 = (s) => {
  const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = "";
  for (const c of s.replace(/=+$/, "")) bits += A.indexOf(c).toString(2).padStart(5, "0");
  return Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
};
function totp(secret, offset = 0) {
  const step = Math.floor(Date.now() / 30000) + offset;
  const mac = createHmac("sha1", unbase32(secret)).update(be64(step)).digest();
  const o = mac[19] & 15;
  return String((mac.readUInt32BE(o) & 0x7fffffff) % 1000000).padStart(6, "0");
}
async function addTotp(cookie, proof) {
  const s = await ui("POST", "settings/security/two-factor/setup", { cookie });
  const r = await ui("POST", "settings/security/two-factor", { cookie, body: { secret: s.json?.secret, code: totp(s.json?.secret), ...(proof && { proof }) } });
  return { secret: s.json?.secret, r };
}
const repo = (pat) => http("GET", "/api/v3/repos/sorg/priv", { pat });

// ---- 1. no factor yet ----
const owner = await signIn(OWNER);
check(owner.r.status === 200 && owner.r.json?.two_factor === false && owner.cookie, `password sign-in with no factor: ${owner.r.status}, session ${Boolean(owner.cookie)}`);
const early = await ui("PUT", "orgs/sorg/two-factor", { cookie: owner.cookie, body: { required: true } });
check(early.status === 422, `requiring 2FA without one of your own: ${early.status} ${early.json?.message ?? ""}`);
const patSettings = await ui("GET", "settings/security", { pat: pats[OWNER] });
check(patSettings.status === 403, `security settings with a PAT, no session: ${patSettings.status}`);

// The collaborator's accepted invitation.
const inv = await http("PUT", "/api/v3/repos/sorg/priv/collaborators/scollab", { pat: pats[OWNER], body: { permission: "push" } });
const invs = await http("GET", "/api/v3/user/repository_invitations?repo=sorg/priv", { pat: pats[COLLAB] });
const invId = invs.json?.[0]?.id;
const acc = await http("PATCH", `/api/v3/user/repository_invitations/${invId}?repo=sorg/priv`, { pat: pats[COLLAB] });
check([201, 204].includes(inv.status) && acc.status === 204, `scollab invited (${inv.status}) and accepted (${acc.status})`);

// ---- 2. a TOTP factor ----
const ownerTotp = await addTotp(owner.cookie);
const codes = ownerTotp.r.json?.recovery_codes ?? [];
check(ownerTotp.r.status === 200 && codes.length === 16 && ownerTotp.r.json?.security?.two_factor?.enabled,
  `first factor (TOTP) added: ${ownerTotp.r.status}, ${codes.length} recovery codes`);
const noProof = await addTotp(owner.cookie);
check(noProof.r.status === 422, `a second factor change without proof: ${noProof.r.status}`);

// ---- 3. the second step ----
const s1 = await signIn(OWNER);
check(s1.r.status === 200 && s1.r.json?.two_factor === true && s1.r.json?.attempt && !s1.cookie && s1.r.json?.methods?.totp,
  `password now owes a factor: two_factor ${s1.r.json?.two_factor}, session ${Boolean(s1.cookie)}`);
const step = (attempt, body) => ui("POST", "login/two-factor", { body: { login: "sowner", attempt, ...body } });
const wrong = await step(s1.r.json?.attempt, { code: "000000" });
check(wrong.status === 422 && !sessionOf(wrong), `wrong code: ${wrong.status}`);
const byRecovery = await step(s1.r.json?.attempt, { code: codes[0] });
check(byRecovery.status === 200 && sessionOf(byRecovery), `recovery code signs in: ${byRecovery.status}`);
const reused = await step(s1.r.json?.attempt, { code: codes[1] });
check(reused.status === 422, `the same attempt again: ${reused.status}`);
const s2 = await signIn(OWNER);
const replay = await step(s2.r.json?.attempt, { code: codes[0] });
check(replay.status === 422, `a spent recovery code: ${replay.status}`);
const byTotp = await step(s2.r.json?.attempt, { code: totp(ownerTotp.secret) });
const ownerCookie = sessionOf(byTotp);
check(byTotp.status === 200 && ownerCookie, `TOTP code signs in: ${byTotp.status}`);
const s3 = await signIn(OWNER);
const totpReplay = await step(s3.r.json?.attempt, { code: totp(ownerTotp.secret) });
check(totpReplay.status === 422, `the same TOTP step again: ${totpReplay.status}`);
const forged = await step("0".repeat(40), { code: codes[2] });
check(forged.status === 422, `an attempt the password never started: ${forged.status}`);

// ---- 3b. the sessions list and revoke ----
const sid = (cookie) => cookie?.split("=")[1]?.split(".")[1];
const list = await ui("GET", "settings/sessions", { cookie: ownerCookie });
const rows = Array.isArray(list.json) ? list.json : [];
const ids = rows.map((s) => s.id);
const current = rows.filter((s) => s.current).map((s) => s.id);
check(list.status === 200 && [owner.cookie, sessionOf(byRecovery), ownerCookie].every((c) => ids.includes(sid(c))) && current.join() === sid(ownerCookie),
  `sessions: ${list.status}, ${ids.length} listed, the current one marked ${current.length === 1}`);
const self = await ui("DELETE", `settings/sessions/${sid(ownerCookie)}`, { cookie: ownerCookie });
check(self.status === 422, `revoking the session in use: ${self.status}`);
const revoked = await ui("DELETE", `settings/sessions/${sid(sessionOf(byRecovery))}`, { cookie: ownerCookie });
const gone = await ui("GET", "settings/security", { cookie: sessionOf(byRecovery) });
const relist = await ui("GET", "settings/sessions", { cookie: ownerCookie });
check(revoked.status === 204 && gone.status === 401 && !(Array.isArray(relist.json) ? relist.json : [{ id: sid(sessionOf(byRecovery)) }]).some((s) => s.id === sid(sessionOf(byRecovery))),
  `another session revoked: ${revoked.status}, its cookie then ${gone.status}`);
const twice = await ui("DELETE", `settings/sessions/${sid(sessionOf(byRecovery))}`, { cookie: ownerCookie });
check(twice.status === 422, `the same session again: ${twice.status}`);

// ---- 3c. GET /orgs/{org} ----
const orgAs = (pat) => http("GET", "/api/v3/orgs/sorg", { pat });
const [asOwner, asCollab, aUser] = [await orgAs(pats[OWNER]), await orgAs(pats[COLLAB]), await http("GET", "/api/v3/orgs/sowner", { pat: pats[OWNER] })];
check(asOwner.status === 200 && asOwner.json?.login === "sorg" && asOwner.json?.id === ORG && asOwner.json?.two_factor_requirement_enabled === false,
  `GET /orgs/sorg as its owner: ${asOwner.status}, 2FA required ${asOwner.json?.two_factor_requirement_enabled}`);
check(asCollab.status === 200 && !("two_factor_requirement_enabled" in (asCollab.json ?? {})), `as an outsider: ${asCollab.status}, no policy fields`);
check(aUser.status === 404, `GET /orgs/{user}: ${aUser.status}`);

// ---- 4. the org requirement ----
const before = [await repo(pats[MEMBER]), await repo(pats[COLLAB])];
check(before.every((r) => r.status === 200), `before: member ${before[0].status}, collaborator ${before[1].status}`);
const mine = await ui("PUT", "orgs/sorg/two-factor", { cookie: (await signIn(MEMBER)).cookie, body: { required: true } });
check(mine.status === 403, `a member turning it on: ${mine.status}`);
const on = await ui("PUT", "orgs/sorg/two-factor", { cookie: ownerCookie, body: { required: true } });
const removed = (on.json?.removed_collaborators ?? []).map((x) => `${x.login}:${x.status}`);
check(on.status === 200 && on.json?.required === true && removed.join() === "scollab:204",
  `owner requires 2FA: ${on.status}, removed [${removed.join(", ")}]`);
const view = await ui("GET", "orgs/sorg/two-factor", { cookie: ownerCookie });
check(view.json?.required === true && view.json?.members_without?.includes("smember") && !view.json?.members_without?.includes("sowner"),
  `owner's view: required ${view.json?.required}, without [${view.json?.members_without}]`);
await sleep(11_000); // a REST read may decide on the owner's Authz up to READ_CACHE old (F220)
const orgOn = await orgAs(pats[OWNER]);
check(orgOn.json?.two_factor_requirement_enabled === true, `GET /orgs/sorg after: 2FA required ${orgOn.json?.two_factor_requirement_enabled}`);
const after = { member: await repo(pats[MEMBER]), collab: await repo(pats[COLLAB]), owner: await repo(pats[OWNER]) };
const stillMember = await http("GET", "/api/v3/orgs/sorg/memberships/smember", { pat: pats[OWNER] });
const collabs = await http("GET", "/api/v3/repos/sorg/priv/collaborators", { pat: pats[OWNER] });
check(after.member.status === 404 && stillMember.status === 200 && stillMember.json?.role === "member",
  `member without a factor: repo ${after.member.status}, still a member (${stillMember.status} ${stillMember.json?.role})`);
check(after.collab.status === 404 && collabs.status === 200 && !collabs.json?.some?.((u) => u.login === "scollab"),
  `collaborator removed: repo ${after.collab.status}, listed ${collabs.json?.some?.((u) => u.login === "scollab")}`);
check(after.owner.status === 200, `owner with a factor reads it: ${after.owner.status}`);

// ---- 5. the sole owner's last factor ----
const last = await ui("DELETE", "settings/security/two-factor", { cookie: ownerCookie, body: { proof: { code: codes[3] } } });
check(last.status === 422 && /only owner/.test(last.json?.message ?? ""), `sole owner removes the last factor: ${last.status}`);

// ---- 6. the member adds a factor; F221's hold ----
const m = await signIn(MEMBER);
const memberTotp = await addTotp(m.cookie);
const mcodes = memberTotp.r.json?.recovery_codes ?? [];
check(memberTotp.r.status === 200, `member adds a factor: ${memberTotp.r.status}`);
await sleep(11_000); // past READ_CACHE, so the edge's isolate reads the member's factor again
check((await repo(pats[MEMBER])).status === 200, "member with a factor reads the repository again");
const promote = await http("PUT", "/api/v3/orgs/sorg/memberships/smember", { pat: pats[OWNER], body: { role: "admin" } });
const demote = await http("PUT", "/api/v3/orgs/sorg/memberships/sowner", { pat: pats[OWNER], body: { role: "member" } });
check(promote.status === 200 && demote.status === 200, `smember promoted (${promote.status}), sowner made a member (${demote.status})`);
const lastM = await ui("DELETE", "settings/security/two-factor", { cookie: m.cookie, body: { proof: { code: mcodes[0] } } });
check(lastM.status === 422 && /only owner/.test(lastM.json?.message ?? ""), `admin promoted later removes the last factor: ${lastM.status}`);
const ownerFree = await ui("DELETE", "settings/security/two-factor", { cookie: ownerCookie, body: { proof: { code: codes[4] } } });
check(ownerFree.status === 200, `a former owner may remove theirs: ${ownerFree.status}`);

// ---- 7. the OAuth pages ----
const dev = await http("POST", "/login/device/code", { body: { client_id: GH, scope: "repo" }, form: true });
const uc = dev.json?.user_code, dc = dev.json?.device_code;
const exchange = (body) => http("POST", "/login/oauth/access_token", { body, form: true });
const look = await ui("POST", "login/device", { cookie: m.cookie, body: { user_code: uc.toLowerCase().replace("-", "") } });
check(look.status === 200 && look.json?.app?.name === "GitHub CLI", `device page finds the code: ${look.status} ${look.json?.app?.name}`);
const byPat = await ui("POST", "login/device/authorize", { pat: pats[MEMBER], body: { user_code: uc, decision: "authorize" } });
check(byPat.status === 403, `a PAT approving a device: ${byPat.status}`);
const pending = await exchange({ client_id: GH, device_code: dc, grant_type: "urn:ietf:params:oauth:grant-type:device_code" });
check(pending.json?.error === "authorization_pending", `before approval: ${pending.json?.error}`);
const ok = await ui("POST", "login/device/authorize", { cookie: m.cookie, body: { user_code: uc, decision: "authorize" } });
const tok = await exchange({ client_id: GH, device_code: dc, grant_type: "urn:ietf:params:oauth:grant-type:device_code" });
check(ok.json?.status === "authorized" && /^gho_/.test(tok.json?.access_token ?? ""), `approved: ${ok.json?.status}, token ${/^gho_/.test(tok.json?.access_token ?? "")}`);
const who = await http("GET", "/api/v3/user", { pat: tok.json?.access_token });
check(who.json?.login === "smember", `the device's token is smember's: ${who.json?.login}`);
const again = await ui("POST", "login/device/authorize", { cookie: m.cookie, body: { user_code: uc, decision: "authorize" } });
check(again.status === 422, `a used code again: ${again.status}`);
const dev2 = await http("POST", "/login/device/code", { body: { client_id: GH, scope: "repo" }, form: true });
const denied = await ui("POST", "login/device/authorize", { cookie: m.cookie, body: { user_code: dev2.json?.user_code, decision: "deny" } });
const after2 = await exchange({ client_id: GH, device_code: dev2.json?.device_code, grant_type: "urn:ietf:params:oauth:grant-type:device_code" });
check(denied.json?.status === "denied" && !after2.json?.access_token, `denied: ${denied.json?.status}, exchange ${after2.json?.error}`);

const q = new URLSearchParams({ client_id: GH, redirect_uri: "http://127.0.0.1:43117/callback", scope: "repo", state: "s1" });
const consent = await ui("GET", `oauth/authorize?${q}`, { cookie: m.cookie });
check(consent.status === 200 && consent.json?.app?.name === "GitHub CLI" && consent.json?.localhost === true,
  `consent: ${consent.status} ${consent.json?.app?.name}, localhost ${consent.json?.localhost}`);
const foreign = await ui("GET", `oauth/authorize?${new URLSearchParams({ client_id: GH, redirect_uri: "https://evil.example/cb" })}`, { cookie: m.cookie });
check(foreign.status === 422, `a foreign redirect_uri: ${foreign.status}`);
const unknown = await ui("GET", "oauth/authorize?client_id=nope", { cookie: m.cookie });
check(unknown.status === 404, `an unknown client: ${unknown.status}`);
const signedOut = await ui("GET", `oauth/authorize?${q}`);
check(signedOut.status === 401, `consent with no session: ${signedOut.status}`);
const body = Object.fromEntries(q);
const patAuth = await ui("POST", "oauth/authorize", { pat: pats[MEMBER], body: { ...body, decision: "authorize" } });
check(patAuth.status === 403, `a PAT authorizing an app: ${patAuth.status}`);
const cancel = await ui("POST", "oauth/authorize", { cookie: m.cookie, body: { ...body, decision: "deny" } });
const cu = new URL(cancel.json?.redirect_to ?? "http://x/");
check(cu.searchParams.get("error") === "access_denied" && cu.searchParams.get("state") === "s1" && !cu.searchParams.get("code"), `Cancel: ${cu.search}`);
const yes = await ui("POST", "oauth/authorize", { cookie: m.cookie, body: { ...body, decision: "authorize" } });
const yu = new URL(yes.json?.redirect_to ?? "http://x/");
const code = yu.searchParams.get("code");
check(yu.origin === "http://127.0.0.1:43117" && yu.pathname === "/callback" && code && yu.searchParams.get("state") === "s1",
  `Authorize redirects to the callback with a code and the state: ${yu.origin}${yu.pathname}`);
const web = await exchange({ client_id: GH, code });
const webAgain = await exchange({ client_id: GH, code });
check(/^gho_/.test(web.json?.access_token ?? "") && !webAgain.json?.access_token, `the code exchanges once: ${Boolean(web.json?.access_token)}, then ${webAgain.json?.error}`);
const page = await http("GET", `/login/oauth/authorize?${q}`, { pat: pats[MEMBER], accept: "text/html" });
check(page.status !== 302 && !page.json, `browser GET of /login/oauth/authorize is the web app's (no PAT redirect): ${page.status}`);
const old = await http("POST", "/login/oauth/device/approve", { pat: pats[MEMBER], body: { user_code: uc }, form: true });
check(old.status === 404, `the PAT stand-in /login/oauth/device/approve is gone: ${old.status}`);

console.log(`${bad} unexpected answers`);
process.exit(bad ? 1 : 0);
