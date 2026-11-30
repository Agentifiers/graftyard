// F160's hosted row on graft-m4a (`tests/am3/results/f160-row.md`): an App's release create, asset upload and review
// comment authored by its bot under repository format 32.38, and a repository create under 18.11 and 32.17 (F158's
// finisher), driven through graft-m4a-edge with m3-admin's PAT and m3-ci's installation tokens. `f160-row.sh` runs
// the edge day around these lines.
//
//   node tests/am3/hosted/f160.mjs <line> <out dir> <repo name>
//
// Lines, in order:
//   repo     m3org/<repo name> with branch `f` and pull request A; m3-ci's installation permissions read (the App lines
//            need contents and pull_requests write)
//   base     before the days (F160_LIVE=1 on the combined day: the App's writes by its bot, its upload 403): the plain (non-App) requests, a user's release create, asset upload and review
//            comment and their reads, saved raw for `plain`; and the App's release create and review comment answering
//            201 with `author` and `user` null and its upload as main answers it, as on main
//   plain    after the edge day, first: the same user requests; each reply equals its `base` reply byte for byte once
//            the values that differ between any two creates (ids, node ids, numbers, times, names) are masked, and
//            the reads of `base`'s objects are byte-identical. A difference is a FAIL, and the row stops
//   app      after `plain`: m3-ci's release create, asset upload (skipped under F160_NO_UPLOAD=1, for a main without F163)
//            and review comment, each a 201 naming `m3-ci[bot]` with
//            `type` `Bot`, then read back over REST: `GET releases/{id}` (and its `assets`), `releases/assets/{id}`,
//            `pulls/{n}/comments` and `pulls/{n}/reviews`
//   smoke    a second repository create answering 201 (18.11 and 32.17, F158's finisher), read back, then deleted
//   delete   the row's repository deleted
// Each line appends JSON rows to <out>/<line>.jsonl and prints one `VERDICT <line> PASS|FAIL <why>` line. No token is
// printed or put on argv (`lib.mjs`'s `scan`).
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Octokit } from "../../m0/wp15/node_modules/@octokit/rest/dist-src/index.js";
import { createAppAuth } from "../../m0/wp15/node_modules/@octokit/auth-app/dist-node/index.js";
import { EDGE, Git, api, log, scan, secret, sleep, state, tokens } from "../../am1/hosted/lib.mjs";

const [line, out, name] = process.argv.slice(2);
if (!line || !out || !name) { console.error("usage: f160.mjs <line> <out dir> <repo name>"); process.exit(2); }
mkdirSync(out, { recursive: true });
const OWNER = "m3org", R = `${OWNER}/${name}`, V3 = `/api/v3/repos/${R}`;
const admin = tokens.admin;
const BOT_LOGIN = "m3-ci[bot]";
const rows = join(out, `${line}.jsonl`);
const ev = (v) => { appendFileSync(rows, scan(JSON.stringify({ t: Date.now(), ...v })) + "\n"); log(JSON.stringify(v)); };
const fails = [];
const check = (ok, what, seen) => { ev({ check: what, ok, ...(ok ? {} : { seen }) }); if (!ok) fails.push(what); return ok; };
const verdict = () => { console.log(`VERDICT ${line} ${fails.length ? "FAIL" : "PASS"} ${fails.join("; ")}`); process.exit(fails.length ? 1 : 0); };
const saved = join(out, "..", `f160-${name}.json`);
const S = () => JSON.parse(readFileSync(saved, "utf8"));
const save = (s) => writeFileSync(saved, JSON.stringify(s));

