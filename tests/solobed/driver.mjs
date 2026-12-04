// solobed's entry (`run.sh`): the site script's own build (`workers/site`, test-faults) with one driver route in front.
// `/drive` joins one test-register group (`repo:<n>`, which `Kind::of` hosts as the register and `Source::Given`
// trusts) as `Solo` on site 0, which commits its bootstrap and leads alone (the raft fix, `check_boot`). Then it keeps
// a writer committing one `append` after another, each with its own request id, while it asks the leader's `/move`
// with `{"to": Tri}` until `Done`: `Grow` (a new member on site 1 beside the voter, `Joint`), `Leave` (`Normal`),
// then the same for site 2 (M7-WP5's `LeaveEvaluation` group move; BM-7's "A `Solo` group moves to `Tri` under load
// with no failed write"). It reports every write's answer and every member's `/audit` of the key after the move, so
// `run.sh` checks that no write failed and every acknowledged one is on all three members, and each site's registry
// row for the chain (F252), so it checks that every voter's row names sites 0, 1 and 2.
import site, * as classes from "./out/index.js";

export const { Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const WRITE_EVERY_MS = 20;

// Local workerd's sites are under a millisecond apart, so `Placement::new` refuses every pair under MIN_PAIR_RTT
// (30 ms). A `/ping`, which a member's round-trip measure times, waits PING_MS first, as a region's round trip would.
export class Member extends classes.Member {
  async fetch(req) {
    if (new URL(req.url).pathname === "/ping") await sleep(Number(this.env?.PING_MS ?? 40));
    return super.fetch(req);
  }
}

function rid() {
  const A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let v = BigInt(Date.now()) & 0xffff_ffff_ffffn;
  for (const b of crypto.getRandomValues(new Uint8Array(10))) v = (v << 8n) | BigInt(b);
  let out = "";
  for (let i = 25; i >= 0; i--) out += A[Number((v >> BigInt(5 * i)) & 31n)];
  return out;
}

async function drive(env, chain) {
  const solo = { name: "Solo", sites: [0], home: 0, generation: 1, moving_from: null, at: 1 };
  // The record `graftyard leave-evaluation` signed as the intent's `default`, which the owners' step moves to.
  const tri = JSON.parse(env.TARGET);
  const call = async (s, name, path, body) => {
    const t = Date.now();
    const r = await env[`MEMBER_${s}`].getByName(name).fetch(`https://member${path}`,
      body === undefined ? {} : { method: "POST", body: JSON.stringify(body) });
    const x = await r.text(); let v = x; try { v = JSON.parse(x); } catch {}
    return { status: r.status, body: v, ms: Date.now() - t };
  };
  const leader = `${chain}#1#f0`;
  const me = { site: 0, kind: "full", slot: 0, generation: 1, do_name: leader };
  const j = await call(0, leader, "/join", { chain, me, record: solo });
  if (j.status !== 200) return { join: j.status, body: j.body };
  const campaign = await call(0, leader, "/campaign", {});
  console.log(`solobed: joined, campaign ${JSON.stringify(campaign.body)}`);
  let role = null;
  for (let i = 0; i < 50 && role !== "leader"; i++) {
    role = (await call(0, leader, "/status")).body?.role ?? null;
    if (role !== "leader") { await call(0, leader, "/campaign", {}); await sleep(100); }
  }
  if (role !== "leader") return { role, campaign: campaign.body };
  // The writer: one append at a time until the move ends, then WRITES_AFTER more.
  const writes = [];
  let moving = true;
  const writer = (async () => {
    for (let n = 0, after = 0; moving || after < 20; n++) {
      if (!moving) after++;
      const r = await call(0, leader, "/commit", { rid: rid(), cmd: { kind: "append", key: "k", value: `${n},` } });
      const done = r.body?.done;
      writes.push({ n, status: r.status, ok: done?.ok !== undefined, refused: done?.refused ?? null,
        nl: done?.notLeader ?? r.body?.error?.notLeader ?? null, admitted: r.body?.admitted !== undefined,
        other: done?.ok === undefined ? JSON.stringify(r.body).slice(0, 200) : null, phase: moving ? "move" : "after" });
      // A steady writer, WRITE_EVERY_MS apart: back to back, a one-member group commits thousands a second here, and
      // each commit's hold timer stays armed until it fires, past workerd's 10,000 active timers.
      await sleep(WRITE_EVERY_MS);
    }
  })();
  // Writes on `Solo` first, so the move starts with a log to copy.
  while (writes.length < 20) await sleep(10);
  console.log(`solobed: ${writes.length} writes on Solo, ${writes.filter((x) => x.ok).length} acked`);
  const steps = [];
  const t0 = Date.now();
  for (let k = 0; k < 40; k++) {
    const r = await call(0, leader, "/move", { to: tri });
    steps.push({ step: r.body?.step ?? null, error: r.body?.error ?? null, ms: r.ms, writes: writes.length });
    console.log(`solobed: move ${k}: ${r.status} ${JSON.stringify(r.body).slice(0, 300)}`);
    if (r.body?.step === "Done") break;
    // A leader that reset names none: campaigns are request-driven, so ask it, as the Workflows group instance does.
    if (r.body?.error?.notLeader && r.body.error.notLeader.leader == null) await call(0, leader, "/campaign", {});
    if (r.body?.error && !r.body?.step) await sleep(200);
    else await sleep(50);
  }
  moving = false;
  await writer;
  const moveMs = Date.now() - t0;
  const status = (await call(0, leader, "/status")).body;
  const voters = status?.config?.config?.normal?.voters ?? [];
  // Every member's register after the move settles: the leader's and each new voter's.
  await sleep(1500);
  const audits = [];
  for (const v of voters) {
    const a = await call(v.site, v.do_name, "/audit?prefix=k");
    audits.push({ site: v.site, do_name: v.do_name, status: a.status, value: a.body?.values?.k ?? a.body?.fold?.values?.k ?? null,
      disk: a.body?.diskValues?.k ?? a.body?.fold?.diskValues?.k ?? null, raw: a.status === 200 ? null : JSON.stringify(a.body).slice(0, 200) });
  }
  const stats = await Promise.all(voters.map(async (v) => (await call(v.site, v.do_name, "/status")).body));
  // F252: each site's `MemberRegistry` row for the chain, which each voter rewrites once it applies a config that
  // changes its sites (`row_sync`). The shard is the chain's SHA-256's first byte mod 64 (`MemberRegistry::for_chain`).
  const shard = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(chain)))[0] % 64;
  const rows = [];
  for (const s of [0, 1, 2]) {
    const r = await env[`REGISTRY_${s}`].getByName(`registry#${shard}`).fetch(`https://registry/row?chain=${chain}`);
    rows.push({ site: s, status: r.status, row: r.status === 200 ? await r.json() : null });
  }
  return { role, steps, moveMs, writes, voters: voters.map((v) => v.do_name), home: status?.config?.config?.normal?.home ?? null,
    configKind: Object.keys(status?.config?.config ?? {})[0] ?? null, audits, rows,
    applied: stats.map((s) => ({ doName: s?.doName, role: s?.role, commit: s?.commit, applied: s?.applied })) };
}

export default class extends site {
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/drive") return Response.json(await drive(this.env, url.searchParams.get("chain") ?? "repo:900301"));
    return super.fetch(req);
  }
}
