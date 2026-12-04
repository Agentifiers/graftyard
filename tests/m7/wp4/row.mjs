// BF-62 (plus BF-9's split half and LF-17's hosted line) as a scaled split on graft-m7w4 (`tests/m7/results/
// m7-wp4-bf62.md`; the lead's GO, 2026-12-03): the seeded repository m7w/bf62 (about 420 MB on each member, below
// `CHILD_GROUP_AT`) is split with `splitAt` just under its size, under mixed load, on a site day with
// `GRAFTYARD_SPLIT_KEEP=1` and 32.54 in the edge's `FORMATS_ENABLED`. Lines, each appended to <row>/bf62.jsonl:
//
//   before  100 seeded comment bodies read by key through the parent's leader (`/read {"rows":{"keys"}}`); a feed
//           cursor opened (`/activity`); the hook sink's count; the insights clusters (labels on the agent PRs and
//           `/overlaps`); SQLITE_FULL counts
//   split   `splitAt` (min dbBytes - 1 MB) on every member, then `force` on the leader; then until the slim pass is
//           done: mixed load at RATE commands/s (comments on seeded issues, 100 issues opened each with a comment
//           right after, PR opens on new branches, merges of them, releases with tags), every request's status
//           counted (a 503 on a metadata write fails the row), the split state every 10 s, and the spend every
//           5 min (the load stops at STOP_LOAD dollars, default 9, and the row records a partial)
//   after   the 100 bodies again (equal), the feed cursor continued (no 410), the sink's deliveries (each opened
//           issue's comment after its open), the clusters again (unchanged), SQLITE_FULL, and LF-17's line: a new
//           head on a pre-seed agent ref after the slim, with its overlap check run and verdict
//
//   node tests/m7/wp4/row.mjs <before|split|after>
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { EDGE, ROW, api, leaderOf, log, row, seed, sleep, statuses, voter } from "./lib.mjs";

const [line] = process.argv.slice(2);
const C = `repo:${seed.repo}`, R = seed.name, V3 = `/api/v3/repos/${R}`, V1 = `/api/graftyard/v1/repos/${R}`;
const OUT = `${ROW}/bf62.jsonl`;
const SINK = process.env.SINK;
const RATE = Number(process.env.RATE ?? 300);
const STOP_LOAD = Number(process.env.STOP_LOAD ?? 9);
const MAX_MIN = Number(process.env.MAX_MIN ?? 180);
const SAMPLE = 100;
const seeded = JSON.parse(readFileSync(`${ROW}/seedrows.json`, "utf8"));
const keys = Array.from({ length: SAMPLE }, (_, i) => 2 ** 40 + Math.floor((i * seeded.rows) / SAMPLE));
const ev = (v) => { row(OUT, { line, at: new Date().toISOString(), ...v }); log(JSON.stringify(v).slice(0, 600)); };
const size = async (s) => (await voter(C, s, "/bench_seed", { b030: { size: true } }, 60_000).catch((e) => ({ v: { error: String(e).slice(0, 120) } }))).v;
const spend = () => {
  const o = execFileSync("python3", ["tests/fanout/acctcost.py", readFileSync(`${process.env.HOME}/.graft-m7w4/start.iso`, "utf8").trim()],
    { env: { ...process.env, PREFIX: "graft-m7w4-" }, encoding: "utf8", timeout: 120_000 });
  return JSON.parse(o.split("\n")[0]).prefix_usd;
};

