// M6-WP1's Workflows glue (`../move.mjs`) on fake bindings and a fake `step`. Run with
// `node --test 'workers/workflows/tests/*.test.mjs'`. A step's result is kept by name, as the platform keeps it, so a
// replayed run skips the steps it finished.
import { test } from "node:test";
import assert from "node:assert/strict";
import { ASKS_MAX, NEVER_FORMED_ASKS, candidates, coordinate, expire, group, handle } from "../move.mjs";

const SITES = [
  { id: 0, region: "enam", spare: false },
  { id: 1, region: "weur", spare: false },
  { id: 2, region: "apac", spare: false },
  { id: 3, region: "wnam", spare: true },
];

class Step {
  done = new Map();
  log = [];
  async do(name, _cfg, fn) {
    if (this.done.has(name)) return this.done.get(name);
    const v = await fn();
    this.done.set(name, v);
    this.log.push(name);
    return v;
  }
  async sleep() {}
}

// One class on one site: `idFromName` is the name, and `get` hands the handler the name and the request.
function ns(handler) {
  return { idFromName: (n) => n, get: (n) => ({ fetch: (url, init) => handler(n, url, init) }) };
}

const ok = (v) => new Response(JSON.stringify(v), { status: 200 });

function workflow(log) {
  const status = new Map();
  return {
    status,
    async createBatch({ instances }) {
      const created = [];
      const errors = [];
      instances.forEach((x, index) => {
        if (status.has(x.id)) errors.push({ index, id: x.id, code: 10405, message: "exists" });
        else {
          status.set(x.id, { status: "running", params: x.params });
          created.push({ id: x.id });
        }
      });
      log.push(`createBatch ${instances.length}`);
      return { created, errors };
    },
    async get(id) {
      if (!status.has(id)) throw new Error("not found");
      return { status: async () => status.get(id) };
    },
    async create({ id, params }) {
      if (status.has(id)) throw new Error("instance exists (instance.already_exists)");
      status.set(id, { status: "running", params });
    },
  };
}

// Two surviving registries (sites 1 and 2). `a` joined on site 0 at generation 1, then moved to {1, 2, 0} at
// generation 2: site 1's shard still holds the generation 1 row, site 2's the generation 2 one. `b` never touched site
// 0. A `/refill` pass answers two pages.
function coordinatorEnv(log) {
  const rows = {
    1: { 5: [{ chain: "repo:7", do_name: "repo:7#1#f1", generation: 1, sites: [1, 2, 3] }],
      9: [{ chain: "repo:8", do_name: "repo:8#1#f1", generation: 1, sites: [1, 2] }] },
    2: { 5: [{ chain: "repo:7", do_name: "repo:7#2#f2", generation: 2, sites: [1, 2, 0] }] },
  };
  const env = { sites: SITES, GROUP: workflow(log) };
  for (const s of [1, 2]) {
    env[`REGISTRY_${s}`] = ns(async (name, url, init) => {
      if (url.endsWith("/refill")) {
        const b = JSON.parse(init.body);
        log.push(`refill ${b.single ? "single" : "all"} ${b.from}`);
        return ok({ done: 1, single: b.single ? 1 : 0, failed: [], next: b.from === null ? 40 : null });
      }
      const shard = Number(name.split("#")[1]);
      return ok(rows[s][shard] ?? []);
    });
  }
  return env;
}

test("the coordinator takes every chain at its highest generation, single-copy packs first", async () => {
  const log = [];
  const env = coordinatorEnv(log);
  const step = new Step();
  const event = { instanceId: "01JC0000000000000000000000", payload: { from: 0, to: 3, dead: true, home: null } };
  // Every group finishes as soon as it is looked at.
  const get = env.GROUP.get;
  env.GROUP.get = async (id) => {
    env.GROUP.status.get(id).status = "complete";
    return get(id);
  };
  const out = await coordinate(env, event, step);
  assert.equal(out.groups, 2);
  const started = [...env.GROUP.status.values()].map((v) => [v.params.chain, v.params.row.generation, v.params.row.site]);
  assert.deepEqual(started, [["repo:7", 2, 2], ["repo:8", 1, 1]]);
  // Each group also gets every member its chain's rows name, on every surviving site.
  const rows7 = env.GROUP.status.get("01JC0000000000000000000000-repo_7").params.rows;
  assert.deepEqual(rows7, [{ site: 1, do_name: "repo:7#1#f1" }, { site: 2, do_name: "repo:7#2#f2" }]);
  assert.deepEqual(log, ["refill single null", "refill single 40", "createBatch 2", "refill all null", "refill all 40"]);
});

