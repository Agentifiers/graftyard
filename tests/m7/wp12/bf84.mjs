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
//   caches           F290: each bucket's clone-cache and archive-cache entries against the cut, and every compose/
//                    chain file read for the doomed objects (the lead's condition on the rerun); F313: the
//                    answers-cut record in each bucket
//   probe            one sample of every site's bucket probe (/_bed/probe)
//   fault <site> <ms> | faultoff   site N's bucket fails for ms (/_bed/fault?chains=bucket); off clears it
//   f237 <phase>     F237: the BF-85 user `bf85-bfuser` (suspended at BF-85's teardown) unsuspended, its token's
//                    GET /user before, a site admin's delete, GET /user after READ_CACHE (401 expected), the undelete,
//                    GET /user again (200 expected); then suspended again
//   load <secs> <rps>  reads of m2b/bf84 at about rps for secs through the edge (TRAFFIC journey 'read')
//   learners         repo:65541's leader config: voters and learners
//   ctip | ctipback  the GC-on row's compose case: 300 blobs on `main`, fetched depth-1 so the chain steps to that tip,
//                    then `main` force-pushed back to its parent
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
    // A rerun on the same repository branches from its `main`; a fresh one makes it.
    try {
      git(dir, "fetch", "-q", remote(), "main");
      git(dir, "reset", "-q", "--hard", "FETCH_HEAD");
    } catch {
      writeFileSync(`${dir}/README`, "BF-84\n");
      git(dir, "add", "README"); git(dir, "commit", "-qm", "main");
    }
    delete state.doomed;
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

  // A second doomed set for the push guard's 503 line: 400 blobs on `doomed2`, pushed and deleted at once, so the next
  // expiring `Collect` comes a ref_log keep plus a cruft keep later.
  async doomed2() {
    const dir = `${HOME}/work`;
    git(dir, "checkout", "-q", "-B", "doomed2", "main");
    mkdirSync(`${dir}/d2`, { recursive: true });
    for (let i = 0; i < 400; i++) writeFileSync(`${dir}/d2/${i}`, randomBytes(4096));
    git(dir, "add", "d2"); git(dir, "commit", "-qm", "doomed2");
    execFileSync("git", ["-C", dir, "push", remote(), "doomed2"], { stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 });
    const t0 = Date.now();
    execFileSync("git", ["-C", dir, "push", remote(), ":doomed2"], { stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 });
    git(dir, "checkout", "-q", "main");
    state.doomed2 = { at: t0, commit: git(dir, "rev-parse", "doomed2").trim() };
    save();
    out({ phase: "doomed2", deleted_at: new Date(t0).toISOString() });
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

  // One run of each site's sweeper at the edge's real clock (`/_bed/sweep?site=N&now=..`), as its cron would run it.
  async sweep() {
    const res = [];
    for (const site of [0, 1, 2]) {
      const r = await bed(`/_bed/sweep?site=${site}&now=${Date.now()}`, undefined, "POST");
      const v = r.json ?? {};
      res.push({ site, status: r.status, blobs: v.blobs, net: (v.swept ?? []).filter((s) => s.network === REPO).map((s) => ({ kinds: s.kinds, done: s.done, failed: s.failed })), err: r.json ? undefined : r.text?.slice(0, 200) });
    }
    out({ phase: "sweep", sites: res });
  },

  // Object-level proof in the buckets: every `pack/65541/*.idx` in each bucket, read through the R2 API, and how many
  // of the 1,000 doomed blobs (and the doomed tree and commit) each pack's index names.
  async objects() {
    const dir = `${HOME}/work`;
    if (!state.doomed) {
      state.doomed = git(dir, "rev-list", "--objects", state.push.doomedCommit, "--not", "main").trim().split("\n").map((l) => l.split(" ")[0]);
      save();
    }
    const doomed = new Set(state.doomed);
    const H = { authorization: `Bearer ${process.env.CLOUDFLARE_API_TOKEN}` };
    const base = `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets`;
    const per = {};
    for (const b of ["a", "b", "c"]) {
      const list = await fetch(`${base}/graft-m2b-site-${b}-packs/objects?prefix=${encodeURIComponent(`pack/${REPO}/`)}&per_page=1000`, { headers: H }).then((r) => r.json());
      const idx = (list.result ?? []).filter((o) => o.key.endsWith(".idx"));
      per[b] = [];
      for (const o of idx) {
        const buf = Buffer.from(await fetch(`${base}/graft-m2b-site-${b}-packs/objects/${encodeURIComponent(o.key)}`, { headers: H }).then((r) => r.arrayBuffer()));
        // Pack index v2: magic, version, 256 fanout entries, then the object names.
        const n = buf.readUInt32BE(8 + 255 * 4);
        let hit = 0;
        for (let i = 0; i < n; i++) if (doomed.has(buf.subarray(8 + 1024 + i * 20, 8 + 1024 + (i + 1) * 20).toString("hex"))) hit++;
        per[b].push({ pack: o.key.slice(-12, -4), objects: n, doomed: hit });
      }
    }
    out({ phase: "objects", doomed_total: doomed.size, buckets: per });
  },

  // F290's rerun: an unpinned clone through the edge, as BF-84's watch fetch was (no shard header), `--depth=1` of
  // `ref` (default `doomed` while it exists, then `main`), or with `oid` a fetch of that object by id. Counts how
  // many of the doomed objects the received objects hold, which a clone after the cut must not.
  async clone() {
    const [ref = "doomed", oid] = args;
    const dir = `${HOME}/clone-${Date.now()}`;
    execFileSync("git", ["init", "-q", dir]);
    const t0 = Date.now();
    let err = null;
    try {
      git(dir, "fetch", "-q", "--depth=1", remote(), oid ?? ref);
    } catch (e) {
      err = String(e.stderr ?? e).split("\n").find((l) => /fatal|error/.test(l))?.slice(0, 160) ?? "failed";
    }
    const have = new Set(err ? [] : git(dir, "cat-file", "--batch-all-objects", "--batch-check=%(objectname)").trim().split("\n"));
    const doomed = new Set(state.doomed ?? []);
    const hit = [...have].filter((o) => doomed.has(o)).length;
    rmSync(dir, { recursive: true, force: true });
    out({ phase: "clone", ref: oid ? `oid ${oid.slice(0, 12)}` : ref, ms: Date.now() - t0, objects: have.size, doomed_received: hit, err });
  },

  // F290's follow-up (the GC-on row, tests/m7/results/gcon.md): a composed-miss chain built on a tip that is later
  // force-pushed away. `ctip` commits 300 blobs on `main` and pushes it, so the builder's catch-up steps the chain to
  // that tip, then fetches it `--depth=1` (a composable request) a few times; `ctipback` force-pushes `main` back to the
  // parent, which leaves the 300 blobs, the tree and the commit unreachable. `caches` then reads every `compose/` file
  // for them as well.
  async ctip() {
    const dir = `${HOME}/work`;
    git(dir, "checkout", "-q", "main");
    const parent = git(dir, "rev-parse", "HEAD").trim();
    mkdirSync(`${dir}/ctip`, { recursive: true });
    for (let i = 0; i < 300; i++) writeFileSync(`${dir}/ctip/${i}`, randomBytes(2048));
    git(dir, "add", "ctip"); git(dir, "commit", "-qm", "ctip: 300 blobs on main, force-pushed away later");
    const commit = git(dir, "rev-parse", "HEAD").trim();
    const objects = git(dir, "rev-list", "--objects", commit, "--not", parent).trim().split("\n").map((l) => l.split(" ")[0]);
    execFileSync("git", ["-C", dir, "push", remote(), "main"], { stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 });
    state.ctip = { parent, commit, objects, pushed: Date.now() };
    save();
    const fetches = [];
    for (let i = 0; i < 3; i++) {
      await sleep(20_000);
      const d = `${HOME}/ctip-${Date.now()}`;
      execFileSync("git", ["init", "-q", d]);
      const t0 = Date.now();
      let n = 0, err = null;
      try { git(d, "fetch", "-q", "--depth=1", remote(), "main"); n = git(d, "cat-file", "--batch-all-objects", "--batch-check=%(objectname)").trim().split("\n").length; } catch (e) { err = String(e.stderr ?? e).slice(0, 160); }
      rmSync(d, { recursive: true, force: true });
      fetches.push({ ms: Date.now() - t0, objects: n, err });
    }
    out({ phase: "ctip", parent: parent.slice(0, 12), commit: commit.slice(0, 12), objects: objects.length, fetches });
  },
  async ctipback() {
    const dir = `${HOME}/work`;
    git(dir, "checkout", "-q", "main");
    git(dir, "reset", "-q", "--hard", state.ctip.parent);
    const t0 = Date.now();
    const r = execFileSync("git", ["-C", dir, "push", "--force", remote(), "main"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], timeout: 300_000 });
    state.ctip.back = t0;
    save();
    out({ phase: "ctipback", main: state.ctip.parent.slice(0, 12), ms: Date.now() - t0, git: r.trim().slice(-160) });
  },

  // F290's rerun: each bucket's cached answers for the network (`clone/`, `archive-cache/`) with their upload times
  // against the cut (the expiring run's time plus `consumed_keep_ms`, `GcRead::answers_cut`), and the composed-miss
  // chain (`compose/`), which GC keeps: every chain `.idx` is read for the doomed objects and the head for the doomed
  // commit, so "compose/ holds no expired object" is measured, not inferred.
  async caches() {
    const dir = `${HOME}/work`;
    if (!state.doomed) {
      state.doomed = git(dir, "rev-list", "--objects", state.push.doomedCommit, "--not", "main").trim().split("\n").map((l) => l.split(" ")[0]);
      save();
    }
    const doomed = new Set(state.doomed);
    const ctip = new Set(state.ctip?.objects ?? []);
    const gc = await gcRead();
    const run = gc?.expired == null ? null : gc.runs.find((r) => r.index === gc.expired);
    const cut = run ? run.at + gc.windows.consumed_keep_ms : null;
    const H = { authorization: `Bearer ${process.env.CLOUDFLARE_API_TOKEN}` };
    const base = `https://api.cloudflare.com/client/v4/accounts/${process.env.CLOUDFLARE_ACCOUNT_ID}/r2/buckets`;
    const list = async (b, prefix) => {
      const all = [];
      let cursor = "";
      do {
        const r = await fetch(`${base}/graft-m2b-site-${b}-packs/objects?prefix=${encodeURIComponent(prefix)}&per_page=1000${cursor ? `&cursor=${cursor}` : ""}`, { headers: H }).then((r) => r.json());
        all.push(...(r.result ?? []));
        cursor = r.result_info?.is_truncated ? r.result_info.cursor : "";
      } while (cursor);
      return all;
    };
    const get = (b, key) => fetch(`${base}/graft-m2b-site-${b}-packs/objects/${encodeURIComponent(key)}`, { headers: H }).then((r) => r.arrayBuffer()).then((a) => Buffer.from(a));
    const per = {};
    for (const b of ["a", "b", "c"]) {
      const cached = [];
      for (const prefix of [`clone/${REPO}/`, `archive-cache/${REPO}/`]) {
        for (const o of await list(b, prefix)) {
          const up = Date.parse(o.last_modified ?? o.uploaded);
          cached.push({ key: `${o.key.slice(0, 24)}…`, size: o.size, uploaded: new Date(up).toISOString(), before_cut: cut == null ? null : up < cut });
        }
      }
      const compose = [];
      for (const o of await list(b, `compose/${REPO}/`)) {
        const name = o.key.slice(`compose/${REPO}/`.length);
        const row = { name: name.length > 40 ? `${name.slice(0, 20)}…${name.slice(-10)}` : name, size: o.size, uploaded: new Date(Date.parse(o.last_modified ?? o.uploaded)).toISOString() };
        if (name.endsWith(".idx")) {
          const buf = await get(b, o.key);
          const n = buf.readUInt32BE(8 + 255 * 4);
          let hit = 0, chit = 0;
          for (let i = 0; i < n; i++) {
            const id = buf.subarray(8 + 1024 + i * 20, 8 + 1024 + (i + 1) * 20).toString("hex");
            if (doomed.has(id)) hit++;
            if (ctip.has(id)) chit++;
          }
          Object.assign(row, { objects: n, doomed: hit, ctip: chit });
        } else if (name === "head") {
          const text = (await get(b, o.key)).toString("utf8");
          Object.assign(row, { doomed: state.doomed.filter((x) => text.includes(x)).length, ctip: [...ctip].filter((x) => text.includes(x)).length });
        }
        if (name.includes(state.push.doomedCommit)) row.names_doomed_commit = true;
        if (state.ctip && name.includes(state.ctip.commit)) row.names_ctip_commit = true;
        compose.push(row);
      }
      // F313: the sweeper's record of the purged cut (`R2Key::AnswersCut`), written after all of a cut's deletes.
      const rec = await fetch(`${base}/graft-m2b-site-${b}-packs/objects/${encodeURIComponent(`answers-cut/${REPO}/record`)}`, { headers: H });
      const record = rec.ok ? (await rec.text()).slice(0, 200) : null;
      per[b] = { cached, compose, record };
    }
    const anyDoomed = Object.values(per).some((p) => p.compose.some((c) => c.doomed || c.names_doomed_commit));
    const anyCtip = Object.values(per).some((p) => p.compose.some((c) => c.ctip || c.names_ctip_commit));
    out({ phase: "caches", cut: cut && new Date(cut).toISOString(), now: new Date().toISOString(), doomed_total: doomed.size, compose_holds_doomed: anyDoomed, ctip_total: ctip.size, compose_holds_ctip: anyCtip, buckets: per });
  },

  // F231 and the push guard: a commit on `main` pushed with `x-graft-shard: N` (the bed's pin), so the stopped shard N
  // validates it from a cold start behind the expiring `Collect`. Each try's git output, status and time, up to 4.
  async guardpush() {
    const [shard] = args;
    const dir = `${HOME}/work`;
    git(dir, "checkout", "-q", "main");
    writeFileSync(`${dir}/guard-${Date.now()}`, randomBytes(64).toString("hex"));
    git(dir, "add", "-A"); git(dir, "commit", "-qm", "BF-84 guard push");
    const tries = [];
    for (let i = 0; i < 4; i++) {
      const t0 = Date.now();
      try {
        const o = execFileSync("git", ["-C", dir, "-c", `http.extraHeader=x-graft-shard: ${shard}`, "-c", `http.extraHeader=x-bed-token: ${BED}`, "push", "--porcelain", remote(), "main"], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], timeout: 600_000 });
        tries.push({ ok: true, ms: Date.now() - t0, out: o.trim().split("\n").filter((l) => !l.startsWith("To ")).join(" | ").slice(0, 200) });
        break;
      } catch (e) {
        tries.push({ ok: false, ms: Date.now() - t0, err: String(e.stderr ?? e).split("\n").filter((l) => /error|fatal|remote|503|GC|behind/i.test(l)).join(" | ").replaceAll(BED, "<bed>").slice(0, 400) });
        await sleep(5000);
      }
    }
    out({ phase: "guardpush", shard: Number(shard), tries });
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
    // `secs` of reads with `conc` in flight at once, each a REST repository read (journey `read` on repo:65541), and
    // the rate each whole minute reached.
    const [secs, conc] = args.map(Number);
    const t0 = Date.now(), end = t0 + secs * 1000;
    let n = 0, bad = 0;
    const statuses = {}, perMin = {};
    const worker = async () => {
      while (Date.now() < end) {
        const r = await fetch(`${EDGE}/api/v3/repos/${OWNER}/${NAME}`, { headers: { authorization: `token ${OWNER_TOKEN}` } }).catch(() => null);
        await r?.arrayBuffer().catch(() => {});
        n++; const s = r?.status ?? 0; statuses[s] = (statuses[s] ?? 0) + 1; if (!r || s >= 500) bad++;
        const m = new Date().toISOString().slice(11, 16); perMin[m] = (perMin[m] ?? 0) + 1;
      }
    };
    await Promise.all(Array.from({ length: conc }, worker));
    out({ phase: "load", secs, conc, sent: n, rps: Math.round(n / ((Date.now() - t0) / 1000)), bad, statuses, per_minute: perMin });
  },

  // F237's hosted check on BF-85's accounts (tests/m7/wp13/bf85.mjs): `bf85-site` (7850001) and `bf85-bfuser`
  // (7850005), suspended at BF-85's teardown, are unsuspended and the site admin added to `authz:1` through the edge's
  // `/_bed/identity` with the operator credential; both go back as they were at the end.
  async f237() {
    const toks = JSON.parse(readFileSync(`${process.env.HOME}/.graft-m2b/bf85/tokens.json`, "utf8"));
    const OP = { account: null, key: null };
    const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
    const names = (id) => `names:${createHash("sha256").update("graftyard/names/account/").update(be64(id)).digest().readUInt32BE(0) % 1024}`;
    const commit = async (chain, op) => {
      const r = await bed("/_bed/identity", { chain, cmd: { cred: OP, op } });
      if (!r.json?.outcome?.ok) throw new Error(`${chain}: ${JSON.stringify(r.json ?? r.text).slice(0, 300)}`);
    };
    const SITE = 7850001, USER = 7850005, LOGIN = "bf85-bfuser";
    const user = () => api(toks.bfuser, "GET", "/api/v3/user");
    const reason = { reason: "BF-84 F237 check" };
    try {
      for (const id of [SITE, USER]) await commit(names(id), { PutAccount: { id, suspended: false, sessions_not_before: 0 } });
      await commit("authz:1", { SetMember: { user: SITE, role: "Admin" } });
      // The admin routes answer 404 until the edge's read of `authz:1` sees the new member (run 1's delete came 11 s
      // after the `SetMember` and was 404): wait until the admin's account read answers 200, up to 90 s.
      let adminMs = null;
      for (const t0 = Date.now(); Date.now() - t0 < 90_000; await sleep(2000)) {
        if ((await api(toks.site, "GET", `/api/graftyard/v1/admin/accounts/${LOGIN}`)).status === 200) { adminMs = Date.now() - t0; break; }
      }
      out({ phase: "f237", admin_seen_ms: adminMs });
      const before = await user();
      const t0 = Date.now();
      const del = await api(toks.site, "DELETE", `/api/graftyard/v1/admin/accounts/${LOGIN}`, reason);
      // Each second from the delete: the user's own GET /user, until it answers 401 or 30 s pass.
      let first401 = null, polls = [];
      while (Date.now() - t0 < 30_000) {
        const s = (await user()).status;
        polls.push(s);
        if (s === 401) { first401 = Date.now() - t0; break; }
        await sleep(1000);
      }
      const profile = await api(toks.site, "GET", `/api/v3/users/${LOGIN}`);
      const t1 = Date.now();
      const undel = await api(toks.site, "POST", `/api/graftyard/v1/admin/accounts/${LOGIN}/undelete`, reason);
      let back200 = null;
      while (Date.now() - t1 < 60_000) {
        if ((await user()).status === 200) { back200 = Date.now() - t1; break; }
        await sleep(1000);
      }
      const pass = before.status === 200 && del.status === 204 && first401 !== null && first401 <= 11_000 && profile.status === 404 && undel.status === 200 && back200 !== null;
      out({ phase: "f237", pass, before: before.status, delete: del.status, delete_body: del.status === 204 ? undefined : del.text, first_401_ms: first401, polls, profile_while_deleted: profile.status, undelete: undel.status, back_200_ms: back200 });
    } finally {
      await commit("authz:1", { SetMember: { user: SITE, role: null } });
      for (const id of [SITE, USER]) await commit(names(id), { PutAccount: { id, suspended: true, sessions_not_before: Date.now() } });
      out({ phase: "f237", teardown: "site admin out of authz:1; 7850001 and 7850005 suspended again" });
    }
  },

  // F237's edge half when the admin routes sit behind Cloudflare Access (another thread's F233 application on
  // graft-m2b, 2026-12-04): `bf85-bfuser`'s account row unsuspended, its token's GET /user until 200, the row suspended
  // as a delete's in-band `put_suspended` writes it, then GET /user each second until 401. The row stays suspended,
  // as BF-85's teardown left it.
  async f237row() {
    const toks = JSON.parse(readFileSync(`${process.env.HOME}/.graft-m2b/bf85/tokens.json`, "utf8"));
    const OP = { account: null, key: null };
    const be64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64BE(BigInt(n)); return b; };
    const USER = 7850005;
    const chain = `names:${createHash("sha256").update("graftyard/names/account/").update(be64(USER)).digest().readUInt32BE(0) % 1024}`;
    const put = async (suspended) => {
      const r = await bed("/_bed/identity", { chain, cmd: { cred: OP, op: { PutAccount: { id: USER, suspended, sessions_not_before: 0 } } } });
      if (!r.json?.outcome?.ok) throw new Error(`${chain}: ${JSON.stringify(r.json ?? r.text).slice(0, 300)}`);
    };
    const until = async (want, maxMs) => {
      const t0 = Date.now(), polls = [];
      while (Date.now() - t0 < maxMs) {
        const s = (await api(toks.bfuser, "GET", "/api/v3/user")).status;
        polls.push(s);
        if (s === want) return { ms: Date.now() - t0, polls };
        await sleep(1000);
      }
      return { ms: null, polls };
    };
    const first = (await api(toks.bfuser, "GET", "/api/v3/user")).status;
    await put(false);
    const up = await until(200, 30_000);
    await put(true);
    const down = await until(401, 30_000);
    out({ phase: "f237row", pass: up.ms !== null && down.ms !== null && down.ms <= 11_000, while_suspended_before: first, unsuspended_200_ms: up.ms, suspended_401_ms: down.ms, polls: down.polls });
  },

  async learners() {
    const r = await bed("/_bed/identity", { chain: `repo:${REPO}`, read: { probe: true }, config: true });
    out({ phase: "learners", config: r.json?.config });
  },
};
if (!phases[phase]) throw new Error(`phase: ${Object.keys(phases).join(" ")}`);
await phases[phase]();
