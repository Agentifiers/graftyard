// The evaluation bundle's pump (`../pump.mjs`) on a fake site and fake storage. Run with
// `node --test 'workers/evaluation/tests/*.test.mjs'`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { Pump } from "../pump.mjs";

const { CRON_MS, RETRIES, CRON, AUDIT_CRON } = Pump;

// Durable Object storage as workerd's `localDisk` keeps it: sorted keys, one alarm. `fresh()` is the same storage
// after a restart.
class Storage {
  map = new Map();
  alarm = null;
  async get(k) {
    return this.map.get(k);
  }
  async put(k, v) {
    this.map.set(k, structuredClone(v));
  }
  async delete(ks) {
    for (const k of [ks].flat()) this.map.delete(k);
  }
  async list({ prefix, limit = Infinity }) {
    const keys = [...this.map.keys()].filter((k) => k.startsWith(prefix)).sort().slice(0, limit);
    return new Map(keys.map((k) => [k, structuredClone(this.map.get(k))]));
  }
  async getAlarm() {
    return this.alarm;
  }
  async setAlarm(t) {
    this.alarm = t;
  }
}

// The site: counts scheduled passes and answers each queue batch with `answer(messages)`.
function site(answer = () => ({ outcome: "ok", ackAll: false, retryBatch: { retry: false }, explicitAcks: [], retryMessages: [] })) {
  const s = { passes: 0, crons: [], batches: [] };
  s.scheduled = async ({ cron }) => {
    s.passes++;
    s.crons.push(cron);
  };
  s.queue = async (_name, messages) => {
    s.batches.push(messages.map((m) => m.body));
    return answer(messages);
  };
  return s;
}

async function send(p, body, delay = 0) {
  const r = await p.fetch(new Request("https://pump/send", {
    method: "POST",
    body: JSON.stringify({ id: crypto.randomUUID(), fmt: "json", body, timestamp: Date.now(), attempts: 0, due: Date.now() + delay }),
  }));
  assert.equal(r.status, 200);
}

function at(t, f) {
  const now = Date.now;
  Date.now = () => t;
  return f().finally(() => {
    Date.now = now;
  });
}

test("two ticks in one period run one scheduled pass, also across a restart", async () => {
  const storage = new Storage();
  const s = site();
  const t0 = 100 * CRON_MS + 1_000;
  await at(t0, () => new Pump({ storage }, { SITE: s }).alarm());
  await at(t0 + 20_000, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.equal(s.passes, 1, "a second tick in the same minute ran another pass");
  assert.equal(storage.alarm, 101 * CRON_MS, "the next tick is the next period's start");
  await at(t0 + CRON_MS, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.equal(s.passes, 2, "the next period's tick runs one");
});

test("a pass that takes the process down is not run again in the same period after the restart", async () => {
  const storage = new Storage();
  const s = site();
  // The scheduled pass never returns: workerd exits under it, and only what was stored before it survives.
  const down = { scheduled: () => new Promise(() => {}) };
  const t0 = 300 * CRON_MS + 1_000;
  const now = Date.now;
  Date.now = () => t0;
  void new Pump({ storage }, { SITE: down }).alarm();
  await new Promise((ok) => setImmediate(ok));
  Date.now = now;
  await at(t0 + 5_000, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.equal(s.passes, 0, "the restarted pump ran the period's pass a second time");
});

test("a message is stored before the answer, delivered once acked, and kept across a restart until then", async () => {
  const storage = new Storage();
  let fail = true;
  const s = site((msgs) => fail
    ? { outcome: "ok", ackAll: false, retryBatch: { retry: true }, explicitAcks: [], retryMessages: [] }
    : { outcome: "ok", ackAll: false, retryBatch: { retry: false }, explicitAcks: msgs.map((m) => m.id), retryMessages: [] });
  const t0 = 500 * CRON_MS;
  await at(t0, () => send(new Pump({ storage }, { SITE: s }), { prsync: 1 }));
  assert.equal(storage.alarm, t0, "the send armed the alarm for the message");
  await at(t0, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.deepEqual(s.batches, [[{ prsync: 1 }]]);
  assert.equal((await storage.list({ prefix: "msg:" })).size, 1, "a retried message is kept");
  fail = false;
  await at(t0 + 1_000, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.equal(s.batches.length, 1, "not due before its retry delay");
  await at(t0 + 3_000, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.deepEqual(s.batches, [[{ prsync: 1 }], [{ prsync: 1 }]]);
  assert.equal((await storage.list({ prefix: "msg:" })).size, 0, "acked, so gone");
});

test("a delivery that throws keeps the batch, and a message is dropped after RETRIES attempts", async () => {
  const storage = new Storage();
  const s = site(() => {
    throw new Error("site down");
  });
  let calls = 0;
  const queue = s.queue;
  s.queue = (...a) => {
    calls++;
    return queue(...a);
  };
  let t = 900 * CRON_MS;
  await at(t, () => send(new Pump({ storage }, { SITE: s }), { mergeQueue: 1 }));
  for (let i = 0; i <= RETRIES; i++) {
    await at(t, () => new Pump({ storage }, { SITE: s }).alarm());
    t += 2_000;
  }
  assert.equal(calls, RETRIES + 1, "one first attempt and RETRIES retries");
  assert.equal((await storage.list({ prefix: "msg:" })).size, 0, `dropped after ${RETRIES} retries`);
});

test("a delayed message waits for its time", async () => {
  const storage = new Storage();
  const s = site();
  const t0 = 1_200 * CRON_MS;
  await at(t0, () => send(new Pump({ storage }, { SITE: s }), { exportFeed: 1 }, 15_000));
  await at(t0, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.equal(s.batches.length, 0);
  assert.equal(storage.alarm, t0 + 15_000, "the alarm is the message's time, before the next period");
  await at(t0 + 15_000, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.deepEqual(s.batches, [[{ exportFeed: 1 }]]);
});

test("each period runs one site job: the sweep, and every fifteenth the fold audit alone (F295)", async () => {
  const storage = new Storage();
  const s = site();
  for (let p = 1_500; p < 1_530; p++) await at(p * CRON_MS + 1_000, () => new Pump({ storage }, { SITE: s }).alarm());
  assert.equal(s.passes, 30, "one pass a period");
  assert.deepEqual(s.crons.map((c, i) => [1_500 + i, c]).filter(([, c]) => c === AUDIT_CRON), [[1_507, AUDIT_CRON], [1_522, AUDIT_CRON]]);
  assert.equal(s.crons.filter((c) => c === CRON).length, 28, "every other period is the sweep");
});