test("a coordinator replayed after its start step started nothing twice", async () => {
  const log = [];
  const env = coordinatorEnv(log);
  const event = { instanceId: "01JC0000000000000000000001", payload: { from: 0, to: 3, dead: false, home: 0 } };
  const first = new Step();
  // The first run stops at its first poll, after the groups started.
  env.GROUP.get = async () => {
    throw new Error("cut");
  };
  await assert.rejects(coordinate(env, event, first), /cut/);
  // A replay whose start step's result was lost runs createBatch again: every id answers 10405.
  first.done.delete("start 0");
  env.GROUP.get = async (id) => ({ status: async () => ({ status: "complete", id }) });
  assert.deepEqual(await coordinate(env, event, first), { groups: 2, unmoved: [] });
  assert.equal(log.filter((l) => l.startsWith("createBatch")).length, 2);
  assert.equal(env.GROUP.status.size, 2);
  assert.ok(!log.some((l) => l.startsWith("refill")), "a restore refills nothing");
});

test("a coordinator errors when a group errors", async () => {
  const env = coordinatorEnv([]);
  env.GROUP.get = async (id) => ({
    status: async () => (id.endsWith("repo_8") ? { status: "errored", error: { message: "stuck" } } : { status: "complete" }),
  });
  const event = { instanceId: "01JC0000000000000000000002", payload: { from: 0, to: 3, dead: true, home: null } };
  await assert.rejects(coordinate(env, event, new Step()), /repo:8 failed: stuck/);
});

test("candidates keeps the highest generation whatever the order", () => {
  const r = (g) => ({ chain: "c", generation: g });
  assert.equal(candidates([r(3), r(1), r(2)])[0].generation, 3);
  assert.equal(candidates([r(1), r(3), r(2)])[0].generation, 3);
});

const P = (voters, home) => ({ voters, learners: [], home, generation: 2 });
const V = (site, gen = 1) => ({ site, kind: "full", slot: site, generation: gen, do_name: `repo:7#${gen}#f${site}` });

// A group whose row names its follower on site 1; the leader is on site 2. The lost member on site 0 throws.
test("a group follows notLeader to the leader, steps until Done, and starts its expiry", async () => {
  const before = { normal: P([V(0), V(1), V(2)], 0) };
  const after = { normal: P([V(3, 2), V(1), V(2)], 3) };
  const asked = [];
  let steps = 0;
  const env = { sites: SITES };
  for (const s of [0, 1, 2, 3]) {
    env[`MEMBER_${s}`] = ns(async (name, url, init) => {
      asked.push(`${s}${url.slice(url.lastIndexOf("/"))}`);
      if (s === 0) throw new Error("network connection lost");
      const b = JSON.parse(init.body);
      assert.deepEqual(b.replace, { lost: 0, spare: 3 });
      if (s !== 2) return ok({ error: { notLeader: { term: 4, leader: 2, config: { index: 9, config: before } } } });
      steps++;
      if (steps === 1) return ok({ step: "Swap", ok: { configIndex: 10 }, config: [10, before] });
      assert.equal(b.started, true);
      if (steps === 2) return ok({ step: "Leave", ok: { configIndex: 11 }, config: [11, after] });
      return ok({ step: "Done", ok: { step: "Done" }, config: [11, after] });
    });
  }
  const log = [];
  env.EXPIRE = workflow(log);
  const event = {
    instanceId: "01JC0000000000000000000003-repo_7",
    payload: { from: 0, to: 3, dead: true, chain: "repo:7", row: { site: 1, do_name: "repo:7#1#f1" } },
  };
  const out = await group(env, event, new Step());
  assert.deepEqual(out, { chain: "repo:7", asks: 4, removed: "repo:7#1#f0" });
  assert.deepEqual(asked, ["1/move", "2/move", "2/move", "2/move"]);
  const [x] = env.EXPIRE.status.values();
  assert.equal(x.params.member.do_name, "repo:7#1#f0");
  assert.equal(x.params.by.do_name, "repo:7#2#f3");
});