const gql = async (query, variables, tok = admin) => (await api("POST", "/api/graphql", tok, { query, variables })).body;
// An m3-ci installation token, minted by @octokit/auth-app through the edge.
const appToken = async () => {
  const o = new Octokit({ baseUrl: `${EDGE}/api/v3`, authStrategy: createAppAuth,
    auth: { appId: state.app, privateKey: readFileSync(`${process.env.M3_STATE}/app.pem`, "utf8"), installationId: state.installation } });
  const a = await o.auth({ type: "installation" });
  return { token: secret(a.token), permissions: a.permissions };
};
// One request whose reply is kept as the edge sent it, for the byte comparisons.
const raw = async (method, path, token, body, type = "application/json") => {
  const headers = { accept: "application/vnd.github+json", "user-agent": "graftyard-f160", authorization: `token ${token}` };
  if (body !== undefined) headers["content-type"] = type;
  const r = await fetch(`${EDGE}${path}`, { method, headers, body: body === undefined ? undefined : (type === "application/json" ? JSON.stringify(body) : body),
    signal: AbortSignal.timeout(180_000) });
  const text = await r.text();
  let json = null; try { json = JSON.parse(text); } catch {}
  return { status: r.status, text, json };
};
const upload = (rid, file, token) => raw("POST", `/api/uploads/repos/${R}/releases/${rid}/assets?name=${file}`, token, "f160 asset\n", "text/plain");
// The values that differ between two creates of the same request: masked before a byte comparison.
const mask = (text) => text
  .replace(/"(id|number|size|line|original_line|position|original_position|pull_request_review_id)":\d+/g, '"$1":0')
  .replace(/"node_id":"[^"]*"/g, '"node_id":"N"')
  .replace(/"(created_at|updated_at|published_at|submitted_at)":"[^"]*"/g, '"$1":"T"')
  .replace(/\/(releases|assets|comments|pulls|reviews)\/\d+/g, "/$1/0")
  .replace(/#(discussion_r|pullrequestreview-)\d+/g, "#$10")
  .replace(/f160-(base|plain)(-\d+)?/g, "f160-X");
// F160_TRY names a retried `base` (and the `plain` it pairs with), so its tags are new: a tag a try made stays taken.
const TRY = process.env.F160_TRY ? `-${process.env.F160_TRY}` : "";
const authorOf = (b) => b?.author ?? b?.uploader ?? b?.user;
const isBot = (u) => u?.login === BOT_LOGIN && u?.type === "Bot";
const who = (b) => JSON.stringify(authorOf(b) === null ? null : { login: authorOf(b)?.login, type: authorOf(b)?.type });

// A user's writes and reads, the same requests in `base` and `plain`; `tag` names this run's objects.
const userRequests = async (s, tag) => {
  const rel = await raw("POST", `${V3}/releases`, admin, { tag_name: `f160-${tag}`, name: `f160-${tag}`, body: "b", target_commitish: "main" });
  const up = rel.status === 201 ? await upload(rel.json.id, `f160-${tag}.txt`, admin) : { status: 0, text: "" };
  const cm = await raw("POST", `${V3}/pulls/${s.pr}/comments`, admin, { body: `f160-${tag}`, commit_id: s.head, path: "f.txt", line: 1, side: "RIGHT" });
  return { tag: `f160-${tag}`, rel: rel.status === 201 ? rel.json.id : null, asset: up.json?.id ?? null, comment: cm.json?.id ?? null,
    writes: { release: [rel.status, mask(rel.text)], upload: [up.status, mask(up.text)], comment: [cm.status, mask(cm.text)] } };
};
const userReads = async (s, ids) => {
  const out = {};
  // `GET releases` and `releases/{id}/assets` are not served on main (404, F166); a release's `assets` rides its own GET.
  for (const [k, p] of [["release", `${V3}/releases/${ids.rel}`],
    ["asset", `${V3}/releases/assets/${ids.asset}`], ["comments", `${V3}/pulls/${s.pr}/comments`], ["reviews", `${V3}/pulls/${s.pr}/reviews`],
    ["release graphql", null]]) {
    if (p) { const r = await raw("GET", p, admin); out[k] = [r.status, r.text]; continue; }
    const g = await raw("POST", "/api/graphql", admin, { query: `query { repository(owner: "${OWNER}", name: "${name}") {
      release(tagName: "${ids.tag ?? `f160-base${TRY}`}") { name author { login } } } }` });
    out[k] = [g.status, g.text];
  }
  return out;
};

if (line === "repo") {
  const made = await api("POST", `/api/v3/orgs/${OWNER}/repos`, admin, { name, private: true, auto_init: true });
  check(made.status === 201, "the row's repository is created", made.status);
  if (made.status !== 201) verdict();
  const g = new Git(R).as(admin);
  for (let i = 0; !g.clone().ok; i++) { if (i > 10) throw new Error("clone"); await sleep(3000); }
  g.run(["checkout", "-q", "-b", "f"]);
  writeFileSync(join(g.wt, "f.txt"), "f160\nsecond\nthird\n");
  g.run(["add", "-A"]); g.run(["commit", "-q", "-m", "f"]);
  check(g.run(["push", "-q", "origin", "HEAD:refs/heads/f"]).ok, "branch f pushed");
  const repoId = (await gql(`query { repository(owner: "${OWNER}", name: "${name}") { id } }`))?.data?.repository?.id;
  const pr = await gql("mutation($i: CreatePullRequestInput!) { createPullRequest(input: $i) { pullRequest { number headRefOid } } }",
    { i: { repositoryId: repoId, baseRefName: "main", headRefName: "f", title: "f160 A", body: "a" } });
  const p = pr?.data?.createPullRequest?.pullRequest;
  const s = { pr: p?.number, head: p?.headRefOid };
  ev({ seeded: s });
  check(!!s.pr && /^[0-9a-f]{40}$/.test(s.head ?? ""), "pull request A is open with its head", pr);
  // m3-ci must be a plain Bot, not an `AgentApp` (an agent may not create releases): `repo` saves the live flag and
  // removes it, and `delete` puts it back as it was.
  const flags = (await api("GET", "/api/graftyard/v1/agents/apps", admin)).body ?? [];
  const flag = Array.isArray(flags) ? flags.find((a) => a.app_id === state.app) ?? null : null;
  ev({ m3ci_agent_flag_before: flag });
  if (flag) check((await api("DELETE", `/api/graftyard/v1/agents/apps/${state.app}`, admin)).status === 204, "m3-ci's AgentApp flag is removed for the row");
  const t = await appToken();
  ev({ m3ci_permissions: t.permissions });
  check(t.permissions?.contents === "write" && t.permissions?.pull_requests === "write",
    "m3-ci's installation holds contents and pull_requests write (release, upload and review comment need them)", t.permissions);
  save({ ...s, flag });
} else if (line === "base") {
  // Before the edge day (32.38, 18.11 and 32.17 off), as main answers.
  const s = S();
  const u = await userRequests(s, `base${TRY}`);
  check(u.writes.release[0] === 201 && u.writes.upload[0] === 201 && u.writes.comment[0] === 201,
    "base: a user's release create, upload and review comment answer 201", [u.writes.release[0], u.writes.upload[0], u.writes.comment[0]]);
  // The App's commands as the live install authors them. F160_LIVE=1 (the combined day, 32.38 already on): by the bot,
  // and the upload refused 403 at the edge's gate until F163 ships. Otherwise as main before 32.38: by no one.
  const live = process.env.F160_LIVE === "1";
  const authored = (u) => (live ? isBot(u) : u === null);
  const app = (await appToken()).token;
  const rel = await raw("POST", `${V3}/releases`, app, { tag_name: `f160-app-base${TRY}`, name: "app base", target_commitish: "main" });
  check(rel.status === 201 && authored(rel.json?.author), `base: the App's release create is 201 with author ${live ? "m3-ci[bot]" : "null, as on main"}`, [rel.status, who(rel.json)]);
  const up = rel.status === 201 ? await upload(rel.json.id, "app-base.txt", app) : { status: 0 };
  ev({ base_app_upload: up.status, message: up.json?.message });
  if (live) check(up.status === 403 && up.json?.message === "Resource not accessible by integration", "base: the App's upload is refused 403 at the edge's gate (F163 not yet live)", [up.status, up.json?.message]);
  const cm = await raw("POST", `${V3}/pulls/${s.pr}/comments`, app, { body: "app base", commit_id: s.head, path: "f.txt", line: 2, side: "RIGHT" });
  check(cm.status === 201 && authored(cm.json?.user), `base: the App's review comment is 201 with user ${live ? "m3-ci[bot]" : "null, as on main"}`, [cm.status, who(cm.json)]);
  // Read last, so the pull request's comments and reviews hold everything `base` wrote.
  const reads = await userReads(s, u);
  check(Object.values(reads).every(([st]) => st === 200), "base: the reads of the user's objects answer 200", Object.fromEntries(Object.entries(reads).map(([k, v]) => [k, v[0]])));
  save({ ...s, base: { tag: u.tag, rel: u.rel, asset: u.asset, comment: u.comment, writes: u.writes, reads }, appBase: { rel: rel.json?.id, comment: cm.json?.id, upload: up.status, author: who(rel.json), user: who(cm.json) } });
} else if (line === "plain") {
  // After the change under test: a plain client sees what it saw before, byte for byte.
  // F160_BASE names an earlier row's saved state (r2 after r1's repository was deleted): that row's pre-day replies are
  // the baseline. Only single-object replies compare across rows: the user's release, upload and comment writes, and
  // the reads of that release, asset and GraphQL release, with the row's repository name and commit ids masked too.
  // The pull request's comment and review lists held other rows' entries, so they compare only within one row.
  const s = S(), cross = !!process.env.F160_BASE;
  const b = (cross ? JSON.parse(readFileSync(process.env.F160_BASE, "utf8")) : s).base;
  const same = cross ? (x) => mask(x).replace(/f160-r\d+/g, "f160-rN")
    .replace(/"(sha|commit_id|original_commit_id|target_commitish)":"[0-9a-f]{40}"/g, '"$1":"S"') : (x) => x;
  // Within one row the reads come first, before `plain` adds its own comment to the pull request's lists (r3's first
  // `plain`); across rows they read the objects `plain` itself writes.
  let u, reads;
  if (cross) { u = await userRequests(s, `plain${TRY}`); reads = await userReads(s, u); }
  else { reads = await userReads(s, { tag: "f160-base", ...b }); u = await userRequests(s, `plain${TRY}`); }
  for (const [k, [st, text]] of Object.entries(reads)) {
    if (cross && (k === "comments" || k === "reviews")) continue;
    // F160_PRIOR=1: an earlier `plain` of this row already added entries to the lists, so each of base's entries must
    // read byte-identical by id, and nothing else in the list but entries by m3-admin whose body names a `plain`.
    if (process.env.F160_PRIOR === "1" && (k === "comments" || k === "reviews")) {
      const was = JSON.parse(b.reads[k][1]), now = JSON.parse(text);
      const ids = new Set(was.map((x) => x.id));
      const kept = was.every((x) => JSON.stringify(now.find((n) => n.id === x.id)) === JSON.stringify(x));
      const extra = now.filter((n) => !ids.has(n.id));
      const ours = extra.every((n) => n.user?.login === "m3-admin" && (k === "reviews" || /^f160-plain/.test(n.body ?? "")));
      check(st === b.reads[k][0] && kept && ours, `plain: base's ${k} entries are byte-identical by id (only plain's own added)`,
        { kept, extra: extra.map((n) => [n.id, n.user?.login, n.body]) });
      continue;
    }
    check(st === b.reads[k][0] && same(text) === same(b.reads[k][1]), `plain: the read of base's ${k} is byte-identical${cross ? " (masked, across rows)" : ""}`,
      { before: same(b.reads[k][1]).slice(0, 200), after: same(text).slice(0, 200) });
  }
  for (const k of ["release", "upload", "comment"]) {
    const [st, text] = u.writes[k], [bst, btext] = b.writes[k];
    check(st === bst && same(text) === same(btext), `plain: a user's ${k} reply equals base's (masked ids, numbers, times, names)`,
      { before: same(btext).slice(0, 240), after: same(text).slice(0, 240) });
  }
  // The App's commands from `base` keep the author they committed with (within one row only): null before 32.38,
  // the bot after.
  if (s.appBase) {
    const ar = await api("GET", `${V3}/releases/${s.appBase.rel}`, admin);
    const cs = (await api("GET", `${V3}/pulls/${s.pr}/comments`, admin)).body;
    const ac = Array.isArray(cs) ? cs.find((c) => c.id === s.appBase.comment) : null;
    const was = [s.appBase.author ?? "null", s.appBase.user ?? "null"];
    check(who(ar.body) === was[0] && who(ac) === was[1], "plain: the App's release and comment from base keep the authors they committed with", { was, now: [who(ar.body), who(ac)] });
  }
} else if (line === "app") {
  // After the edge day enabled 32.38: each write's 201 names the bot, and so does each REST read of it.
  const s = S(), app = (await appToken()).token;
  const rel = await raw("POST", `${V3}/releases`, app, { tag_name: "f160-app", name: "by app", body: "b", target_commitish: "main" });
  check(rel.status === 201 && isBot(rel.json?.author), "app: the App's release create is 201, author m3-ci[bot] type Bot", [rel.status, who(rel.json)]);
  const rid = rel.json?.id;
  // F160_NO_UPLOAD=1 runs the row on a main without F163, whose edge refuses every App's upload 403 before `decide`.
  const upOn = process.env.F160_NO_UPLOAD !== "1";
  if (upOn) {
    const up = rid ? await upload(rid, "by-app.txt", app) : { status: 0 };
    check(up.status === 201 && isBot(up.json?.uploader), "app: the App's asset upload is 201, uploader m3-ci[bot] type Bot",
      [up.status, up.json?.message ?? who(up.json)]);
  } else ev({ skipped: "the App's upload (F160_NO_UPLOAD: the main has no F163)" });
  const cm = await raw("POST", `${V3}/pulls/${s.pr}/comments`, app, { body: "by app", commit_id: s.head, path: "f.txt", line: 3, side: "RIGHT" });
  check(cm.status === 201 && isBot(cm.json?.user), "app: the App's review comment is 201, user m3-ci[bot] type Bot", [cm.status, who(cm.json)]);
  if (rid) {
    const gr = await api("GET", `${V3}/releases/${rid}`, admin);
    check(gr.status === 200 && isBot(gr.body?.author), "app: GET releases/{id} names the bot", [gr.status, who(gr.body)]);
    const asset = upOn ? gr.body?.assets?.find((a) => a.name === "by-app.txt") : null;
    if (upOn) check(isBot(asset?.uploader), "app: GET releases/{id}'s assets name the bot as uploader", who(asset));
    if (asset) {
      const g1 = await api("GET", `${V3}/releases/assets/${asset.id}`, admin);
      check(g1.status === 200 && isBot(g1.body?.uploader), "app: GET releases/assets/{id} names the bot", [g1.status, who(g1.body)]);
    }
  }
  const comments = (await api("GET", `${V3}/pulls/${s.pr}/comments`, admin)).body ?? [];
  const c = comments.find((x) => x.id === cm.json?.id);
  check(isBot(c?.user), "app: GET pulls/{n}/comments names the bot", who(c));
  const reviews = (await api("GET", `${V3}/pulls/${s.pr}/reviews`, admin)).body ?? [];
  const rv = reviews.find((x) => x.id === cm.json?.pull_request_review_id);
  check(isBot(rv?.user), "app: GET pulls/{n}/reviews names the bot on the comment's review", who(rv));
  // The base objects keep their authors: the user's release and the App's null.
  if (s.base && s.appBase) {
    const ub = await api("GET", `${V3}/releases/${s.base.rel}`, admin), ab = await api("GET", `${V3}/releases/${s.appBase.rel}`, admin);
    check(ub.body?.author?.type === "User" && who(ab.body) === (s.appBase.author ?? "null"),
      "app: base's user release names its user and the App's base release keeps its author", [who(ub.body), who(ab.body)]);
  }
} else if (line === "smoke") {
  const smoke = `${name}-smoke`;
  const made = await api("POST", `/api/v3/orgs/${OWNER}/repos`, admin, { name: smoke, private: true, auto_init: true });
  check(made.status === 201 && made.body?.full_name === `${OWNER}/${smoke}`, "smoke: a repository create answers 201 (18.11, 32.17)", [made.status, made.body?.message]);
  const got = await api("GET", `/api/v3/repos/${OWNER}/${smoke}`, admin);
  check(got.status === 200 && got.body?.default_branch === "main", "smoke: the new repository reads back 200 with branch main", [got.status, got.body?.default_branch]);
  const del = await api("DELETE", `/api/v3/repos/${OWNER}/${smoke}`, admin);
  check(del.status === 204, "smoke: the new repository is deleted", del.status);
} else if (line === "delete") {
  ev({ delete: R, status: (await api("DELETE", V3, admin)).status });
  let flag = null; try { flag = S().flag; } catch {}
  if (flag) {
    const put = await api("PUT", `/api/graftyard/v1/agents/apps/${state.app}`, admin, { kind: flag.kind, confine: flag.confine });
    const now = ((await api("GET", "/api/graftyard/v1/agents/apps", admin)).body ?? []).find((a) => a.app_id === state.app) ?? null;
    ev({ m3ci_agent_flag_restored: put.status, now });
    if (JSON.stringify(now) !== JSON.stringify(flag)) { console.log("FLAG NOT RESTORED"); process.exitCode = 1; }
  }
} else {
  console.error("line: repo base plain app smoke delete");
  process.exit(2);
}
if (line !== "delete") verdict();
