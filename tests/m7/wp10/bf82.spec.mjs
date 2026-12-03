// BF-82 on a hosted test install (`tests/m7/results/m7-wp10-bf82.md`): a new person runs `gh auth login` in the web
// flow and the device flow, signing in on the web app's real pages in Chromium; then sign-in with an authenticator
// app (TOTP), a WebAuthn key (Chromium's CDP virtual authenticator, ES256, no attestation) and a recovery code, each
// replayed and refused; then the org requirement's four behaviours. gh is the real binary in its own GH_CONFIG_DIR.
// Env: BF82_EDGE (the edge URL), BF82_DIR (seed.mjs's out dir: seed.json, password, <login>.pat), BF82_SHOTS.
// No token, code or cookie is printed.
import { test, expect } from "@playwright/test";
import { spawn } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const EDGE = process.env.BF82_EDGE;
const DIR = process.env.BF82_DIR;
const SHOTS = process.env.BF82_SHOTS ?? "/tmp/bf82-shots";
mkdirSync(SHOTS, { recursive: true });
const HOST = new URL(EDGE).host;
const PASSWORD = readFileSync(`${DIR}/password`, "utf8").trim();
const pat = (l) => readFileSync(`${DIR}/${l}.pat`, "utf8").trim();
const log = [];
const note = (line) => { log.push(line); console.log(line); writeFileSync(`${SHOTS}/bf82.log`, log.join("\n") + "\n"); };
const shot = (page, name) => page.screenshot({ path: `${SHOTS}/${name}.png` });