test("a group that never held the lost site is Done at once and expires no one", async () => {
  const env = { sites: SITES, EXPIRE: workflow([]) };
  env.MEMBER_1 = ns(async () => ok({ step: "Done", ok: { step: "Done" }, config: [3, { normal: P([V(1), V(2), V(3)], 1) }] }));
  const event = { instanceId: "g", payload: { from: 0, to: 3, dead: true, chain: "repo:8", row: { site: 1, do_name: "repo:7#1#f1" } } };
  assert.deepEqual(await group(env, event, new Step()), { chain: "repo:8", asks: 1, removed: null });
  assert.equal(env.EXPIRE.status.size, 0);
});

test("a group whose leader does not answer asks the next live voter, never the lost one", async () => {
  const cfg = { normal: P([V(0), V(1), V(2)], 1) };
  const asked = [];
  const env = { sites: SITES, EXPIRE: workflow([]) };
  env.MEMBER_0 = ns(async () => assert.fail("the lost member was asked"));
  let n = 0;
  // Site 1 names site 2 as leader; site 2 resets; site 1 then leads.
  env.MEMBER_1 = ns(async () => {
    asked.push(1);
    if (n++ === 0) return ok({ error: { notLeader: { term: 5, leader: 2, config: { index: 3, config: cfg } } } });
    return ok({ step: "Done", ok: { step: "Done" }, config: [3, cfg] });
  });
  env.MEMBER_2 = ns(async () => {
    asked.push(2);
    return new Response("member reset", { status: 503 });
  });
  const event = { instanceId: "g2", payload: { from: 0, to: 3, dead: true, chain: "repo:7", row: { site: 1, do_name: "repo:7#1#f1" } } };
  const out = await group(env, event, new Step());
  assert.equal(out.asks, 3);
  assert.deepEqual(asked, [1, 2, 1]);
});

test("an expiry asks the removed member after 35 days, naming its replacement, until it wipes", async () => {
  const asks = [];
  const env = { sites: SITES };
  let n = 0;
  env.MEMBER_0 = ns(async (name, url, init) => {
    asks.push([name, JSON.parse(init.body)]);
    return ok({ removed: true, wiped: ++n === 2 });
  });
  const step = new Step();
  const slept = [];
  step.sleep = async (name, d) => slept.push([name, d]);
  const p = { member: { site: 0, do_name: "repo:7#1#f0" }, by: { site: 3, do_name: "repo:7#2#f3", kind: "full" }, since: 5 };
  assert.deepEqual(await expire(env, { payload: p }, step), { member: "repo:7#1#f0", tries: 2 });
  assert.deepEqual(slept, [["keep", "35 days"], ["day 0", "1 day"]]);
  assert.deepEqual(asks[0], ["repo:7#1#f0", { since: 5, by: { site: 3, do_name: "repo:7#2#f3" } }]);
});

test("graft-ops' handler starts a coordinator once and reads its status", async () => {
  const env = { MOVE: workflow([]) };
  const url = "https://workflows/move/01JC0000000000000000000004";
  assert.deepEqual(await (await handle(new Request(url), env)).json(), { status: "absent" });
  const spec = { from: 0, to: 3, dead: true, home: null };
  for (let k = 0; k < 2; k++) {
    const r = await handle(new Request(url, { method: "POST", body: JSON.stringify(spec) }), env);
    assert.equal(r.status, 200);
  }
  assert.deepEqual(env.MOVE.status.get("01JC0000000000000000000004").params, spec);
  assert.deepEqual(await (await handle(new Request(url), env)).json(), { status: "running" });
  assert.equal((await handle(new Request("https://workflows/move/x"), env)).status, 404);
});

// Every system chain's home, and so its leader, is the lost site: its followers on B and C keep naming that leader
// once their promise lapses, and only a campaign elects one of them. The instance asks the member it reached to
// campaign, never routes to the lost leader, and then steps on the elected one.
test("a group whose leader was on the lost site asks a live voter to campaign, then steps on it", async () => {
  const cfg = { normal: P([V(0), V(1), V(2)], 0) };
  const asked = [];
  let led = false;
  const env = { sites: SITES, EXPIRE: workflow([]) };
  env.MEMBER_0 = ns(async () => assert.fail("the lost member was asked"));
  env.MEMBER_1 = ns(async (name, url) => {
    asked.push(`1${url.slice(url.lastIndexOf("/"))}`);
    if (url.endsWith("/campaign")) {
      led = true;
      return ok({ verdict: "started" });
    }
    if (!led) return ok({ error: { notLeader: { term: 3, leader: 0, config: { index: 3, config: cfg } } } });
    return ok({ step: "Done", ok: { step: "Done" }, config: [3, cfg] });
  });
  const event = { instanceId: "g3", payload: { from: 0, to: 3, dead: true, chain: "repo:7", row: { site: 1, do_name: "repo:7#1#f1" } } };
  const out = await group(env, event, new Step());
  assert.deepEqual(asked, ["1/move", "1/campaign", "1/move"]);
  assert.equal(out.asks, 2);
});