async function bodies() {
  const q = { q: { rows: { keys: keys.map((k) => ["comment", [{ Int: k }]]) } } };
  for (let i = 0; i < 20; i++) {
    if (i) await sleep(10_000);
    // Each voter in turn: a member answers only while it leads, and on this tier the leader can change within the
    // seconds `leaderOf` takes (F276's rerun), so the first voter that answers is the leader at that moment.
    let v = null;
    for (const s of [0, 1, 2]) {
      v = (await voter(C, s, "/read", q, 120_000).catch((e) => ({ v: { error: String(e) } }))).v;
      if (Array.isArray(v?.value)) break;
    }
    if (Array.isArray(v?.value)) {
      const out = {};
      for (const [, key, cols] of v.value) if (cols) out[key[0].Int] = Buffer.from(cols[0].Blob).toString("base64");
      return out;
    }
  }
  throw new Error("keys read");
}
async function clusters() {
  const out = {};
  for (const [x, a] of Object.entries(seed.agents)) {
    const l = await api("GET", `${V3}/issues/${a.pr}/labels`);
    out[x] = (Array.isArray(l.body) ? l.body.map((y) => y.name) : [`status ${l.status}`]).filter((n) => /^(overlap|agent):/.test(n)).sort();
  }
  const o = await api("GET", `${V1}/overlaps?paths=${encodeURIComponent("src/**")}`);
  out.overlaps = (o.body?.overlaps ?? []).map((r) => ({ ref: r.ref, pr: r.pr, shared: r.shared_paths })).sort((a, b) => a.pr - b.pr);
  return out;
}
const sqliteFull = async () => (await Promise.all([0, 1, 2].map(size))).map((s) => s.sqliteFull ?? null);
const sinkDump = async () => (await (await fetch(`${SINK}/dump`)).json());

