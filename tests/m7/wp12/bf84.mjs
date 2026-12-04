// BF-84 on graft-m2b (build/BUILD-PLAN.md, M7-WP12; tests/m7/results/bf84.md). Drives the product edge as the m2b
// owner (7000001, `tokens.txt` line 1) on its own repository `m2b/bf84` (repo:65541, the only chain the sites'
// `GRAFTYARD_GC_CHAINS` lets GC run on), and the bed routes behind the bed token. Each phase prints JSON lines on
// stdout and keeps what later phases need in $BF84_HOME/state.json; token values stay in files and are never printed.
//
//   GRAFT_EDGE=... BED_TOKEN_FILE=~/.graft-m2b/bed.token node tests/m7/wp12/bf84.mjs <phase> [args]
//
// Phases:
//   windows          the GC window hook on repo:65541: cruft keep, ref_log keep, consumed keep and the run cadence
//                    (BF84_WIN_MS, default 10 min each; every 2 min)
//   push             a fresh history of 1,000 blobs (one stored pack over 1 MiB) pushed to `refs/heads/doomed`,
//                    with a small `main`; records the doomed objects and the pack ids the leader's log names
//   asset            a release with one 50 MB asset (random bytes), then the asset deleted; records its oid
//   forcepush        `doomed` deleted: the 1,000 objects are unreachable from here on
//   watch            one sample: the leader's gc read (runs, keep, expired), every bucket's HEAD of the doomed
//                    packs and the asset's blob, and whether the doomed objects still fetch; with each window's age
//   probe            one sample of every site's bucket probe (/_bed/probe)
//   fault <site> <ms> | faultoff   site N's bucket fails for ms (/_bed/fault?chains=bucket); off clears it
//   f237 <phase>     F237: the BF-85 user `bf85-bfuser` (suspended at BF-85's teardown) unsuspended, its token's
//                    GET /user before, a site admin's delete, GET /user after READ_CACHE (401 expected), the undelete,
//                    GET /user again (200 expected); then suspended again
//   load <secs> <rps>  reads of m2b/bf84 at about rps for secs through the edge (TRAFFIC journey 'read')
//   learners         repo:65541's leader config: voters and learners
//   page             trips a PAGE from graft-ops' executor: see bf84.md (a Rotate the view refuses)
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync, rmSync } from "node:fs";

const [phase, ...args] = process.argv.slice(2);
const EDGE = process.env.GRAFT_EDGE;
if (!EDGE || !phase) throw new Error("usage: GRAFT_EDGE=.. node bf84.mjs <phase>");
const HOME = process.env.BF84_HOME ?? `${process.env.HOME}/.graft-m2b/bf84`;
const BED = readFileSync(process.env.BED_TOKEN_FILE ?? `${process.env.HOME}/.graft-m2b/bed.token`, "utf8").trim();
const OWNER_TOKEN = readFileSync(`${process.env.HOME}/.graft-m2b/tokens.txt`, "utf8").split("\n")[0].split(" ")[0];
const REPO = 65541, OWNER = "m2b", NAME = "bf84";
const WIN = Number(process.env.BF84_WIN_MS ?? 600_000);
mkdirSync(HOME, { recursive: true, mode: 0o700 });
const statePath = `${HOME}/state.json`;
const state = existsSync(statePath) ? JSON.parse(readFileSync(statePath, "utf8")) : {};
const save = () => writeFileSync(statePath, JSON.stringify(state, null, 2));
const out = (o) => console.log(JSON.stringify({ at: new Date().toISOString(), ...o }));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function bed(path, body, method = body === undefined ? "GET" : "POST") {
  const r = await fetch(`${EDGE}${path}`, {
    method, headers: { "x-bed-token": BED, "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body), signal: AbortSignal.timeout(180_000),
  });
  const t = await r.text();
  try { return { status: r.status, json: JSON.parse(t) }; } catch { return { status: r.status, text: t.slice(0, 400) }; }
}
async function api(token, method, path, body, extra = {}) {
  const headers = { accept: "application/vnd.github+json", ...extra };
  if (token) headers.authorization = `token ${token}`;
  if (body !== undefined && !(body instanceof Uint8Array)) headers["content-type"] = "application/json";
  const r = await fetch(EDGE + path, { method, headers, body: body === undefined ? undefined : body instanceof Uint8Array ? body : JSON.stringify(body), signal: AbortSignal.timeout(300_000) });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text: text.slice(0, 300) };
}
const remote = () => {
  const u = new URL(`${EDGE}/${OWNER}/${NAME}.git`);
  u.username = "x"; u.password = OWNER_TOKEN;
  return u.toString();
};
const git = (dir, ...a) => execFileSync("git", ["-C", dir, ...a], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], maxBuffer: 1 << 28, timeout: 600_000 });