// m6aL: site 1's voter held only the bootstrap entry, so its campaigns never won; site 2's could. And a row's member
// outside the config (a later placement try) is passed over for the config's voters.
test("a group whose asked voter campaigns and never leads asks the next live voter to campaign", async () => {
  for (const row of [{ site: 1, do_name: "repo:7#1#f1" }, { site: 1, do_name: "repo:7#2#f1" }]) {
    const cfg = { normal: P([V(0), V(1), V(2)], 0) };
    const asked = [];
    let led = false;
    const env = { sites: SITES, EXPIRE: workflow([]) };
    env.MEMBER_0 = ns(async () => assert.fail("the lost member was asked"));
    const none = { error: { notLeader: { term: 2, leader: null, config: { index: 1, config: cfg } } } };
    env.MEMBER_1 = ns(async (name, url) => {
      asked.push(`${name}${url.slice(url.lastIndexOf("/"))}`);
      if (url.endsWith("/campaign")) return ok({ verdict: "started" });
      return ok(led ? { error: { notLeader: { term: 3, leader: 2, config: { index: 1, config: cfg } } } } : none);
    });
    env.MEMBER_2 = ns(async (name, url) => {
      asked.push(`${name}${url.slice(url.lastIndexOf("/"))}`);
      if (url.endsWith("/campaign")) {
        led = true;
        return ok({ verdict: "started" });
      }
      if (!led) return ok(none);
      return ok({ step: "Done", ok: { step: "Done" }, config: [1, cfg] });
    });
    const event = { instanceId: "g4", payload: { from: 0, to: 3, dead: true, chain: "tokens:7", row } };
    const out = await group(env, event, new Step());
    assert.equal(out.chain, "tokens:7");
    assert.ok(!asked.includes("repo:7#2#f1/campaign"), `a non-voter campaigned: ${asked}`);
    assert.ok(asked.includes("repo:7#1#f2/campaign"), `site 2 never campaigned: ${asked}`);
    assert.ok(asked.length < 12, `${asked.length} asks: ${asked}`);
  }
});

// m6aL: tokens:953's only live joined voter was on C, so no group could elect without A. After ASKS_MAX asks with no
// leader it ends unmoved and pages once; the coordinator completes with it listed, so the ReplaceMember can end and a
// restore bring A back. A group a leader answered still errors.
test("a group no leader answers in ASKS_MAX asks ends unmoved and pages; one a leader answered still errors", async () => {
  const cfg = { normal: P([V(0), V(1), V(2)], 0) };
  const env = { sites: SITES, EXPIRE: workflow([]) };
  env.MEMBER_0 = ns(async () => assert.fail("the lost member was asked"));
  env.MEMBER_1 = ns(async () => new Response("member not joined", { status: 409 }));
  env.MEMBER_2 = ns(async (name, url) =>
    ok(url.endsWith("/campaign") ? { verdict: "started" } : { error: { notLeader: { term: 2, leader: null, config: { index: 1, config: cfg } } } }));
  const pages = [];
  const error = console.error;
  console.error = (line) => pages.push(line);
  try {
    const event = { instanceId: "g5", payload: { from: 0, to: 3, dead: true, chain: "tokens:953", row: { site: 1, do_name: "repo:7#1#f1" },
      rows: [{ site: 1, do_name: "repo:7#1#f1" }, { site: 2, do_name: "repo:7#1#f2" }] } };
    const step = new Step();
    const out = await group(env, event, step);
    assert.equal(out.chain, "tokens:953");
    assert.match(out.unmoved, /no leader after 720 asks: no live joined voter quorum without site 0/);
    // A replay of the finished run pages nothing more.
    await group(env, event, step);
    assert.deepEqual(pages, ["PAGE graft-workflows: tokens:953 unmoved: " + out.unmoved]);
  } finally {
    console.error = error;
  }
  // A leader that keeps holding its step is not unmoved.
  env.MEMBER_1 = ns(async () => ok({ step: "Joint", error: "catching up", config: [1, cfg] }));
  const held = { instanceId: "g6", payload: { from: 0, to: 3, dead: true, chain: "repo:7", row: { site: 1, do_name: "repo:7#1#f1" } } };
  await assert.rejects(group(env, held, new Step()), new RegExp(`repo:7: not done after ${ASKS_MAX} asks`));
});

