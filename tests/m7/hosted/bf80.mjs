// BF-80 and BF-81's mailbox-free half on a test install (M7-WP9; tests/m7/results/m7-wp9-bf80.md). Accounts sign up
// with `sink+<name>@<SINK_DOMAIN>` addresses, which Email Routing hands to a scratch Worker that stores each message
// whole under `mail/` in the install's release bucket (`SINK_BUCKET`), so the row reads verify links and notices
// without a mailbox. Replies go out through Cloudflare's SMTP (port 465) from those same addresses, which pass DMARC
// for the onboarded sending domain. One step per run; state in $ROW (mode 0700), never printed:
//   node tests/m7/hosted/bf80.mjs <step> [args]
// Steps: signup NAME, verify NAME, signin NAME, setup, members, unwatch NAME, events, mails [PREFIX], replies,
//   reply AS TOKEN_FOR N KIND, comments N, push N, prs N, reset NAME. push and prs record $PHASE.
// BF-81's (tests/m7/results/m7-wp9-bf81.md): timed NAME, lapse NAME ($AFTER_MS), notice NAME, factor NAME, org OWNER
//   ($ORG_ID, $BED_TOKEN_FILE: a test-faults edge's `/_bed/identity`), invite OWNER INVITEE OTHER.
// Needs GRAFT_EDGE (https://<edge>), ROW, REPLY_KEY_FILE (the install's EMAIL_REPLY_KEY as JSON), SINK_DOMAIN,
// REPLY_DOMAIN, SINK_BUCKET, CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN.
import { createHash, createHmac, randomBytes } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync, appendFileSync } from "node:fs";

const EDGE = process.env.GRAFT_EDGE;
const HOST = new URL(EDGE).host;
const ROW = process.env.ROW;
const SINK = process.env.SINK_DOMAIN;
const REPLY = process.env.REPLY_DOMAIN;
const BUCKET = process.env.SINK_BUCKET;
const A = process.env.CLOUDFLARE_ACCOUNT_ID;
const T = process.env.CLOUDFLARE_API_TOKEN;
mkdirSync(ROW, { recursive: true, mode: 0o700 });
const statePath = `${ROW}/state.json`;
const state = existsSync(statePath) ? JSON.parse(readFileSync(statePath, "utf8")) : { users: {} };
const save = () => writeFileSync(statePath, JSON.stringify(state, null, 2), { mode: 0o600 });
const log = (m) => {
  const line = `${new Date().toISOString()} ${m}`;
  console.log(line);
  appendFileSync(`${ROW}/row.log`, line + "\n");
};
const PFX = process.env.LOGIN_PREFIX ?? "m7e-";
const OWNER = `${PFX}ann`;
const addr = (name) => `sink+${name}@${SINK}`;

async function call(method, path, { user, body, form, token } = {}) {
  const headers = { "user-agent": "graftyard-bf80/1", accept: "application/json" };
  const u = user && state.users[user];
  if (token) headers.authorization = `token ${token}`;
  else if (u?.cookie) Object.assign(headers, { cookie: u.cookie, "x-graftyard-web": "1" });
  let payload;
  if (form) {
    headers["content-type"] = "application/x-www-form-urlencoded";
    payload = new URLSearchParams(form).toString();
  } else if (body !== undefined) {
    headers["content-type"] = "application/json";
    payload = JSON.stringify(body);
  }
  const t0 = Date.now();
  const r = await fetch(EDGE + path, { method, headers, body: payload, signal: AbortSignal.timeout(120_000) });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text, ms: Date.now() - t0, setCookie: r.headers.get("set-cookie") };
}