// The leader's `ranges` read: its `gc` (`graftyard_git::gc::read`).
async function gcRead() {
  const r = await bed("/_bed/identity", { chain: `repo:${REPO}`, read: { ranges: true } });
  return r.json?.value?.gc ?? null;
}

const phases = {
  async windows() {
    const w = { cruft_keep_ms: WIN, ref_log_keep_ms: WIN, consumed_keep_ms: WIN, every_ms: Number(process.env.BF84_EVERY_MS ?? 120_000) };
    // The hook is a member route of the repository's leader: `/_bed/record` takes events; the window hook takes
    // `{"gcWindows": ..}` on `/bench_seed`, reached the same way through the identity bed route's chain call.
    const r = await bed(`/_bed/gc_windows?repo=${REPO}`, w);
    state.windows = { ...w, set: Date.now(), answer: r.json ?? r.text };
    save();
    out({ phase: "windows", windows: w, status: r.status, answer: r.json ?? r.text });
  },

  async push() {
    const dir = `${HOME}/work`;
    rmSync(dir, { recursive: true, force: true });
    mkdirSync(dir, { recursive: true });
    execFileSync("git", ["init", "-q", "-b", "main", dir]);
    git(dir, "config", "user.email", "bf84@m2b.example"); git(dir, "config", "user.name", "bf84");
    writeFileSync(`${dir}/README`, "BF-84\n");
    git(dir, "add", "README"); git(dir, "commit", "-qm", "main");
    // 1,000 blobs of 2 KiB random bytes each, under one tree on `doomed`: 1,000 blobs + 1 tree + 1 commit, about 2 MB
    // packed, so the push is a stored pack (over INLINE_MAX, 1 MiB).
    git(dir, "checkout", "-q", "-b", "doomed");
    mkdirSync(`${dir}/d`);
    for (let i = 0; i < 1000; i++) writeFileSync(`${dir}/d/${String(i).padStart(4, "0")}`, randomBytes(2048));
    git(dir, "add", "d"); git(dir, "commit", "-qm", "doomed: 1,000 blobs");
    const doomedCommit = git(dir, "rev-parse", "HEAD").trim();
    const blobs = git(dir, "ls-tree", "-r", "--object-only", "HEAD", "d").trim().split("\n");
    const t0 = Date.now();
    const p1 = execFileSync("git", ["-C", dir, "-c", "http.postBuffer=524288000", "push", remote(), "main", "doomed"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], timeout: 600_000 });
    const ms = Date.now() - t0;
    // The packs the leader's log names, from index 1: the doomed pack is the stored one of the newest entries.
    const m = await bed(`/_bed/markers?repo=${REPO}&index=1`);
    state.push = { doomedCommit, blobs: blobs.length, sample: blobs.slice(0, 5), packs: m.json, at: t0 };
    save();
    out({ phase: "push", ms, doomedCommit, objects: blobs.length + 2, stored: m.json, git: p1.trim().slice(-200) });
  },

  async asset() {
    const rel = await api(OWNER_TOKEN, "POST", `/api/v3/repos/${OWNER}/${NAME}/releases`, { tag_name: "bf84-v1", target_commitish: "main", name: "bf84" });
    const id = rel.json?.id;
    if (!id) return out({ phase: "asset", release: rel.status, body: rel.text });
    const bytes = randomBytes(50 * 1000 * 1000);
    const oid = createHash("sha256").update(bytes).digest("hex");
    const up = await api(OWNER_TOKEN, "POST", `/api/uploads/repos/${OWNER}/${NAME}/releases/${id}/assets?name=bf84.bin`, new Uint8Array(bytes), { "content-type": "application/octet-stream" });
    const aid = up.json?.id;
    const del = aid ? await api(OWNER_TOKEN, "DELETE", `/api/v3/repos/${OWNER}/${NAME}/releases/assets/${aid}`) : null;
    state.asset = { release: id, asset: aid, oid, bytes: bytes.length, uploaded: up.status, deleted: del?.status, deletedAt: Date.now() };
    save();
    out({ phase: "asset", release: rel.status, upload: up.status, asset: aid, deleted: del?.status, oid: oid.slice(0, 16), body: up.status >= 300 ? up.text : undefined });
  },

  async forcepush() {
    const dir = `${HOME}/work`;
    const t0 = Date.now();
    const r = execFileSync("git", ["-C", dir, "push", remote(), ":doomed"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 });
    state.forcepush = { at: t0 };
    save();
    out({ phase: "forcepush", ms: Date.now() - t0, git: r.trim().slice(-200) });
  },

  async watch() {
    const gc = await gcRead();
    const ids = (state.push?.packs ?? []).map((p) => p.id);
    const heads = ids.length ? await bed(`/_bed/heads?repo=${REPO}`, { ids }) : { json: [] };
    const held = (heads.json ?? []).map((h) => ({ id: h.id.slice(-8), buckets: h.buckets.map((b) => `${b.site}:${b.pack ? "P" : "-"}${b.marker ? "M" : "-"}`).join(" ") }));
    // The asset's blob in each bucket: `blob/<repo>/<oid>` and its marker, by the R2 listing (the account token).
    const blob = [];
    if (state.asset?.oid) {
      for (const b of ["a", "b", "c"]) {
        const u = `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets/graft-m2b-site-${b}-packs/objects?prefix=${encodeURIComponent(`blob/${REPO}/`)}&per_page=100`;
        const r = await fetch(u, { headers: { authorization: `Bearer ${process.env.CLOUDFLARE_API_TOKEN}` } }).then((r) => r.json());
        blob.push(`${b}:${(r.result ?? []).some((o) => o.key.endsWith(state.asset.oid)) ? "B" : "-"}`);
      }
    }
    // Whether a doomed blob still fetches by id (allowReachableSHA1InWant is on; an unreachable one is refused).
    let fetchable = null;
    if (state.push?.sample?.length) {
      const dir = `${HOME}/probe-fetch`;
      rmSync(dir, { recursive: true, force: true });
      execFileSync("git", ["init", "-q", dir]);
      try { git(dir, "fetch", "-q", "--depth=1", remote(), state.push.sample[0]); fetchable = true; } catch (e) { fetchable = String(e.stderr ?? e).split("\n").find((l) => /fatal|error/.test(l))?.slice(0, 120) ?? false; }
    }
    const now = Date.now();
    const age = (t) => (t ? Math.round((now - t) / 1000) : null);
    out({ phase: "watch", since_forcepush_s: age(state.forcepush?.at), since_asset_delete_s: age(state.asset?.deletedAt),
      gc: gc && { runs: gc.runs.map((r) => ({ i: r.index, at: new Date(r.at).toISOString().slice(11, 19), keep: r.keep.length, consumed: r.consumed.length, covered: r.covered })), keep: gc.keep.length, expired: gc.expired, windows: gc.windows },
      packs: held, blob, fetchable });
  },

  async probe() {
    const r = await bed("/_bed/probe");
    out({ phase: "probe", now: r.json?.now, sites: (r.json?.sites ?? []).map((s) => ({ site: s.site, failed: s.probe?.failed, streak: s.probe?.streak, at: s.probe?.at, since: s.probe?.since, why: s.probe?.why })) });
  },
  async fault() {
    const [site, ms] = args;
    const r = await bed(`/_bed/fault?site=${site}&chains=bucket&for_ms=${ms}`, undefined, "GET");
    out({ phase: "fault", site: Number(site), for_ms: Number(ms), now: r.json?.now, plan: r.json?.plan, set: (r.json?.sites ?? []).map((s) => s.site) });
  },
  async faultoff() {
    const r = await bed("/_bed/fault?off=1", undefined, "GET");
    out({ phase: "faultoff", now: r.json?.now, plan: r.json?.plan });
  },

  async load() {
    const [secs, rps] = args.map(Number);
    const end = Date.now() + secs * 1000;
    let n = 0, bad = 0, statuses = {};
    const one = async () => {
      const r = await fetch(`${EDGE}/api/v3/repos/${OWNER}/${NAME}`, { headers: { authorization: `token ${OWNER_TOKEN}` } }).catch(() => null);
      n++; const s = r?.status ?? 0; statuses[s] = (statuses[s] ?? 0) + 1; if (!r || s >= 500) bad++;
      await r?.arrayBuffer().catch(() => {});
    };
    while (Date.now() < end) {
      const t = Date.now();
      await Promise.all(Array.from({ length: rps }, one));
      const left = 1000 - (Date.now() - t);
      if (left > 0) await sleep(left);
    }
    out({ phase: "load", secs, rps, sent: n, bad, statuses });
  },

  async learners() {
    const r = await bed("/_bed/identity", { chain: `repo:${REPO}`, read: { probe: true }, config: true });
    out({ phase: "learners", config: r.json?.config });
  },
};
if (!phases[phase]) throw new Error(`phase: ${Object.keys(phases).join(" ")}`);
await phases[phase]();