test("a coordinator finishes with its unmoved groups listed, and still errors on an errored one", async () => {
  const env = coordinatorEnv([]);
  const why = "no leader after 720 asks: no live joined voter quorum without site 0";
  env.GROUP.get = async (id) => ({
    status: async () => (id.endsWith("repo_8") ? { status: "complete", output: { chain: "repo:8", asks: 720, unmoved: why } }
      : { status: "complete", output: { chain: "repo:7", asks: 3, removed: "repo:7#2#f0" } }),
  });
  const event = { instanceId: "01JC0000000000000000000003", payload: { from: 0, to: 3, dead: true, home: null } };
  assert.deepEqual(await coordinate(env, event, new Step()), { groups: 2, unmoved: [{ chain: "repo:8", why }] });
  env.GROUP.get = async (id) => ({
    status: async () => (id.endsWith("repo_8") ? { status: "errored", error: { message: "expiry: boom" } } : { status: "complete" }),
  });
  const again = { instanceId: "01JC0000000000000000000004", payload: { from: 0, to: 3, dead: true, home: null } };
  await assert.rejects(coordinate(env, again, new Step()), /repo:8 failed: expiry: boom/);
});

// m6aL's restore: every group the replace moved had been led from the spare, then idled; its voters' promises lapsed
// and each answered notLeader naming no leader. A restore is not dead, and asked none of them to campaign. The rule is
// every move kind's: a dead replace, a restore (a `home`), and a live move with no home.
for (const [kind, spec] of [
  ["replace", { from: 0, to: 3, dead: true, home: null }],
  ["restore", { from: 3, to: 0, dead: false, home: 0 }],
  ["home", { from: 3, to: 0, dead: false, home: null }],
]) {
  test(`a ${kind} group whose voters name no leader asks one to campaign, then steps`, async () => {
    const cfg = { normal: P([V(spec.from === 0 ? 0 : 3, 2), V(1), V(2)], 1) };
    const asked = [];
    let led = false;
    const env = { sites: SITES, EXPIRE: workflow([]) };
    const none = { error: { notLeader: { term: 4, leader: null, config: { index: 28, config: cfg } } } };
    const lost = async () => (spec.dead ? assert.fail("the lost member was asked") : ok(none));
    env.MEMBER_0 = ns(lost);
    env.MEMBER_3 = ns(lost);
    env.MEMBER_1 = ns(async (name, url) => {
      asked.push(`1${url.slice(url.lastIndexOf("/"))}`);
      if (url.endsWith("/campaign")) {
        led = true;
        return ok({ verdict: "started" });
      }
      return ok(led ? { step: "Done", ok: { step: "Done" }, config: [28, cfg] } : none);
    });
    env.MEMBER_2 = ns(async () => ok(none));
    const event = { instanceId: `g7-${kind}`, payload: { ...spec, chain: "repo:7", row: { site: 1, do_name: "repo:7#1#f1" } } };
    const out = await group(env, event, new Step());
    assert.ok(asked.includes("1/campaign"), `no campaign was asked: ${asked}`);
    assert.ok(!("unmoved" in out), `the ${kind} ended unmoved: ${JSON.stringify(out)}`);
  });
}

// repo:0 on graft-m6a (BM-6's restore, 2026-12-01): three placement tries of different generations, none ever formed.
// Every ask answered `notLeader` with no config, no leader, term 1 and `meta.configIndex` 0, and every campaign
// `bootstrapping`, for 720 asks: an hour holding the coordinator's poll cursor. It now ends `never formed` once each
// member the rows name has answered so, after NEVER_FORMED_ASKS, and pages once naming the generations.
const EMPTY = { error: { notLeader: { config: null, leader: null, term: 1 } }, meta: { configIndex: 0, leader: null, term: 1 } };