// ---- helpers ----
const api = async (method, path, login, body) => {
  const r = await fetch(`${EDGE}${path}`, { method, headers: { authorization: `token ${pat(login)}`, "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined });
  const t = await r.text();
  let json = null; try { json = JSON.parse(t); } catch {}
  return { status: r.status, json };
};
const unbase32 = (s) => {
  const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = "";
  for (const c of s.replace(/[\s=]/g, "").toUpperCase()) bits += A.indexOf(c).toString(2).padStart(5, "0");
  return Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
};
const totpAt = (secret, step) => {
  const b = Buffer.alloc(8); b.writeBigUInt64BE(BigInt(step));
  const mac = createHmac("sha1", unbase32(secret)).update(b).digest();
  const o = mac[19] & 15;
  return String((mac.readUInt32BE(o) & 0x7fffffff) % 1000000).padStart(6, "0");
};
const step = () => Math.floor(Date.now() / 30000);
/** Waits into a fresh 30 s step, so a code's step was never spent by an earlier case. */
const freshStep = async (after) => { while (step() <= after || Date.now() % 30000 > 24000) await new Promise((r) => setTimeout(r, 1000)); return step(); };

async function signInPage(page, login, returnTo) {
  await page.goto(returnTo ? `/login?return_to=${encodeURIComponent(returnTo)}` : "/login");
  await page.locator("input[autocomplete=username]").fill(login);
  await page.locator("input[type=password]").fill(PASSWORD);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
}
async function typeOtp(page, code) {
  await page.locator("[data-input-otp]").first().click();
  await page.keyboard.type(code);
}
/** `gh auth login` in its own config dir. `web`: BROWSER writes the authorize URL to a file instead of a browser. */
function ghLogin(mode) {
  const dir = mkdtempSync(join(tmpdir(), "bf82gh-"));
  const urlFile = join(dir, "url");
  writeFileSync(join(dir, "browser.sh"), `#!/bin/sh\nprintf '%s' "$1" > '${urlFile}'\n`, { mode: 0o700 });
  const env = { ...process.env, GH_CONFIG_DIR: join(dir, "gh"), GH_NO_UPDATE_NOTIFIER: "1", GH_PROMPT_DISABLED: "1",
    BROWSER: join(dir, "browser.sh") };
  const args = ["auth", "login", "--hostname", HOST, "--web", "--git-protocol", "https", "--skip-ssh-key", "--insecure-storage"];
  // gh tries the device flow first and falls back to the web flow when /login/device/code refuses (research/clients.md
  // #19). The web mode runs a small Go client of cli/oauth's WebAppFlow (`tests/m7/wp10/ghweb`), with gh's own client id,
  // secret and Enterprise callback, because gh itself cannot be told to skip a device flow the host offers.
  const p = mode === "device"
    ? spawn("gh", args, { env, stdio: ["pipe", "pipe", "pipe"] })
    : spawn(process.env.GHWEB ?? "ghweb", [`https://${HOST}`], { env, stdio: ["pipe", "pipe", "pipe"] });
  let out = "";
  p.stdout.on("data", (d) => (out += d)); p.stderr.on("data", (d) => (out += d));
  const done = new Promise((ok) => p.on("exit", (code) => ok(code)));
  const ask = async (re, ms = 60_000) => {
    for (const end = Date.now() + ms; Date.now() < end; await new Promise((r) => setTimeout(r, 300))) {
      if (mode === "web") { try { const u = readFileSync(urlFile, "utf8"); if (u) return u; } catch {} }
      const m = out.match(re); if (m) { p.stdin.write("\n"); return m[0]; }
    }
    throw new Error(`gh ${mode}: nothing matched ${re}; output ${out.replace(/gh[opsu]_\w+/g, "<t>").slice(-300)}`);
  };
  return { dir, env, done, ask, out: () => out.replace(/gh[opsu]_\w+/g, "<t>") };
}
const ghUser = (env) => new Promise((ok) => {
  const p = spawn("gh", ["api", "user", "--hostname", HOST, "--jq", ".login"], { env });
  let o = ""; p.stdout.on("data", (d) => (o += d)); p.on("exit", () => ok(o.trim()));
});

// One person's state across the steps.
const S = { totpSecret: null, codes: [], lastStep: 0 };

test.describe.configure({ mode: "serial" });

test("1. gh auth login, device flow: sign in on the real page, enter the code, authorize", async ({ page }) => {
  const gh = ghLogin("device");
  const code = await gh.ask(/[A-Z0-9]{4}-[A-Z0-9]{4}/);
  await page.goto("/login/device");
  await expect(page).toHaveURL(/\/login\?return_to=/);            // signed out: the page sends them to sign in first
  await shot(page, "01-device-signin-first");
  await signInPage(page, "bf82new", "/login/device");
  await expect(page.getByTestId("device-form")).toBeVisible();
  await page.locator("[data-input-otp]").first().click();
  await page.keyboard.type(code.replace("-", ""));
  await shot(page, "02-device-code");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByTestId("device-confirm")).toBeVisible();
  await shot(page, "03-device-confirm");
  await page.getByRole("button", { name: /^Authorize/ }).click();
  await expect(page.getByTestId("device-done")).toBeVisible();
  await shot(page, "04-device-done");
  const rc = await gh.done;
  const who = await ghUser(gh.env);
  note(`device flow: gh exit ${rc}, gh api user = ${who}`);
  expect(rc).toBe(0); expect(who).toBe("bf82new");
});

test("2. the web flow: consent page, Authorize, redirect to the loopback callback, one exchange", async ({ page }) => {
  const gh = ghLogin("web");
  const url = await gh.ask(/never/);
  const u = new URL(url);
  note(`web flow: authorize at ${u.pathname}, redirect_uri ${u.searchParams.get("redirect_uri")?.replace(/:\d+/, ":<port>")}`);
  await signInPage(page, "bf82new");
  await expect(page.getByTestId("signed-in")).toBeVisible();
  await page.goto(url);
  await expect(page.getByTestId("consent")).toBeVisible();
  await shot(page, "05-consent");
  await page.getByRole("button", { name: /^Authorize/ }).click();
  await page.waitForURL(/127\.0\.0\.1|localhost/, { timeout: 60_000 });
  const rc = await gh.done;
  const who = (gh.out().match(/LOGIN=(\S+)/) ?? [])[1];
  note(`web flow: client exit ${rc}, token's user = ${who}`);
  expect(rc).toBe(0); expect(who).toBe("bf82new");
});

test("3. TOTP: add an authenticator app, then password + code signs in, the same code again is refused", async ({ page }) => {
  await signInPage(page, "bf82new");
  await expect(page.getByTestId("signed-in")).toBeVisible();
  await page.goto("/settings/security");
  await page.getByRole("button", { name: "Set up" }).click();
  S.totpSecret = (await page.getByTestId("totp-secret").innerText()).replace(/\s/g, "");
  S.lastStep = await freshStep(0);
  await page.locator("#totp").click();
  await page.keyboard.type(totpAt(S.totpSecret, S.lastStep));
  await page.getByRole("button", { name: "Verify and add" }).click();
  await expect(page.getByTestId("recovery-codes")).toBeVisible();
  S.codes = (await page.getByTestId("recovery-codes").locator("li").allInnerTexts()).map((c) => c.trim());
  await shot(page, "06-totp-added-recovery-codes");
  note(`TOTP added; ${S.codes.length} recovery codes`);
  expect(S.codes.length).toBe(16);

  await page.context().clearCookies();
  S.lastStep = await freshStep(S.lastStep);
  const code = totpAt(S.totpSecret, S.lastStep);
  await signInPage(page, "bf82new");
  await expect(page.getByTestId("factor-entry")).toBeVisible();
  await shot(page, "07-second-step");
  await typeOtp(page, code);
  await expect(page.getByTestId("signed-in")).toBeVisible();
  note("password + TOTP: signed in");
  await page.context().clearCookies();
  await signInPage(page, "bf82new");
  await expect(page.getByTestId("factor-entry")).toBeVisible();
  await typeOtp(page, code);
  await expect(page.getByTestId("otp-error")).toBeVisible();
  await shot(page, "08-totp-replay-refused");
  note(`the same TOTP code again: refused (${await page.getByTestId("otp-error").innerText()})`);
});

test("4. WebAuthn: register a virtual key, password + key signs in, a replayed assertion is refused", async ({ page }) => {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: {
    protocol: "ctap2", transport: "usb", hasResidentKey: false, hasUserVerification: false, isUserVerified: false,
    automaticPresenceSimulation: true } });
  await signInPage(page, "bf82new");
  await expect(page.getByTestId("factor-entry")).toBeVisible();
  S.lastStep = await freshStep(S.lastStep);
  await typeOtp(page, totpAt(S.totpSecret, S.lastStep));
  await expect(page.getByTestId("signed-in")).toBeVisible();
  await page.goto("/settings/security");
  await page.getByRole("button", { name: "Add a key" }).click();
  await expect(page.getByTestId("step-up")).toBeVisible();
  S.lastStep = await freshStep(S.lastStep);
  await page.getByTestId("step-up").getByRole("button", { name: "Use your authenticator app" }).click().catch(() => {});
  await page.getByTestId("step-up").locator("[data-input-otp]").first().click();
  await page.keyboard.type(totpAt(S.totpSecret, S.lastStep));
  await expect(page.getByTestId("security-keys").locator("li")).toHaveCount(1);
  await shot(page, "09-key-added");
  note("security key (CDP virtual authenticator, ES256) added");

  // The assertion the browser sends is captured, so it can be sent a second time as a replay.
  let captured = null;
  await page.route("**/_t/ui/login/two-factor", async (route) => {
    captured ??= route.request().postDataJSON();
    await route.continue();
  });
  await page.context().clearCookies();
  await signInPage(page, "bf82new");
  await expect(page.getByTestId("factor-entry")).toHaveAttribute("data-mode", "key");
  await shot(page, "10-second-step-key");
  await page.getByRole("button", { name: "Use security key" }).click();
  await expect(page.getByTestId("signed-in")).toBeVisible();
  note("password + security key: signed in");
  const { credentials } = await cdp.send("WebAuthn.getCredentials", { authenticatorId });
  note(`the key's signature counter after one sign-in: ${credentials[0]?.signCount}`);
  // Replay: a new attempt (password again), then the captured assertion verbatim.
  const s = await (await fetch(`${EDGE}/_t/ui/login/session`, { method: "POST", headers: { "content-type": "application/json",
    "x-graftyard-web": "1" }, body: JSON.stringify({ login: "bf82new", password: PASSWORD }) })).json();
  const replay = await fetch(`${EDGE}/_t/ui/login/two-factor`, { method: "POST", headers: { "content-type": "application/json",
    "x-graftyard-web": "1" }, body: JSON.stringify({ ...captured, attempt: s.attempt }) });
  note(`the same key assertion on a new attempt: ${replay.status}, session cookie ${Boolean(replay.headers.get("set-cookie")?.includes("gy_session"))}`);
  expect(replay.status).toBe(422);
});