// ---- the sink ----
const R2 = `https://api.cloudflare.com/client/v4/accounts/${A}/r2/buckets/${BUCKET}/objects`;
async function sinkList(prefix = "mail/") {
  const r = await fetch(`${R2}?prefix=${encodeURIComponent(prefix)}&per_page=1000`, { headers: { authorization: `Bearer ${T}` } });
  return (await r.json()).result.map((o) => o.key).sort();
}
async function sinkGet(key) {
  const r = await fetch(`${R2}/${encodeURIComponent(key)}`, { headers: { authorization: `Bearer ${T}` } });
  return Buffer.from(await r.arrayBuffer()).toString("utf8");
}
// One message's headers (unfolded) and its text/plain part, quoted-printable decoded.
function parse(raw) {
  const [head, ...rest] = raw.split(/\r?\n\r?\n/);
  const headers = {};
  for (const l of head.replace(/\r?\n[ \t]+/g, " ").split(/\r?\n/)) {
    const i = l.indexOf(":");
    if (i > 0) (headers[l.slice(0, i).toLowerCase()] ??= []).push(l.slice(i + 1).trim());
  }
  const body = rest.join("\n\n");
  const qp = (s) => s.replace(/=\r?\n/g, "").replace(/=([0-9A-F]{2})/g, (_, h) => String.fromCharCode(parseInt(h, 16)));
  const parts = body.split(/\r?\n--[^\r\n]+/);
  const textPart = parts.find((p) => /content-type:\s*text\/plain/i.test(p)) ?? body;
  const text = /quoted-printable/i.test(textPart) ? qp(textPart) : textPart;
  return { headers, h: (k) => headers[k]?.[0], text };
}
async function waitFor(pred, ms = 120_000, label = "mail") {
  const end = Date.now() + ms;
  for (;;) {
    for (const k of await sinkList()) {
      if (state.seen?.includes(k)) continue;
      const m = parse(await sinkGet(k));
      if (pred(k, m)) return { key: k, m };
    }
    if (Date.now() > end) throw new Error(`no ${label} within ${ms / 1000} s`);
    await new Promise((r) => setTimeout(r, 4000));
  }
}

// ---- SMTP (a reply as a person sends one) ----
function smtp(from, to, subject, extraHeaders, body) {
  const py = `
import os, smtplib, ssl, sys, email.utils, json
a = json.loads(sys.stdin.read())
mid = email.utils.make_msgid(domain=a["from"].split("@")[1])
hdr = a["extra"] + [f"From: {a['from']}", f"To: {a['to']}", f"Subject: {a['subject']}", f"Message-ID: {mid}",
  f"Date: {email.utils.formatdate()}", "MIME-Version: 1.0", "Content-Type: text/plain; charset=utf-8"]
msg = ("\\r\\n".join(hdr) + "\\r\\n\\r\\n" + a["body"].replace("\\n", "\\r\\n")).encode()
try:
    with smtplib.SMTP_SSL("smtp.mx.cloudflare.net", 465, context=ssl.create_default_context(), timeout=30) as s:
        s.login("api_token", os.environ["CLOUDFLARE_API_TOKEN"])
        s.sendmail(a["from"], [a["to"]], msg)
        print(json.dumps({"ok": True, "mid": mid}))
except smtplib.SMTPException as e:
    print(json.dumps({"ok": False, "mid": mid, "err": repr(e)[:300]}))
`;
  const out = execFileSync("python3", ["-c", py], { input: JSON.stringify({ from, to, subject, extra: extraHeaders, body }) });
  return JSON.parse(out.toString());
}

// The install's reply token for (account, thread), as `graftyard_git::email::ReplyToken::encode` writes it.
function replyToken(account, repoId, number) {
  const key = Buffer.from(JSON.parse(readFileSync(process.env.REPLY_KEY_FILE, "utf8")).EMAIL_REPLY_KEY, "hex");
  const rest = (BigInt(repoId) << 24n) | BigInt(number & 0xffffff);
  const tag = createHmac("sha256", key).update(`graftyard/reply/${account}/${rest}`).digest().subarray(0, 10).toString("hex");
  return `${account}.${rest}.${tag}`;
}