function neverFormedEnv(answer2) {
  const asked = [];
  const env = { sites: SITES, EXPIRE: workflow([]) };
  const member = (s, answer) =>
    ns(async (name, url) => {
      asked.push(`${name}${url.slice(url.lastIndexOf("/"))}`);
      if (url.endsWith("/campaign")) return ok({ verdict: "bootstrapping" });
      return answer(name);
    });
  env.MEMBER_0 = member(0, () => ok(EMPTY));
  env.MEMBER_2 = member(2, answer2);
  return { env, asked };
}

const repo0 = (instanceId) => ({
  instanceId,
  payload: { from: 3, to: 0, dead: false, home: 0, chain: "repo:0", row: { site: 0, do_name: "repo:0#1795514676#f0" },
    rows: [{ site: 0, do_name: "repo:0#1795514676#f0" }, { site: 2, do_name: "repo:0#1795514675#f0" }] },
});

test("a group no member of which ever formed ends never formed after NEVER_FORMED_ASKS and pages its generations", async () => {
  const { env, asked } = neverFormedEnv(() => ok(EMPTY));
  const pages = [];
  const error = console.error;
  console.error = (line) => pages.push(line);
  try {
    const step = new Step();
    const out = await group(env, repo0("g8"), step);
    assert.equal(out.asks, NEVER_FORMED_ASKS);
    assert.equal(out.unmoved, "never formed: no member holds a committed config (generations 1795514675, 1795514676)");
    assert.ok(asked.includes("repo:0#1795514675#f0/move") && asked.includes("repo:0#1795514676#f0/move"), `${asked}`);
    await group(env, repo0("g8"), step);
    assert.deepEqual(pages, [`PAGE graft-workflows: repo:0 unmoved: ${out.unmoved}`]);
  } finally {
    console.error = error;
  }
});

test("a group that forms during the move keeps asking and moves", async () => {
  const cfg = { normal: P([V(3, 2), V(1), V(2)], 0) };
  // Site 2's member answers empty to its first 2 asks, so every member has answered empty; then, its bootstrap stored
  // by a quorum, it campaigns for term 2 with no config applied yet, for its next 20 asks, past NEVER_FORMED_ASKS in
  // all; then it names a config and itself as leader, and steps to Done. Site 0's stays empty throughout, so only the
  // term-2 answers keep the group going.
  let m = 0;
  const { env } = neverFormedEnv(() => {
    m++;
    if (m <= 2) return ok(EMPTY);
    if (m <= 22) return ok({ error: { notLeader: { config: null, leader: null, term: 2 } }, meta: { configIndex: 0, leader: null, term: 2 } });
    if (m === 23) return ok({ error: { notLeader: { term: 2, leader: 2, config: { index: 1, config: cfg } } }, meta: { configIndex: 1, term: 2 } });
    return ok({ step: "Done", ok: { step: "Done" }, config: [1, cfg] });
  });
  const out = await group(env, repo0("g9"), new Step());
  assert.ok(!("unmoved" in out), JSON.stringify(out));
  assert.ok(out.asks > NEVER_FORMED_ASKS, JSON.stringify(out));
  assert.equal(m, 24);
});

test("a member that never answers is no evidence: the group is not called never formed", async () => {
  const pages = [];
  const error = console.error;
  console.error = (line) => pages.push(line);
  try {
    for (const silent of [async () => { throw new Error("call timed out"); }, async () => new Response("member reset", { status: 503 })]) {
      const { env } = neverFormedEnv(silent);
      const out = await group(env, repo0(`g10-${pages.length}`), new Step());
      assert.match(out.unmoved, /^no leader after 720 asks/, JSON.stringify(out));
    }
  } finally {
    console.error = error;
  }
});