test("5. a recovery code signs in once; the second time it is refused", async ({ page }) => {
  for (const [n, want] of [[1, "in"], [2, "refused"]]) {
    await page.context().clearCookies();
    await signInPage(page, "bf82new");
    await expect(page.getByTestId("factor-entry")).toBeVisible();
    await page.getByRole("button", { name: "Use a recovery code" }).click();
    await page.locator("#recovery").fill(S.codes[0]);
    await page.getByRole("button", { name: "Verify" }).click();
    if (want === "in") {
      await expect(page.getByTestId("signed-in")).toBeVisible();
      note("password + recovery code: signed in");
    } else {
      await expect(page.getByTestId("otp-error")).toBeVisible();
      await shot(page, "11-recovery-replay-refused");
      note(`the same recovery code again: refused (${await page.getByTestId("otp-error").innerText()})`);
    }
  }
});

test("6. the org requirement's four behaviours", async ({ page }) => {
  const repo = "/api/v3/repos/bf82org/priv";
  // The collaborator is invited and accepts, then both read the private repository.
  const inv = await api("PUT", `${repo}/collaborators/bf82col`, "bf82own", { permission: "push" });
  const list = await api("GET", "/api/v3/user/repository_invitations?repo=bf82org/priv", "bf82col");
  const acc = await api("PATCH", `/api/v3/user/repository_invitations/${list.json?.[0]?.id}?repo=bf82org/priv`, "bf82col");
  const before = [(await api("GET", repo, "bf82mem")).status, (await api("GET", repo, "bf82col")).status];
  note(`before: invited ${inv.status}, accepted ${acc.status}; member reads ${before[0]}, collaborator reads ${before[1]}`);

  // (1) the owner without a factor cannot turn it on.
  await signInPage(page, "bf82own");
  await expect(page.getByTestId("signed-in")).toBeVisible();
  await page.goto("/orgs/bf82org/settings/authentication-security");
  await expect(page.getByTestId("owner-needs-two-factor")).toBeVisible();
  await expect(page.getByRole("switch", { name: "Require two-factor authentication" })).toBeDisabled();
  await shot(page, "12-org-owner-needs-factor");
  const early = await page.evaluate(async () => (await fetch("/_t/ui/orgs/bf82org/two-factor", { method: "PUT",
    headers: { "content-type": "application/json", "x-graftyard-web": "1" }, body: JSON.stringify({ required: true }) })).status);
  note(`(1) owner without a factor turns it on: switch disabled, PUT ${early}`);
  expect(early).toBe(422);

  // The owner adds an authenticator app, then turns it on.
  await page.goto("/settings/security");
  await page.getByRole("button", { name: "Set up" }).click();
  const secret = (await page.getByTestId("totp-secret").innerText()).replace(/\s/g, "");
  const st = await freshStep(0);
  await page.locator("#totp").click();
  await page.keyboard.type(totpAt(secret, st));
  await page.getByRole("button", { name: "Verify and add" }).click();
  await expect(page.getByTestId("recovery-codes")).toBeVisible();
  const ownerCodes = (await page.getByTestId("recovery-codes").locator("li").allInnerTexts()).map((c) => c.trim());
  await page.goto("/orgs/bf82org/settings/authentication-security");
  await page.getByRole("switch", { name: "Require two-factor authentication" }).click();
  await shot(page, "13-org-require-confirm");
  await page.getByRole("button", { name: "Require", exact: true }).click();
  await expect(page.getByTestId("org-two-factor")).toHaveAttribute("data-required", "true");
  await shot(page, "14-org-required");
  note("owner with a factor turned the requirement on");

  // (2) the collaborator without a factor was removed; (3) the member stays a member and is refused the repository.
  await new Promise((r) => setTimeout(r, 11_000)); // the gate reads a factor at most READ_CACHE (10 s) old (F220)
  const collabs = await api("GET", `${repo}/collaborators`, "bf82own");
  const after = { col: (await api("GET", repo, "bf82col")).status, mem: (await api("GET", repo, "bf82mem")).status,
    own: (await api("GET", repo, "bf82own")).status };
  const member = await api("GET", "/api/v3/orgs/bf82org/memberships/bf82mem", "bf82own");
  note(`(2) collaborator removed: listed ${collabs.json?.some?.((u) => u.login === "bf82col")}, reads ${after.col}`);
  note(`(3) member without a factor: reads ${after.mem}, membership ${member.status} ${member.json?.role}; owner reads ${after.own}`);
  expect(collabs.json?.some?.((u) => u.login === "bf82col")).toBe(false);
  expect(after.col).toBe(404); expect(after.mem).toBe(404); expect(member.json?.role).toBe("member"); expect(after.own).toBe(200);

  // (4) the only owner cannot remove their last factor.
  await page.goto("/settings/security");
  await page.getByRole("button", { name: "Remove" }).first().click();
  await expect(page.getByTestId("step-up")).toBeVisible();
  await page.getByTestId("step-up").getByRole("button", { name: "Use a recovery code" }).click();
  await page.getByTestId("step-up").locator("#recovery").fill(ownerCodes[0]);
  await page.getByTestId("step-up").getByRole("button", { name: "Confirm" }).click();
  await expect(page.getByTestId("step-up").getByTestId("otp-error")).toBeVisible();
  await shot(page, "15-sole-owner-last-factor-refused");
  note(`(4) the only owner removes their last factor: refused (${await page.getByTestId("step-up").getByTestId("otp-error").innerText()})`);

  // The member adds a factor and reads again.
  await page.context().clearCookies();
  await signInPage(page, "bf82mem");
  await expect(page.getByTestId("signed-in")).toBeVisible();
  await page.goto("/settings/security");
  await page.getByRole("button", { name: "Set up" }).click();
  const ms = (await page.getByTestId("totp-secret").innerText()).replace(/\s/g, "");
  await page.locator("#totp").click();
  await page.keyboard.type(totpAt(ms, await freshStep(0)));
  await page.getByRole("button", { name: "Verify and add" }).click();
  await expect(page.getByTestId("recovery-codes")).toBeVisible();
  await new Promise((r) => setTimeout(r, 11_000));
  const again = (await api("GET", repo, "bf82mem")).status;
  note(`member after adding a factor reads: ${again}`);
  expect(again).toBe(200);
});

test("7. no test route answers", async () => {
  const approve = await fetch(`${EDGE}/login/oauth/device/approve`, { method: "POST", headers: { authorization: `token ${pat("bf82new")}` } });
  const authorize = await fetch(`${EDGE}/login/oauth/authorize?client_id=178c6fc778ccc68e1d6a`, { headers: { authorization: `token ${pat("bf82new")}` }, redirect: "manual" });
  const ct = authorize.headers.get("content-type") ?? "";
  note(`POST /login/oauth/device/approve: ${approve.status}; GET /login/oauth/authorize with a PAT: ${authorize.status} ${ct.split(";")[0]} (the web app's page, no redirect with a code)`);
  expect(approve.status).toBe(404);
  expect(authorize.status === 302).toBe(false);
});
