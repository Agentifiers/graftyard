// F280's residency cases on graft-m2b (`tests/m7/results/f280-residency-hosted-plan.md`, "What the row measures"):
// cases 1 to 4, controls c1 to c3, and the bucket line, each judged by its reply and by state read back. Appends one
// JSON row per check to <raw>/cases.jsonl and prints `VERDICT PASS|FAIL <why>`. Reads tokens from <out>/<login>.pat and
// never prints them; R2 is listed through the REST API under CLOUDFLARE_API_TOKEN, sent only in a header.
//   node tests/m7/f280/cases.mjs <edge url> <out dir> <raw dir>
import { appendFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { tmpdir } from "node:os";
import { join } from "node:path";

// The logins' prefix and account ids' base: f280 and 7928000 for the first row, a fresh pair for a rerun.
const P = process.env.P ?? "f280";
const IDS = Number(process.env.IDS ?? 7928000);

const [EDGE, OUT, RAW] = process.argv.slice(2);
const seed = JSON.parse(readFileSync(`${OUT}/seed.json`, "utf8"));
const TRI = readFileSync(`${OUT}/${P}tri.pat`, "utf8").trim();
// The controls' forker: f280tri2, or f280tri3 for a second try (r1: f280tri2's forks stuck with no group config).
const FK = process.env.FORKER ?? `${P}tri2`;
const TRI2 = readFileSync(`${OUT}/${FK}.pat`, "utf8").trim();
const SITES = JSON.parse(readFileSync(`${process.env.HOME}/.graft-m2b/sites.json`, "utf8"));
const WITNESS = 0, FULL = [1, 2]; // EU2W = sites [1, 2, 0], home 1
const rows = join(RAW, "cases.jsonl");
const fails = [];
const sleep = (ms) => new Promise((ok) => setTimeout(ok, ms));
const ev = (v) => { const r = { t: new Date().toISOString(), ...v }; appendFileSync(rows, JSON.stringify(r) + "\n"); console.log(JSON.stringify(r)); };
const check = (what, ok, detail = {}) => { ev({ check: what, ok, ...detail }); if (!ok) fails.push(what); };
const short = (b) => (typeof b === "string" ? b : JSON.stringify(b ?? null)).slice(0, 300);

async function api(method, path, tok, body) {
  for (let i = 0; ; i++) {
    try {
      const r = await fetch(`${EDGE}${path}`, {
        method, signal: AbortSignal.timeout(120_000),
        headers: { accept: "application/vnd.github+json", "user-agent": "graftyard-f280/1", authorization: `token ${tok}`,
          ...(body ? { "content-type": "application/json" } : {}) },
        body: body ? JSON.stringify(body) : undefined,
      });
      const t = await r.text();
      let b; try { b = t ? JSON.parse(t) : null; } catch { b = t.slice(0, 300); }
      return { status: r.status, body: b };
    } catch (e) { if (i >= 2) throw e; await sleep(2000); }
  }
}
const repoGet = (full, tok = TRI) => api("GET", `/api/v3/repos/${full}`, tok);
const residency = (b) => /residency/i.test(short(b));

// git with a credential helper reading a 0600 file in a scratch directory.
function gitIn(tok) {
  const dir = mkdtempSync(join(tmpdir(), "f280c-"));
  writeFileSync(join(dir, "tok"), tok, { mode: 0o600 });
  writeFileSync(join(dir, "cred.sh"), `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${join(dir, "tok")}")"\n`, { mode: 0o700 });
  const run = (args, cwd = dir) => execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${join(dir, "cred.sh")}`,
    "-c", "user.name=f280", "-c", "user.email=f280@x", ...args],
  { cwd, env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 }).toString();
  return { dir, run, done: () => rmSync(dir, { recursive: true, force: true }) };
}
function lsRemote(full, tok = TRI) {
  const g = gitIn(tok);
  try {
    return Object.fromEntries(g.run(["ls-remote", `${EDGE}/${full}.git`]).trim().split("\n").filter(Boolean)
      .map((l) => l.split("\t").reverse()).filter(([n]) => n.startsWith("refs/heads/") || n.startsWith("refs/tags/")));
  } catch (e) { return { error: String(e.stderr ?? e).split("\n").find((l) => l.startsWith("remote:")) ?? "git failed" }; } finally { g.done(); }
}
// A new commit on `branch` of `full`, from its current tip, with `bytes` of random data.
function pushCommit(full, tok, branch, bytes, from = "main") {
  const g = gitIn(tok);
  try {
    const wt = join(g.dir, "wt");
    g.run(["clone", "-q", "--branch", from, `${EDGE}/${full}.git`, wt]);
    writeFileSync(join(wt, `f280-${Date.now()}.bin`), randomBytes(bytes));
    g.run(["add", "-A"], wt); g.run(["commit", "-q", "-m", `f280 ${branch}`], wt);
    g.run(["push", "-q", "origin", `HEAD:refs/heads/${branch}`], wt);
    return g.run(["rev-parse", "HEAD"], wt).trim();
  } finally { g.done(); }
}

async function r2list(bucket, prefix) {
  const keys = [];
  let cursor = null;
  for (;;) {
    const u = `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets/${bucket}/objects?prefix=${encodeURIComponent(prefix)}&per_page=1000${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ""}`;
    const v = await (await fetch(u, { headers: { authorization: `Bearer ${process.env.CLOUDFLARE_API_TOKEN}` } })).json();
    if (!v.success) throw new Error(`r2 list ${bucket} ${prefix}: ${JSON.stringify(v.errors)}`);
    keys.push(...v.result.map((o) => o.key));
    cursor = v.result_info?.cursor;
    if (!v.result_info?.is_truncated || !cursor) return keys;
  }
}

// Waits for a repository to answer 200 with at least one branch (its chain's Genesis committed).
async function ready(full, tok, ms = 120_000) {
  const t0 = Date.now();
  for (let again = 0; ; ) {
    const r = await repoGet(full, tok);
    const b = r.status === 200 ? await api("GET", `/api/v3/repos/${full}/branches?per_page=100`, tok) : null;
    if (r.status === 200 && Array.isArray(b?.body) && b.body.length > 0) return { ...r, ms: Date.now() - t0 };
    if (Date.now() - t0 > ms) { if (again++) return { ...r, ms: Date.now() - t0, notReady: true }; await sleep(5000); continue; }
    await sleep(3000);
  }
}

const id = (full) => seed.repos[full]?.id;
const SKIP = new Set((process.env.SKIP ?? "").split(",").filter(Boolean));
const run = (k) => !SKIP.has(k);
// Case 3's resident org: f280eu, or f280eu2 for a second try (r1: f280eu/r stuck with no group config).
const FO = process.env.FORK_ORG ?? `${P}eu`;

// ---- case 1: a Tri root into the resident org ----
if (run("1")) {
  const r = await api("POST", `/api/v3/repos/${P}tri/r/transfer`, TRI, { new_owner: `${P}eu` });
  const after = await repoGet(`${P}tri/r`);
  const there = await repoGet(`${FO}/r`);
  check(`1 transfer ${P}tri/r into ${P}eu: 422 naming residency`, r.status === 422 && residency(r.body), { status: r.status, body: short(r.body) });
  check(`1 ${P}tri/r still resolves to the same id`, after.status === 200 && after.body?.id === id(`${P}tri/r`), { status: after.status, id: after.body?.id });
  check(`1 ${P}eu holds no r`, there.status === 404, { status: there.status });
}
// ---- case 2: the resident root out of its residency ----
if (run("2")) {
  const r = await api("POST", `/api/v3/repos/${P}eu/home/transfer`, TRI, { new_owner: `${P}tri` });
  const after = await repoGet(`${P}eu/home`);
  const there = await repoGet(`${P}tri/home`);
  check(`2 transfer ${P}eu/home to ${P}tri: 422 naming residency`, r.status === 422 && residency(r.body), { status: r.status, body: short(r.body) });
  check(`2 ${P}eu/home unchanged`, after.status === 200 && after.body?.id === id(`${P}eu/home`) && after.body?.owner?.login === `${P}eu`, { status: after.status, id: after.body?.id });
  check(`2 ${P}tri holds no home`, there.status === 404, { status: there.status });
}
// ---- c1: inside one residency ----
if (run("c1")) {
  const r = await api("POST", `/api/v3/repos/${P}eu/a/transfer`, TRI, { new_owner: `${P}eu2` });
  let moved = null;
  const t0 = Date.now();
  while (Date.now() - t0 < 120_000) {
    moved = await repoGet(`${P}eu2/a`);
    if (moved.status === 200) break;
    await sleep(3000);
  }
  const old = await api("GET", `/api/v3/repos/${P}eu/a`, TRI);
  check(`c1 transfer ${P}eu/a to ${P}eu2: 202`, r.status === 202, { status: r.status, body: short(r.body) });
  check(`c1 ${P}eu2/a resolves to the same id`, moved?.status === 200 && moved.body?.id === id(`${P}eu/a`), { status: moved?.status, id: moved?.body?.id, ms: Date.now() - t0 });
  check("c1 the old name redirects", [200, 301].includes(old.status) && old.body?.id === id(`${P}eu/a`), { status: old.status, full_name: old.body?.full_name });
}
// ---- case 3: the resident org forks an outside network ----
let forkId = process.env.FORK_ID ? Number(process.env.FORK_ID) : null;
if (run("3")) {
  const parentBefore = (await repoGet(`${P}tri/r`)).body?.forks_count;
  const parentRefs = lsRemote(`${P}tri/r`);
  const r = await api("POST", `/api/v3/repos/${P}tri/r/forks`, TRI, { organization: FO });
  check(`3 fork ${P}tri/r into ${FO}: 202`, r.status === 202, { status: r.status, body: short(r.body) });
  const f = await ready(`${FO}/r`, TRI);
  forkId = f.body?.id;
  check(`3 ${FO}/r fork:true, parent ${P}tri/r`, f.status === 200 && !f.notReady && f.body?.fork === true && f.body?.parent?.full_name === `${P}tri/r`,
    { status: f.status, fork: f.body?.fork, parent: f.body?.parent?.full_name, ms: f.ms, id: forkId });
  const list = await api("GET", `/api/v3/repos/${P}tri/r/forks?per_page=100`, TRI);
  const listed = Array.isArray(list.body) && list.body.some((x) => x.id === forkId);
  const parentAfter = (await repoGet(`${P}tri/r`)).body?.forks_count;
  check("3 not in the parent's network: unlisted, forks_count unchanged", list.status === 200 && !listed && parentAfter === parentBefore,
    { listed, forks_before: parentBefore, forks_after: parentAfter });
  const forkRefs = lsRemote(`${FO}/r`);
  check("3 the fork has the parent's branches and tags at the same ids", JSON.stringify(forkRefs) === JSON.stringify(parentRefs),
    { parent: parentRefs, fork: forkRefs });
  if (forkId) {
    const full = {};
    for (const s of FULL) full[s] = (await r2list(SITES[s].bucket, `pack/${forkId}/`)).length;
    check("3 the fork's copied pack is under its own network in both Full buckets", FULL.every((s) => full[s] > 0), { packs: full });
  }
  const tip = pushCommit(`${P}tri/r`, TRI, "main", 4096);
  await sleep(5000);
  const forkMain = lsRemote(`${FO}/r`)["refs/heads/main"];
  check("3 a push to the parent does not show in the fork", forkMain === parentRefs["refs/heads/main"] && forkMain !== tip, { parent_tip: tip, fork_main: forkMain });
}
// ---- c2: a Tri user forks the resident network ----
let c2Fork = process.env.C2_FORK ? Number(process.env.C2_FORK) : null;
if (run("c2")) {
  const r = await api("POST", `/api/v3/repos/${P}eu/home/forks`, TRI2, {});
  const f = await ready(`${FK}/home`, TRI2);
  const list = await api("GET", `/api/v3/repos/${P}eu/home/forks?per_page=100`, TRI2);
  const listed = Array.isArray(list.body) && list.body.some((x) => x.id === f.body?.id);
  check(`c2 ${FK} forks ${P}eu/home: 202, joins its network`, r.status === 202 && f.body?.fork === true && listed,
    { status: r.status, fork: f.body?.fork, parent: f.body?.parent?.full_name, listed, ms: f.ms });
  c2Fork = f.body?.id;
  // F320's second writer: the `Tri` fork owner pushes a stored pack (over INLINE_MAX) into the network, so the edge's
  // push tee places it, as well as the fork's promotion.
  if (f.status === 200 && !f.notReady) {
    const tip = pushCommit(`${FK}/home`, TRI2, `c2-${Date.now()}`, 1536 * 1024);
    ev({ c2_push: tip, fork: c2Fork });
  }
}
// ---- case 4: a pull request from the detached fork back upstream ----
if (run("4")) {
  const before = await api("GET", `/api/v3/repos/${P}tri/r/pulls?state=all&per_page=100`, TRI);
  const rest = await api("POST", `/api/v3/repos/${P}tri/r/pulls`, TRI, { head: `${FO}:main`, base: "main", title: "f280 case 4" });
  check(`4 REST pull from ${FO}:main: 422 naming residency`, rest.status === 422 && residency(rest.body), { status: rest.status, body: short(rest.body) });
  const q = "mutation($r: ID!, $h: ID!) { createPullRequest(input: {repositoryId: $r, headRepositoryId: $h, headRefName: \"main\", baseRefName: \"main\", title: \"f280 case 4 gql\"}) { pullRequest { number } } }";
  const forkNode = (await repoGet(`${FO}/r`)).body?.node_id;
  const g = await api("POST", "/api/graphql", TRI, { query: q, variables: { r: seed.repos[`${P}tri/r`].node_id, h: forkNode } });
  const errs = g.body?.errors ?? [];
  check("4 GraphQL createPullRequest: UNPROCESSABLE naming residency", g.status === 200 && errs.some((e) => e.type === "UNPROCESSABLE") && residency(errs) && !g.body?.data?.createPullRequest,
    { status: g.status, body: short(g.body) });
  const after = await api("GET", `/api/v3/repos/${P}tri/r/pulls?state=all&per_page=100`, TRI);
  check(`4 no pull request created on ${P}tri/r`, Array.isArray(after.body) && after.body.length === (before.body?.length ?? 0), { before: before.body?.length, after: after.body?.length });
}
// ---- c3: an ordinary fork and pull request ----
if (run("c3")) {
  const r = await api("POST", `/api/v3/repos/${P}tri/r/forks`, TRI2, {});
  const f = await ready(`${FK}/r`, TRI2);
  let pr = null;
  if (f.status === 200 && !f.notReady) {
    pushCommit(`${FK}/r`, TRI2, "c3", 2048);
    pr = await api("POST", `/api/v3/repos/${P}tri/r/pulls`, TRI2, { head: `${FK}:c3`, base: "main", title: "f280 c3" });
  }
  check("c3 ordinary fork 202 and pull request 201", r.status === 202 && pr?.status === 201,
    { fork: r.status, ready_ms: f.ms, pr: pr?.status, number: pr?.body?.number, body: pr?.status === 201 ? undefined : short(pr?.body) });
}
// ---- the bucket line ----
{
  pushCommit(`${P}eu/home`, TRI, `bucket-${Date.now()}`, 1536 * 1024);
  await sleep(20_000);
  const nets = { home: id(`${P}eu/home`), a: id(`${P}eu/a`), fork: forkId };
  const chains = [...Object.values(nets).filter(Boolean).flatMap((n) => [`repo:${n}`, `network:${n}`]),
    ...[`${P}eu`, `${P}eu2`].map((o) => `authz:${seed.accounts[o]}`)];
  const prefixes = [...Object.values(nets).filter(Boolean).flatMap((n) => [`pack/${n}/`, `committed/pack/${n}/`, `blob/${n}/`]),
    ...chains.flatMap((c) => [`snapshot/${c}/`, `archive/${c}/`, `inline-idx/${c}/`])];
  const by = {};
  for (const s of [WITNESS, ...FULL]) {
    by[s] = {};
    for (const p of prefixes) { const n = (await r2list(SITES[s].bucket, p)).length; if (n) by[s][p] = n; }
  }
  const witness = Object.values(by[WITNESS]).reduce((a, b) => a + b, 0);
  const homePacks = FULL.map((s) => by[s][`pack/${nets.home}/`] ?? 0);
  check("bucket line: no object of an Eu2w owner in the Witness site's bucket (enam, site 0)", witness === 0, { by_site: by });
  check(`bucket line: ${P}eu/home's packs are in both Full buckets`, homePacks.every((n) => n > 0), { weur: homePacks[0], apac: homePacks[1] });
  // c2's fork's network is `home`'s: every object under its prefixes in each of the three buckets, by key, so a
  // pack the fork's push or promotion placed shows where it went (F320).
  const net = {};
  for (const s of [WITNESS, ...FULL]) {
    net[s] = {};
    for (const p of [`pack/${nets.home}/`, `committed/pack/${nets.home}/`, `upload/${nets.home}/`]) net[s][p] = await r2list(SITES[s].bucket, p);
  }
  ev({ c2_network_by_site: Object.fromEntries(Object.entries(net).map(([s, ps]) => [s, Object.fromEntries(Object.entries(ps).map(([p, k]) => [p, k.length]))])) });
  check("bucket line: c2's network has no object in the Witness site's bucket", Object.values(net[WITNESS]).every((k) => k.length === 0), { enam: net[WITNESS] });
  if (c2Fork) {
    // Chain-keyed objects of the `Tri` fork stay with its owner (`net-root`): reported, not a gate line.
    const own = {};
    for (const s of [WITNESS, ...FULL]) {
      own[s] = 0;
      for (const p of [`snapshot/repo:${c2Fork}/`, `archive/repo:${c2Fork}/`, `inline-idx/repo:${c2Fork}/`, `blob/${c2Fork}/`]) own[s] += (await r2list(SITES[s].bucket, p)).length;
    }
    ev({ c2_fork_chain_objects_by_site: own, fork: c2Fork });
  }
  // G36, reported, not a gate line: derived caches warm only on content sites.
  const g36 = {};
  for (const s of [WITNESS, ...FULL]) {
    g36[s] = 0;
    for (const n of Object.values(nets).filter(Boolean)) for (const p of [`clone/${n}/`, `compose/${n}/`, `archive-cache/${n}/`]) g36[s] += (await r2list(SITES[s].bucket, p)).length;
  }
  ev({ g36_derived_cache_objects_by_site: g36 });
}
console.log(`VERDICT ${fails.length ? "FAIL" : "PASS"} ${fails.join("; ")}`);
process.exit(fails.length ? 1 : 0);