// M7-WP4: a split repository's metadata child `repo-meta:7` has its own registry rows (each member writes one on
// `/join`, as any voter does) on its own shard, 47 (`MemberRegistry::for_chain`), not its parent's 46. A replace and a
// restore each start a group instance for the child as for the parent, with the child's own rows, so the child moves
// with the site.
test("replace and restore carry a metadata child's registry row", async () => {
  for (const dead of [true, false]) {
    const log = [];
    const env = coordinatorEnv(log);
    const reg = env.REGISTRY_1;
    env.REGISTRY_1 = {
      idFromName: reg.idFromName,
      get: (n) => ({
        fetch: async (url, init) =>
          n === "registry#47" && url.endsWith("/all_rows")
            ? ok([{ chain: "repo-meta:7", do_name: "repo-meta:7#1#f1", generation: 1, sites: [1, 2, 0] }])
            : reg.get(n).fetch(url, init),
      }),
    };
    const get = env.GROUP.get;
    env.GROUP.get = async (id) => {
      env.GROUP.status.get(id).status = "complete";
      return get(id);
    };
    const id = `01JC000000000000000000000${dead ? "R" : "S"}`;
    const event = { instanceId: id, payload: { from: 0, to: dead ? 3 : 0, dead, home: dead ? null : 0 } };
    const out = await coordinate(env, event, new Step());
    assert.equal(out.groups, 3, dead ? "replace" : "restore");
    const child = env.GROUP.status.get(`${id}-repo-meta_7`);
    assert.ok(child, `a group instance for the child: ${[...env.GROUP.status.keys()]}`);
    assert.equal(child.params.chain, "repo-meta:7");
    assert.deepEqual(child.params.rows, [{ site: 1, do_name: "repo-meta:7#1#f1" }]);
    assert.equal(child.params.dead, dead);
  }
});

// ---- M7-WP5: `LeaveEvaluation` steps ----

test("accountShard is graftyard_identity::account_shard", async () => {
  const { accountShard } = await import("../move.mjs");
  assert.deepEqual(await Promise.all([1, 7100001, 123456789].map(accountShard)), [24, 708, 35]);
});

const TRI = { name: "Tri", sites: [0, 1, 2], home: 0, generation: 2, moving_from: null, at: 5 };

// The evaluation site 0's registry: the four system families, two owners' chains, and a repository, every row placed
// `Solo` on site 0; and one row on site 0 already moved (sites [0, 1, 2]), which no step moves again.
function leaveEnv(log) {
  const row = (chain, g = 1, sites = [0]) => ({ chain, do_name: `${chain}#${g}#f0`, generation: g, sites });
  const rows = {
    1: [row("release")],
    2: [row("ids"), row("names:24"), row("names:708")],
    3: [row("tokens:4"), row("authz:1"), row("authz:7100001"), row("repo:9")],
    4: [row("repo:10", 2, [0, 1, 2])],
  };
  const env = { sites: SITES, GROUP: workflow(log) };
  env.REGISTRY_0 = ns(async (name) => ok(rows[Number(name.split("#")[1])] ?? []));
  return env;
}

test("a system step moves only its family's Solo groups to the step's record", async () => {
  const log = [];
  const env = leaveEnv(log);
  env.GROUP.get = async (id) => ({ status: async () => ({ status: "complete", id }) });
  const event = { instanceId: "01JC0000000000000000000010-2", payload: { leave: { chain: "Names", from: 0, to: TRI } } };
  assert.deepEqual(await coordinate(env, event, new Step()), { chain: "Names", groups: 2 });
  const started = [...env.GROUP.status.entries()].map(([id, v]) => [id, v.params.chain, v.params.target]);
  assert.deepEqual(started, [
    ["01JC0000000000000000000010-2-names_24", "names:24", TRI],
    ["01JC0000000000000000000010-2-names_708", "names:708", TRI],
  ]);
});

// The owners' `Names` shards on site 0 (`names:24` holds owners 1 and 7103156, `names:708` holds 7100001), answering
// reads, `{"solo": site}` included, and commits over `records`. 7103156 never created its `Authz` chain, so no
// `authz:` row names it (F251). `stuck` refuses every `MovePlacement` for that owner.
function ownersEnv(log, stuck = null) {
  const env = leaveEnv(log);
  const solo = { name: "Solo", sites: [0], home: 0, generation: 1, moving_from: null, at: 1 };
  const records = new Map([[1, { ...solo }], [7100001, { ...solo }], [7103156, { ...solo }]]);
  const shardOf = (o) => (o === 7100001 ? 708 : 24);
  const commits = [];
  env.MEMBER_0 = ns(async (name, url, init) => {
    const b = JSON.parse(init.body);
    if (b.q?.solo !== undefined) {
      const owners = [...records].filter(([o, r]) => `names:${shardOf(o)}#1#f0` === name && r.name === "Solo");
      return ok({ value: { solo: owners.map(([o]) => o) } });
    }
    const owner = b.q?.placement ?? b.cmd?.op?.MovePlacement?.owner ?? b.cmd?.op?.FinishMove?.owner;
    assert.equal(name, `names:${shardOf(owner)}#1#f0`);
    if (url.endsWith("/read")) return ok({ value: { placement: records.get(owner) } });
    const op = b.cmd.op;
    assert.deepEqual(b.cmd.cred, { account: null, key: null });
    commits.push(Object.keys(op)[0] + " " + owner);
    const r = records.get(owner);
    if (op.MovePlacement) {
      if (owner === stuck) return ok({ done: { ok: { index: 3 } } });
      // Every group moves only after every record is written.
      assert.equal(env.GROUP.status.size, 0);
      records.set(owner, { ...op.MovePlacement, generation: r.generation + 1, moving_from: r });
    } else {
      assert.equal(op.FinishMove.generation, r.generation);
      records.set(owner, { ...r, moving_from: null });
    }
    return ok({ done: { ok: { index: 3 } } });
  });
  env.GROUP.get = async (id) => ({ status: async () => ({ status: "complete", id }) });
  return { env, records, commits };
}