const steps = {
  async signup(name) {
    const login = `${PFX}${name}`;
    const password = randomBytes(12).toString("base64url");
    const r = await call("POST", "/_t/ui/signup", { body: { login, email: addr(name), password } });
    log(`signup ${login} ${addr(name)}: ${r.status} ${r.status === 201 ? "" : r.text.slice(0, 200)} (${r.ms} ms)`);
    if (r.status === 201) {
      const u = await call("GET", `/api/v3/users/${login}`);
      state.users[login] = { login, email: addr(name), password, account: u.json?.id };
    }
    save();
  },
  async signin(name) {
    const login = `${PFX}${name}`;
    const u = state.users[login];
    const r = await call("POST", "/_t/ui/login/session", { body: { login, password: u.password } });
    log(`signin ${login}: ${r.status} ${r.status === 200 ? "" : r.text.slice(0, 160)}`);
    if (r.status === 200) u.cookie = r.setCookie.split(";")[0];
    save();
    return r.status;
  },
  async verify(name) {
    const login = `${PFX}${name}`;
    // Before the link: the account cannot sign in (BF-81, usable only after verification).
    const before = await steps.signin(name);
    const { key, m } = await waitFor((k, m) => k.endsWith(addr(name)) && /login\/verify\?/.test(m.text), 120_000, "verify mail");
    (state.seen ??= []).push(key);
    const link = m.text.match(/https:\/\/\S+\/login\/verify\?account=(\d+)&code=([A-Za-z0-9]+)/);
    log(`verify mail for ${login}: ${key} subject "${m.h("subject")}" link ${link ? "found" : "MISSING"}`);
    const r = await call("POST", "/_t/ui/login/verify", { body: { account: link[1], code: link[2] } });
    const again = await call("POST", "/_t/ui/login/verify", { body: { account: link[1], code: link[2] } });
    state.users[login].account = Number(link[1]);
    log(`verify ${login}: ${r.status}; the same link again: ${again.status}; sign-in before verify: ${before}`);
    save();
    await steps.signin(name);
    const d = await call("PUT", "/_t/ui/settings/delivery", { user: login, body: { delivery: "Email" } });
    log(`delivery ${login}: ${d.status} ${d.text.slice(0, 120)}`);
  },
  // ann's repository and token, bob as a collaborator, cat watching.
  async setup() {
    const ann = OWNER;
    let r = await call("POST", "/api/v3/user/repos", { user: ann, body: { name: "bf80", auto_init: true } });
    log(`create ${ann}/bf80: ${r.status} ${r.status === 201 ? `id ${r.json.id}` : r.text.slice(0, 200)}`);
    if (r.status === 201) Object.assign(state, { repoId: r.json.id, repoNode: r.json.node_id });
    for (const u of [ann, `${PFX}bob`]) {
      r = await call("POST", "/api/graftyard/v1/user/tokens", { user: u, body: { owner: ann, name: "bf80",
        repositories: ["bf80"], permissions: { contents: "write", pull_requests: "write", issues: "write", metadata: "read" } } });
      log(`token for ${u}: ${r.status} ${r.status === 201 ? "" : r.text.slice(0, 200)}`);
      if (r.status === 201) state.users[u].token = r.json.token;
    }
    await steps.members();
  },
  // bob (push) and cat (read) as collaborators, each accepting; cat watches the repository.
  async members() {
    const ann = OWNER;
    let r;
    for (const who of ["bob", "cat"]) {
      r = await call("PUT", `/api/v3/repos/${ann}/bf80/collaborators/${PFX}${who}`, { user: ann, body: { permission: who === "bob" ? "push" : "pull" } });
      log(`invite ${who}: ${r.status} ${r.text.slice(0, 120)}`);
      const l = await call("GET", `/api/v3/user/repository_invitations?repo=${ann}/bf80`, { user: `${PFX}${who}` });
      for (const i of l.json ?? []) {
        const a = await call("PATCH", `/api/v3/user/repository_invitations/${i.id}?repo=${ann}/bf80`, { user: `${PFX}${who}` });
        log(`${who} accepts invitation ${i.id}: ${a.status}`);
      }
    }
    r = await call("PUT", `/api/v3/repos/${ann}/bf80/subscription`, { user: `${PFX}cat`, body: { subscribed: true } });
    log(`cat watches: ${r.status} ${r.text.slice(0, 120)}`);
    save();
  },
  // cat stops watching before the block, so its 20 merges mail only their author (the row's message cap).
  async unwatch(name) {
    const r = await call("DELETE", `/api/v3/repos/${OWNER}/bf80/subscription`, { user: `${PFX}${name}` });
    log(`${name} unwatches: ${r.status}`);
  },
  // A watched pull request (a review, a comment, a merge) and a watched issue (a comment), as BF-80's first line.
  async events() {
    const ann = OWNER, repo = `/api/v3/repos/${ann}/bf80`;
    git(["checkout", "-q", "-B", "feature", "origin/main"]);
    writeFileSync(`${ROW}/wc/feature.txt`, `feature ${Date.now()}\n`);
    git(["add", "."]); git(["commit", "-qm", "feature"]); git(["push", "-q", "origin", "feature"]);
    const p = await openPr("feature", "BF-80 watched pull request", "A pull request for the email row.");
    log(`pr: #${p.number} ${p.error ?? ""}`);
    const pr = p.number; state.pr = pr;
    await pause();
    let g = await gql(`${PFX}bob`, "mutation($i: AddPullRequestReviewInput!) { addPullRequestReview(input: $i) { pullRequestReview { id } } }",
      { i: { pullRequestId: p.id, event: "APPROVE", body: "Looks right to me." } });
    log(`review by bob: ${g.data?.addPullRequestReview ? "ok" : JSON.stringify(g.errors).slice(0, 200)}`); state.t = { review: Date.now() };
    let r;
    await pause();
    r = await call("POST", `${repo}/issues/${pr}/comments`, { user: `${PFX}bob`, body: { body: "One note: the docs line wraps." } });
    log(`comment by bob: ${r.status}`); state.t.comment = Date.now();
    await pause();
    g = await merge(ann, p.id);
    log(`merge by ann: ${g.data?.mergePullRequest ? "ok" : JSON.stringify(g.errors).slice(0, 200)}`); state.t.merge = Date.now();
    r = await call("POST", `${repo}/issues`, { user: ann, body: { title: "BF-80 watched issue", body: "An issue for the email row." } });
    log(`issue: ${r.status} #${r.json?.number}`); state.issue = r.json.number;
    await pause();
    r = await call("POST", `${repo}/issues/${state.issue}/comments`, { user: `${PFX}bob`, body: { body: "I can take this one." } });
    log(`issue comment by bob: ${r.status}`); state.t.issueComment = Date.now();
    save();
  },
  // Every stored message for this repository: recipient, subject, threading and unsubscribe headers, arrival.
  async mails(prefix = "mail/") {
    const rows = [];
    for (const k of await sinkList(prefix)) {
      const m = parse(await sinkGet(k));
      rows.push({ key: k.slice(5), to: k.split("-").slice(4).join("-"), subject: m.h("subject"), notice: m.h("x-graftyard-notice"),
        reason: m.h("x-graftyard-reason"), irt: m.h("in-reply-to"), refs: m.h("references"), unsub: !!m.h("list-unsubscribe"),
        post: m.h("list-unsubscribe-post"), replyTo: m.h("reply-to"), date: m.h("date") });
    }
    writeFileSync(`${ROW}/mails.json`, JSON.stringify(rows, null, 2), { mode: 0o600 });
    for (const r of rows) console.log(JSON.stringify({ ...r, replyTo: r.replyTo ? "reply+<token>@" + r.replyTo.split("@")[1] : null }));
  },
  // A reply from `as` to `user`'s notice on `thread`, with an optional token override and extra headers.
  async reply(as, tokenFor, thread, kind, extra = "") {
    const u = state.users[tokenFor];
    const tok = kind === "forged"
      ? replyToken(u.account, state.repoId, thread).slice(0, -20) + "0000000000000000000a"
      : replyToken(u.account, state.repoId, thread);
    const headers = extra ? [extra] : [];
    const r = smtp(addr(as), `reply+${tok}@${REPLY}`, `Re: [${OWNER}/bf80] (#${thread})`, headers,
      `${kind} reply from ${as} at ${new Date().toISOString()}\n\nOn a date, Graftyard wrote:\n> quoted`);
    log(`reply ${kind}: from ${addr(as)} with ${tokenFor}'s token on #${thread}: smtp ${r.ok ? "accepted" : r.err}`);
    return r;
  },
  // BF-80's replies: one valid reply per (account, thread) that got a notice, then the four that must post nothing.
  async replies() {
    const P = (n) => `${PFX}${n}`;
    const valid = [["cat", 1], ["ann", 1], ["bob", 1], ["cat", 2], ["ann", 2]];
    for (const [who, n] of valid) await steps.reply(who, P(who), n, "valid");
    // An address the account holds but never verified: dan signed up and never opened his link.
    await steps.reply("dan", P("dan"), 2, "unverified");
    // A stranger holding ann's reply address (a forwarded notice).
    await steps.reply("eve", P("ann"), 2, "stranger");
    // ann's own verified address, with another tag on the token.
    await steps.reply("ann", P("ann"), 2, "forged");
    // The forged-header case as the lead ruled (F263): a pass the sender wrote, from a sender ann never verified.
    await steps.reply("eve", P("ann"), 2, "forged-header", "Authentication-Results: mx.cloudflare.net; spf=pass; dkim=pass; dmarc=pass header.from=mail.graftyard.dev");
  },
  async comments(thread) {
    const r = await call("GET", `/api/v3/repos/${OWNER}/bf80/issues/${thread}/comments?per_page=100`, { user: OWNER });
    for (const c of r.json ?? []) console.log(JSON.stringify({ id: c.id, user: c.user?.login, body: c.body.slice(0, 80), at: c.created_at }));
  },
  // N pushes of one commit each to main, timed (BF-80's block).
  async push(n) {
    git(["fetch", "-q", "origin"]);
    git(["checkout", "-q", "-B", "main", "origin/main"]);
    for (let i = 0; i < Number(n); i++) {
      writeFileSync(`${ROW}/wc/push.txt`, `push ${i} ${Date.now()}\n`);
      git(["add", "push.txt"]); git(["commit", "-qm", `push ${i}`]);
      const t0 = Date.now();
      git(["push", "-q", "origin", "main"]);
      appendFileSync(`${ROW}/push.jsonl`, JSON.stringify({ at: new Date().toISOString(), i, ms: Date.now() - t0, phase: process.env.PHASE }) + "\n");
    }
    log(`pushed ${n} (phase ${process.env.PHASE})`);
  },
  // N pull requests by ann, each from its own branch, merged by bob: ann hears of each merge.
  async prs(n) {
    for (let i = 0; i < Number(n); i++) {
      const b = `m${process.env.PHASE}-${i}`;
      git(["checkout", "-q", "-B", b, "origin/main"]);
      writeFileSync(`${ROW}/wc/${b}.txt`, `${b}\n`);
      git(["add", "."]); git(["commit", "-qm", b]); git(["push", "-q", "origin", b]);
      const p = await openPr(b, `merge ${b}`);
      const m = await merge(`${PFX}bob`, p.id);
      appendFileSync(`${ROW}/merge.jsonl`, JSON.stringify({ at: new Date().toISOString(), i, pr: p.number, merged: !!m.data?.mergePullRequest, err: m.errors ? JSON.stringify(m.errors).slice(0, 120) : undefined, ms: m.ms, phase: process.env.PHASE }) + "\n");
      git(["fetch", "-q", "origin"]);
    }
    log(`opened and merged ${n} (phase ${process.env.PHASE})`);
  },
  // A reset link used twice (BF-81): the second use answers 410.
  async reset(name) {
    const login = `${PFX}${name}`;
    let r = await call("POST", "/_t/ui/login/reset", { body: { login } });
    log(`reset request ${login}: ${r.status}`);
    const { key, m } = await waitFor((k, m) => k.endsWith(addr(name)) && /login\/reset\?/.test(m.text), 120_000, "reset mail");
    (state.seen ??= []).push(key);
    const link = m.text.match(/https:\/\/\S+\/login\/reset\?account=(\d+)&code=([A-Za-z0-9]+)/);
    const password = randomBytes(12).toString("base64url");
    r = await call("PUT", "/_t/ui/login/reset", { body: { account: link[1], code: link[2], password } });
    const again = await call("PUT", "/_t/ui/login/reset", { body: { account: link[1], code: link[2], password: password + "x" } });
    log(`reset mail ${key}: first use ${r.status}, second use ${again.status}`);
    const old = await call("POST", "/_t/ui/login/session", { body: { login, password: state.users[login].password } });
    state.users[login].password = password;
    save();
    const now = await steps.signin(name);
    log(`after reset: old password ${old.status}, new password ${now}`);
  },
  // ---- BF-81 ----
  // A timed signup: the 201's wall time (F215's target is under 15 s on an install with `Names` precreated).
  async timed(name) {
    const t0 = Date.now();
    await steps.signup(name);
    appendFileSync(`${ROW}/signup.jsonl`, JSON.stringify({ at: new Date().toISOString(), login: `${PFX}${name}`, ms: Date.now() - t0 }) + "\n");
  },
  // A reset link left past its lapse: the install's `RESET_TTL_MS` is an hour, so the row asks for a link, waits
  // AFTER_MS (default 3,660,000), then spends it. 410 is a pass. Run in the background across the row.
  async lapse(name) {
    const login = `${PFX}${name}`;
    const r = await call("POST", "/_t/ui/login/reset", { body: { login } });
    const { key, m } = await waitFor((k, m) => k.endsWith(addr(name)) && /login\/reset\?/.test(m.text), 120_000, "reset mail");
    (state.seen ??= []).push(key);
    save();
    const link = m.text.match(/https:\/\/\S+\/login\/reset\?account=(\d+)&code=([A-Za-z0-9]+)/);
    const wait = Number(process.env.AFTER_MS ?? 3_660_000);
    log(`lapse ${login}: request ${r.status}, mail ${key}, \"${m.h("subject")}\"; spending it in ${wait / 1000} s`);
    await new Promise((ok) => setTimeout(ok, wait));
    const late = await call("PUT", "/_t/ui/login/reset", { body: { account: link[1], code: link[2], password: randomBytes(12).toString("base64url") } });
    const old = await call("POST", "/_t/ui/login/session", { body: { login, password: state.users[login].password } });
    log(`lapse ${login}: the link after ${wait / 1000} s: ${late.status}; the old password still signs in: ${old.status}`);
  },
  // The sign-in notice: a sign-in with no device cookie mails one; the same browser (its cookie) again mails none.
  async notice(name) {
    const login = `${PFX}${name}`;
    const u = state.users[login];
    const t0 = Date.now();
    const fresh = await fetch(EDGE + "/_t/ui/login/session", { method: "POST", headers: { "content-type": "application/json", "user-agent": "graftyard-bf81/1" },
      body: JSON.stringify({ login, password: u.password }) });
    const device = fresh.headers.getSetCookie().find((c) => c.startsWith("__Host-gy_device="))?.split(";")[0];
    // The driver's own `signin` sends no device cookie either, so only a notice that arrived after this sign-in counts.
    const since = new Date(t0).toISOString();
    const { key, m } = await waitFor((k, m) => k.endsWith(addr(name)) && k.slice(5, 29) >= since && m.h("subject") === `A new sign-in to ${login}`, 120_000, "sign-in notice");
    (state.seen ??= []).push(key);
    save();
    log(`notice ${login}: sign-in ${fresh.status}, device cookie ${Boolean(device)}; mail ${key} "${m.h("subject")}" ${(Date.parse(key.slice(5, 29)) - t0) / 1000} s after`);
    const againAt = new Date().toISOString();
    const again = await fetch(EDGE + "/_t/ui/login/session", { method: "POST", headers: { "content-type": "application/json", "user-agent": "graftyard-bf81/1", cookie: device },
      body: JSON.stringify({ login, password: u.password }) });
    await new Promise((ok) => setTimeout(ok, 60_000));
    const more = [];
    for (const k of await sinkList()) {
      if (!k.endsWith(addr(name)) || k.slice(5, 29) < againAt) continue;
      if (parse(await sinkGet(k)).h("subject")?.startsWith("A new sign-in")) more.push(k);
    }
    log(`notice ${login}: the same browser again: ${again.status}, device cookie set again ${again.headers.getSetCookie().some((c) => c.startsWith("__Host-gy_device="))}, notices in the next 60 s: ${more.length}`);
  },
  // The second-factor notice: TOTP added, then removed with a recovery code, each mailing the FACTOR template.
  async factor(name) {
    const login = `${PFX}${name}`;
    await steps.signin(name);
    const s = await call("POST", "/_t/ui/settings/security/two-factor/setup", { user: login });
    const add = await call("POST", "/_t/ui/settings/security/two-factor", { user: login, body: { secret: s.json?.secret, code: totp(s.json?.secret) } });
    log(`factor ${login}: TOTP added ${add.status}`);
    const a = await waitFor((k, m) => k.endsWith(addr(name)) && /two-factor/i.test(m.h("subject") ?? ""), 120_000, "factor mail (added)");
    state.seen.push(a.key);
    log(`factor ${login}: mail ${a.key} "${a.m.h("subject")}": ${a.m.text.match(/two-factor change: ([^\n]*)/)?.[1]}`);
    const codes = add.json?.recovery_codes ?? [];
    const del = await call("DELETE", "/_t/ui/settings/security/two-factor", { user: login, body: { proof: { code: codes[0] } } });
    log(`factor ${login}: TOTP removed ${del.status}`);
    const r = await waitFor((k, m) => k.endsWith(addr(name)) && /two-factor/i.test(m.h("subject") ?? ""), 120_000, "factor mail (removed)");
    state.seen.push(r.key);
    save();
    log(`factor ${login}: mail ${r.key} "${r.m.h("subject")}": ${r.m.text.match(/two-factor change: ([^\n]*)/)?.[1]}`);
  },
  // An org with `owner` as its admin, through the test-faults edge's `/_bed/identity` (no public route creates one;
  // BF-82's seed does the same). ORG_ID is a fresh id outside the signup blocks.
  async org(owner) {
    const id = Number(process.env.ORG_ID), login = `${PFX}org`;
    const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 1, moving_from: null, at: 1 };
    const ownerId = state.users[`${PFX}${owner}`].account;
    await bed(`names:${accountShard(id)}`, { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
    await bed(`names:${accountShard(id)}`, { InitPlacement: { owner: id, record: TRI } }, "RecordExists");
    await bed(`names:${loginShard(login)}`, { ClaimLogin: { login, kind: "Org", account: id } }, "Taken");
    await bed(`names:${accountShard(id)}`, { SetAccountLogin: { account: id, login } });
    await bed(`authz:${id}`, { Open: { kind: "Org", enterprise: null } }, "AlreadyOpened");
    await bed(`authz:${id}`, { SetMember: { user: ownerId, role: "Admin" } });
    const r = await call("GET", `/api/v3/orgs/${login}`, { user: `${PFX}${owner}` });
    log(`org ${login} (${id}) with admin ${PFX}${owner}: GET ${r.status}`);
    state.org = login;
    save();
  },
  // An org invitation to `sink+<invitee>@`, before `invitee` signed up; `other` (verified, another address) and
  // `invitee` before verifying are refused; `invitee` verifies and accepts.
  async invite(owner, invitee, other) {
    const org = state.org, O = `${PFX}${owner}`, I = `${PFX}${invitee}`, X = `${PFX}${other}`;
    const r = await call("POST", `/api/v3/orgs/${org}/invitations`, { user: O, body: { email: addr(invitee), role: "direct_member" } });
    log(`invite ${addr(invitee)} to ${org}: ${r.status} ${r.status === 201 ? `id ${r.json.id}, email ${r.json.email}` : r.text.slice(0, 200)}`);
    const t0 = Date.now();
    const { key, m } = await waitFor((k, m) => k.endsWith(addr(invitee)) && /invited you to join/.test(m.h("subject") ?? ""), 120_000, "invitation mail");
    (state.seen ??= []).push(key);
    const link = m.text.match(/https:\/\/\S+\/orgs\/[^/\s]+\/invitation/)?.[0];
    log(`invitation mail ${key}: "${m.h("subject")}", link ${link ? link.replace(HOST, "<host>") : "MISSING"}, ${(Date.parse(key.slice(5, 29)) - t0) / 1000} s`);
    const mine = (u) => call("GET", `/api/v3/user/memberships/orgs/${org}`, { user: u });
    const accept = (u) => call("PATCH", `/api/v3/user/memberships/orgs/${org}`, { user: u, body: { state: "active" } });
    await steps.signin(other);
    let a = await mine(X), b = await accept(X);
    log(`${X} (verified ${addr(other)}): membership ${a.status}, accept ${b.status}`);
    await steps.signup(invitee);
    const early = await steps.signin(invitee);
    log(`${I} signed up with ${addr(invitee)}; sign-in before verify ${early}`);
    await steps.verify(invitee);
    a = await mine(I);
    log(`${I} after verify: membership ${a.status} ${a.json?.state ?? ""}`);
    b = await accept(I);
    const seen = await call("GET", `/api/v3/orgs/${org}/memberships/${I}`, { user: O });
    const left = await call("GET", `/api/v3/orgs/${org}/invitations`, { user: O });
    a = await accept(X);
    log(`${I} accepts: ${b.status} ${b.json?.state}; owner sees ${seen.status} ${seen.json?.role} ${seen.json?.state}; invitations left ${left.json?.length}; ${X} again ${a.status}`);
    save();
  },
};

// ---- BF-81 helpers ----
async function bed(chain, op, ...allowed) {
  const r = await fetch(`${EDGE}/_bed/identity`, { method: "POST", headers: { "x-bed-token": readFileSync(process.env.BED_TOKEN_FILE, "utf8").trim() },
    body: JSON.stringify({ chain, create: chain.startsWith("names:"), cmd: { cred: { account: null, key: null }, op } }), signal: AbortSignal.timeout(120_000) });
  const v = await r.json().catch(() => null);
  if (!v?.outcome?.ok && !allowed.some((a) => JSON.stringify(v?.outcome ?? {}).includes(a))) {
    throw new Error(`${chain} ${Object.keys(op)[0]}: ${r.status} ${JSON.stringify(v).slice(0, 300)}`);
  }
  return v.outcome;
}
const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
const shardOf = (tag, body) => createHash("sha256").update(tag).update(body).digest().readUInt32BE(0) % 1024;
const accountShard = (id) => shardOf("graftyard/names/account/", be64(id));
const loginShard = (l) => shardOf("graftyard/names/login/", Buffer.from(l.toLowerCase()));
function totp(secret) {
  const A = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  let bits = "";
  for (const c of secret.replace(/=+$/, "")) bits += A.indexOf(c).toString(2).padStart(5, "0");
  const key = Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
  const mac = createHmac("sha1", key).update(be64(Math.floor(Date.now() / 30000))).digest();
  return String((mac.readUInt32BE(mac[19] & 15) & 0x7fffffff) % 1000000).padStart(6, "0");
}

function git(args) {
  const tok = state.users[OWNER].token;
  if (!existsSync(`${ROW}/wc/.git`)) {
    execFileSync("git", ["clone", "-q", `https://x:${tok}@${HOST}/${OWNER}/bf80.git`, `${ROW}/wc`]);
    execFileSync("git", ["-C", `${ROW}/wc`, "config", "user.email", addr("ann")]);
    execFileSync("git", ["-C", `${ROW}/wc`, "config", "user.name", OWNER]);
  }
  return execFileSync("git", ["-C", `${ROW}/wc`, ...args]).toString();
}
// GraphQL as gh sends it: pull requests, reviews and merges are GraphQL here.
async function gql(user, query, variables) {
  const r = await call("POST", "/api/graphql", { token: state.users[user].token, body: { query, variables } });
  return { status: r.status, data: r.json?.data, errors: r.json?.errors, ms: r.ms };
}
async function openPr(head, title, body = "") {
  const r = await gql(OWNER, "mutation($i: CreatePullRequestInput!) { createPullRequest(input: $i) { pullRequest { id number } } }",
    { i: { repositoryId: state.repoNode, baseRefName: "main", headRefName: head, title, body } });
  return r.data?.createPullRequest?.pullRequest ?? { error: JSON.stringify(r.errors ?? r).slice(0, 200) };
}
const merge = (user, id) => gql(user, "mutation($i: MergePullRequestInput!) { mergePullRequest(input: $i) { pullRequest { number } } }", { i: { pullRequestId: id } });
const pause = () => new Promise((r) => setTimeout(r, 3000));

const [step, ...args] = process.argv.slice(2);
if (!steps[step]) throw new Error(`steps: ${Object.keys(steps).join(", ")}`);
await steps[step](...args);