if (line === "before") {
  const b = await bodies();
  writeFileSync(`${ROW}/bodies.before.json`, JSON.stringify(b));
  const feed = await api("GET", `${V1}/activity?wait=0`);
  const cl = await clusters();
  writeFileSync(`${ROW}/before.json`, JSON.stringify({ cursor: feed.body?.cursor, clusters: cl, sink: (await sinkDump()).length }));
  ev({ bodies: Object.keys(b).length, feed: feed.status, cursor: !!feed.body?.cursor, clusters: cl, sqliteFull: await sqliteFull(),
    sizes: (await Promise.all([0, 1, 2].map(size))).map((s) => ({ dbBytes: s.dbBytes, role: s.role, split: s.split?.state })) });
} else if (line === "split") {
  const sizes = await Promise.all([0, 1, 2].map(size));
  const at = Math.min(...sizes.map((s) => s.dbBytes)) - 1e6;
  for (const s of [0, 1, 2]) ev({ splitAt: s, v: (await voter(C, s, "/bench_seed", { splitAt: at })).v });
  const lead = await leaderOf(C);
  ev({ force: lead, v: (await voter(C, lead, "/bench_seed", { force: 1 })).v, dbBytes: sizes.map((s) => s.dbBytes) });
  const t0 = Date.now();
  // The load: one command every 1000/RATE ms, in flight at most IN_FLIGHT, by kind. Merges and releases are rarer.
  const counts = {}, s503 = [], other = {};
  const count = (kind, st, body) => {
    const k = `${kind} ${st}`;
    counts[k] = (counts[k] ?? 0) + 1;
    if (st === 503) s503.push({ kind, at: new Date().toISOString(), msg: String(body?.message ?? body).slice(0, 160) });
    else if (st >= 400 && !other[k]) other[k] = String(body?.message ?? body).slice(0, 160);
  };
  let stop = false, stopped = null, inFlight = 0, opened = 0, branches = 0;
  const IN_FLIGHT = Number(process.env.IN_FLIGHT ?? 64);
  const pairs = [];
  // Through git's ref advertisement: `GET git/ref` reads the whole tiers, 503 on this tier (F275's rerun).
  const cred = `${ROW}/.row-cred.sh`;
  writeFileSync(cred, `#!/bin/sh\n[ "$1" = get ] || exit 0\necho username=x\necho "password=$(cat "${ROW}/m7w.pat")"\n`, { mode: 0o700 });
  const mainSha = execFileSync("git", ["-c", "credential.helper=", "-c", `credential.helper=${cred}`, "ls-remote", `${EDGE}/${R}.git`, "refs/heads/main"],
    { env: { ...process.env, GIT_TERMINAL_PROMPT: "0" }, encoding: "utf8" }).split("\t")[0];
  unlinkSync(cred);
  async function one(i) {
    const r = i % 100;
    if (r < 70) {
      const n = 4 + (i % (seed.issues - 4));
      const c = await api("POST", `${V3}/issues/${n}/comments`, { body: `load comment ${i}` });
      count("comment", c.status, c.body);
    } else if (r < 80 && opened < 100) {
      const k = opened++;
      const o = await api("POST", `${V3}/issues`, { title: `split issue ${k}`, body: `opened under the split ${k}` });
      count("issue", o.status, o.body);
      if (o.status === 201) {
        const c = await api("POST", `${V3}/issues/${o.body.number}/comments`, { body: `first comment on ${o.body.number}` });
        count("comment", c.status, c.body);
        if (c.status === 201) pairs.push({ n: o.body.number, comment: c.body.id });
      }
    } else if (r < 90) {
      const b = `load/b${branches++}`;
      const ref = await api("POST", `${V3}/git/refs`, { ref: `refs/heads/${b}`, sha: mainSha });
      count("ref", ref.status, ref.body);
      const t = await api("POST", `${V3}/git/trees`, { base_tree: mainSha, tree: [{ path: `load/${b.slice(5)}.txt`, mode: "100644", type: "blob", content: `${b}\n` }] });
      const cm = t.status === 201 && await api("POST", `${V3}/git/commits`, { message: b, tree: t.body.sha, parents: [mainSha] });
      const up = cm?.status === 201 && await api("PATCH", `${V3}/git/refs/heads/${b}`, { sha: cm.body.sha });
      count("commit", up?.status ?? t.status, up?.body ?? t.body);
      const p = await api("POST", `${V3}/pulls`, { title: b, head: b, base: "main" });
      count("pr", p.status, p.body);
      if (p.status === 201 && r < 85) {
        const m = await api("PUT", `${V3}/pulls/${p.body.number}/merge`, { merge_method: "squash" });
        count("merge", m.status, m.body);
      }
    } else {
      const rel = await api("POST", `${V3}/releases`, { tag_name: `v0.${i}`, target_commitish: "main", name: `release ${i}` });
      count("release", rel.status, rel.body);
    }
  }
  let last = "", lastSpend = Date.now(), done = false, i = 0;
  const watch = (async () => {
    while (!done) {
      const lead = await leaderOf(C).catch(() => null);
      const v = lead === null ? {} : await size(lead);
      const sp = JSON.stringify({ state: v.split?.state, slim: v.split?.slim && { done: v.split.slim.done, table: v.split.slim.table } });
      if (sp !== last) { ev({ step: v.split, dbBytes: v.dbBytes, lead, sqliteFull: v.sqliteFull, min: +((Date.now() - t0) / 60_000).toFixed(1) }); last = sp; }
      done = v.split?.slim?.done === true;
      if (Date.now() - lastSpend > 300_000) {
        lastSpend = Date.now();
        const usd = spend();
        ev({ spend: usd, counts, s503: s503.length });
        if (usd >= STOP_LOAD && !stop) { stop = true; stopped = { at: new Date().toISOString(), usd }; ev({ stopLoad: stopped }); }
      }
      if (Date.now() - t0 > MAX_MIN * 60_000) { ev({ timeout: `no slim end in ${MAX_MIN} min` }); break; }
      await sleep(10_000);
    }
    done = true;
  })();
  const step = 1000 / RATE;
  let next = Date.now();
  while (!done && !stop) {
    if (inFlight < IN_FLIGHT) {
      inFlight++;
      one(i++).catch((e) => count("throw", 0, String(e))).finally(() => inFlight--);
    }
    next += step;
    const d = next - Date.now();
    if (d > 0) await sleep(d); else if (d < -2000) next = Date.now();
  }
  while (inFlight > 0) await sleep(200);
  await watch;
  writeFileSync(`${ROW}/pairs.json`, JSON.stringify(pairs));
  const min = (Date.now() - t0) / 60_000;
  ev({ summary: true, min: +min.toFixed(1), sent: i, perSec: +(i / (min * 60)).toFixed(1), counts, s503, other, stopped, pairs: pairs.length, slimDone: done });
} else if (line === "after") {
  const before = JSON.parse(readFileSync(`${ROW}/before.json`, "utf8"));
  const b0 = JSON.parse(readFileSync(`${ROW}/bodies.before.json`, "utf8"));
  const b1 = await bodies();
  let same = 0;
  for (const [k, v] of Object.entries(b0)) if (b1[k] === v) same++;
  const st = await Promise.all([0, 1, 2].map(size));
  const feed = await api("GET", `${V1}/activity?cursor=${encodeURIComponent(before.cursor)}&wait=0`);
  // A 410 names the oldest cursor its member's ring holds, not the member: each voter's `/status` gives its ring's
  // floor (`feed.floor`) and boots, so the member whose floor is that index served it (the lead, run 5). The cursor is
  // base64url of [1, group u64, index u64].
  // F316: every voter's ring counters, read whether or not the feed answered 410 (`missPolls` is its flip signal).
  const sts = await statuses(C);
  const rings = sts.map((s) => ({ site: s.site, role: s.role, polls: s.feed?.polls ?? null, leaderPolls: s.feed?.leaderPolls ?? null,
    missPolls: s.feed?.missPolls ?? null, floor: s.feed?.floor ?? null, through: s.feed?.through ?? null }));
  let gone = null;
  if (feed.status === 410) {
    const o = feed.body?.oldest_cursor;
    const b = o ? Buffer.from(o.replace(/-/g, "+").replace(/_/g, "/"), "base64") : null;
    const at = (c) => (c ? Buffer.from(c.replace(/-/g, "+").replace(/_/g, "/"), "base64").readBigUInt64BE(9).toString() : null);
    gone = { oldest: b ? b.readBigUInt64BE(9).toString() : null, before: at(before.cursor),
      members: sts.map((s) => ({ site: s.site, role: s.role, boot: s.boot, boots: s.boots, floor: s.feed?.floor ?? null, through: s.feed?.through ?? null })) };
  }
  const pairs = existsSync(`${ROW}/pairs.json`) ? JSON.parse(readFileSync(`${ROW}/pairs.json`, "utf8")) : [];
  // Deliveries arrive within seconds; wait until every pair's comment arrived, at most 5 min.
  let dump = [];
  for (let t = Date.now(); Date.now() - t < 300_000; await sleep(10_000)) {
    dump = await sinkDump();
    if (pairs.every((p) => dump.some((d) => d.event === "issue_comment" && d.comment === p.comment))) break;
  }
  const order = pairs.map((p) => {
    const open = dump.find((d) => d.event === "issues" && d.action === "opened" && d.n === p.n);
    const com = dump.find((d) => d.event === "issue_comment" && d.comment === p.comment);
    return { n: p.n, open: open?.seq ?? null, comment: com?.seq ?? null, ok: !!open && !!com && open.seq < com.seq };
  });
  const cl = await clusters();
  // LF-17 hosted: a new head on a pre-seed agent ref after the slim; its job plans against the kept `path_set`.
  const pushed = JSON.parse(execFileSync("node", ["tests/m7/wp4/push.mjs", EDGE, ROW, "a1", "after-slim"], { encoding: "utf8" }).trim());
  let run = null;
  for (let t = Date.now(); Date.now() - t < 180_000 && !run; await sleep(5_000)) {
    const r = await api("GET", `${V3}/commits/${pushed.head}/check-runs`);
    run = (r.body?.check_runs ?? []).find((c) => c.name === "graftyard/overlap") ?? null;
  }
  const ov = await api("GET", `${V1}/overlaps?ref=${encodeURIComponent("graftyard/a1/work")}`);
  const verdict = (ov.body?.overlaps ?? []).find((r) => r.ref === seed.agents.a2.ref);
  const cl2 = await clusters();
  ev({
    bodies: { same, of: Object.keys(b0).length },
    feed: { status: feed.status, events: feed.body?.events?.length ?? null, cursor: !!feed.body?.cursor, gone, rings },
    deliveries: { pairs: pairs.length, inOrder: order.filter((o) => o.ok).length, bad: order.filter((o) => !o.ok).slice(0, 10) },
    clusters: { before: before.clusters, after: cl, unchanged: JSON.stringify(before.clusters) === JSON.stringify(cl) },
    lf17: { pushed, checkRun: run && { conclusion: run.conclusion, title: run.output?.title, head: run.head_sha }, verdict: verdict && { verdict: verdict.verdict, last_push: verdict.last_push }, clustersAfterPush: cl2 },
    sqliteFull: st.map((s) => s.sqliteFull ?? null),
    split: st.map((s) => ({ role: s.role, dbBytes: s.dbBytes, split: s.split })),
  });
} else throw new Error("line: before split after");