test("the owners' step writes each Solo owner record, moves the other groups, then finishes each owner", async () => {
  const { env, records, commits } = ownersEnv([]);
  const event = { instanceId: "01JC0000000000000000000010-4", payload: { leave: { chain: null, from: 0, to: TRI } } };
  const step = new Step();
  assert.deepEqual(await coordinate(env, event, step), { owners: 3, groups: 3 });
  // F251: 7103156 has no `authz:` row and still moves, found on its `Names` shard.
  assert.deepEqual(commits, [
    "MovePlacement 1",
    "MovePlacement 7100001",
    "MovePlacement 7103156",
    "FinishMove 1",
    "FinishMove 7100001",
    "FinishMove 7103156",
  ]);
  assert.deepEqual([...env.GROUP.status.values()].map((v) => v.params.chain), ["authz:1", "authz:7100001", "repo:9"]);
  for (const r of records.values()) assert.deepEqual([r.name, r.generation, r.moving_from], ["Tri", 2, null]);
  // A replay from the start writes nothing again: each record step reads first.
  const again = new Step();
  await coordinate(env, event, again);
  assert.equal(commits.length, 6);
});

test("the owners' step does not end while an owner record is still Solo (F251)", async () => {
  const { env, records } = ownersEnv([], 7103156);
  const event = { instanceId: "01JC0000000000000000000010-4", payload: { leave: { chain: null, from: 0, to: TRI } } };
  await assert.rejects(coordinate(env, event, new Step()), /owners still Solo on site 0: 7103156/);
  assert.equal(records.get(7103156).name, "Solo");
});

test("a leave group asks /move with the target record and starts no expiry", async () => {
  const before = { normal: P([V(0)], 0) };
  const after = { normal: P([V(0), V(1, 2), V(2, 3)], 0) };
  let n = 0;
  const env = { sites: SITES, EXPIRE: workflow([]) };
  env.MEMBER_0 = ns(async (_name, _url, init) => {
    assert.deepEqual(JSON.parse(init.body), { to: TRI });
    n++;
    if (n < 5) return ok({ step: n % 2 ? "Grow" : "Leave", ok: { configIndex: n + 1 }, config: [n + 1, before] });
    return ok({ step: "Done", ok: { step: "Done" }, config: [6, after] });
  });
  const event = {
    instanceId: "01JC0000000000000000000010-0-release",
    payload: { from: 0, to: 0, dead: false, target: TRI, chain: "release", row: { site: 0, do_name: "repo:7#1#f0" } },
  };
  assert.deepEqual(await group(env, event, new Step()), { chain: "release", asks: 5, removed: null });
  assert.equal(env.EXPIRE.status.size, 0);
});

test("graft-ops' handler takes a LeaveEvaluation step's instance name", async () => {
  const env = { MOVE: workflow([]) };
  const url = "https://workflows/move/01JC0000000000000000000010-3";
  const spec = { leave: { chain: "Tokens", from: 0, to: TRI } };
  assert.equal((await handle(new Request(url, { method: "POST", body: JSON.stringify(spec) }), env)).status, 200);
  assert.deepEqual(env.MOVE.status.get("01JC0000000000000000000010-3").params, spec);
  assert.equal((await handle(new Request("https://workflows/move/01JC0000000000000000000010-x"), env)).status, 404);
});
