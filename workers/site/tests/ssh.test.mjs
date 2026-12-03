// The SSH front's object and outbound handler (`workers/site/ssh.mjs`). Run with
// `node --test 'workers/site/tests/*.test.mjs'`. A fake `ctx.container` whose port 22 behaves as B0-24d measured: the
// first connections to a cold container close with no bytes, later ones send graft-sshd's banner.
import { test } from "node:test";
import assert from "node:assert/strict";
import * as nodeCrypto from "node:crypto";
import * as ssh from "../ssh.mjs";

// A socket whose readable yields `chunks` and whose writable records what it is given.
function socket(chunks) {
  const written = [];
  return {
    written,
    opened: Promise.resolve({}),
    readable: new ReadableStream({
      start(c) {
        for (const x of chunks) c.enqueue(new TextEncoder().encode(x));
        c.close();
      },
    }),
    writable: new WritableStream({ write: (b) => written.push(new TextDecoder().decode(b)) }),
    close() {},
  };
}

function object({ coldTries = 2, image = "registry/sshfront@sha256:1" } = {}) {
  const intercepts = [];
  const starts = [];
  const destroys = [];
  let tries = 0;
  const container = {
    running: false,
    images: image ? { ssh: image } : {},
    async interceptOutboundHttp(host, target) {
      intercepts.push({ host, props: target.props, running: this.running });
    },
    start(o) {
      starts.push(o);
      this.running = true;
    },
    async destroy(reason) {
      destroys.push(reason);
      this.running = false;
    },
    timeout: 0,
    async setInactivityTimeout(ms) {
      this.timeout = ms;
    },
    // Settles only when the container stops, which no test does, so each call stays pending.
    monitors: 0,
    monitor() {
      this.monitors++;
      return new Promise(() => {});
    },
    getTcpPort(p) {
      assert.equal(p, 22);
      return { connect: () => (++tries <= coldTries ? socket([]) : socket(["SSH-2.0-graftyard\r\n", "rest"])) };
    },
  };
  let alarm = null;
  const o = {
    ctx: {
      container,
      storage: { m: new Map(), async put(k, v) { this.m.set(k, v); }, async get(k) { return this.m.get(k); }, async setAlarm(t) { alarm = t; } },
      exports: { SshOutbound: ({ props }) => ({ props }) },
    },
    slept: 0,
    async sleep(ms) {
      this.slept += ms;
    },
  };
  return { o, intercepts, starts, destroys, tries: () => tries, alarm: () => alarm };
}

test("a cold front is retried until graft-sshd's banner, which reaches the client first, then the rest", async () => {
  const f = object({ coldTries: 3 });
  const client = socket(["SSH-2.0-OpenSSH_10.6\r\n"]);
  await ssh.connect(f.o, client);
  assert.equal(f.tries(), 4);
  assert.deepEqual(client.written, ["SSH-2.0-graftyard\r\n", "rest"]);
  // Both intercepts registered before the start, with no Internet, on the image map's `ssh` image, once.
  assert.deepEqual(f.intercepts.map((i) => [i.host, i.props.host, i.running]), [["keys.graft", "keys", false], ["git.graft", "git", false]]);
  assert.equal(f.starts.length, 1);
  assert.deepEqual(f.starts[0], { image: "registry/sshfront@sha256:1", instance: "basic", enableInternet: false });
});

test("a front that never sends its banner closes the client with nothing written", async () => {
  const f = object({ coldTries: Infinity });
  const client = socket([]);
  let closed = false;
  client.close = () => (closed = true);
  await ssh.connect(f.o, client, 50);
  assert.ok(closed);
  assert.deepEqual(client.written, []);
  assert.ok(f.tries() > 1, "retried before giving up");
});

test("F170: a session gives up on a front with no banner by BANNER_WAIT_MS, under the edge's 10 s, and the start goes on", async () => {
  assert.ok(ssh.BANNER_WAIT_MS < 10_000, "the object must give up inside the edge's FRONT_WAIT");
  // A clock that only `sleep` moves, so the default wait is measured, not waited.
  const now = Date.now;
  let t = 1_000_000;
  Date.now = () => t;
  try {
    const f = object({ coldTries: Infinity });
    f.o.sleep = async (ms) => (t += ms);
    const client = socket([]);
    let closed = false;
    client.close = () => (closed = true);
    await ssh.connect(f.o, client);
    assert.ok(closed);
    assert.deepEqual(client.written, []);
    assert.ok(t - 1_000_000 >= ssh.BANNER_WAIT_MS - ssh.RETRY_MS && t - 1_000_000 <= ssh.BANNER_WAIT_MS + ssh.RETRY_MS,
      `gave up after ${t - 1_000_000} ms`);
    // The container it started is left starting, not destroyed, and the next session takes it without a second start.
    assert.equal(f.starts.length, 1);
    assert.deepEqual(f.destroys, []);
    assert.equal(f.o.ctx.container.running, true);
  } finally {
    Date.now = now;
  }
});

test("a version with no ssh image refuses to start and says why", async () => {
  const f = object({ image: null });
  await assert.rejects(ssh.open(f.o, 0), /no image "ssh"/);
});

// The script's own `SITE` binding, whose `/_graftyard/ssh/active` answers `status` with the `Release` view's slot.
function site(active, status = 200) {
  const calls = [];
  return {
    calls,
    async fetch(url) {
      calls.push(String(url));
      return status === 200 ? Response.json({ active }) : new Response("no Release view yet", { status });
    },
  };
}

test("SshOutbound serves the host-key slots on keys.graft and forwards git.graft to EDGE only", async () => {
  const env = {
    SSH_HOST_KEY_A: { get: async () => "A-PEM" },
    SSH_HOST_KEY_B: { get: async () => "B-PEM" },
    SITE: site("A"),
    EDGE: { fetch: async (r) => new Response(`edge saw ${new URL(r.url).pathname}${new URL(r.url).search} ${r.headers.get("x-graftyard-ssh-key")}`) },
  };
  const keys = await ssh.outbound({ host: "keys" }, env, new Request("http://keys.graft/slots"));
  assert.deepEqual(await keys.json(), { active: "A", slots: { A: "A-PEM", B: "B-PEM" } });
  assert.deepEqual(env.SITE.calls, ["https://site/_graftyard/ssh/active"]);
  assert.equal((await ssh.outbound({ host: "keys" }, env, new Request("http://keys.graft/other"))).status, 404);
  const req = new Request("http://git.graft/o/r.git/info/refs?service=git-upload-pack", { headers: { "x-graftyard-ssh-key": "ab" } });
  assert.equal(await (await ssh.outbound({ host: "git" }, env, req)).text(), "edge saw /o/r.git/info/refs?service=git-upload-pack ab");
  assert.equal((await ssh.outbound({}, env, new Request("http://elsewhere/"))).status, 403);
  assert.equal((await ssh.outbound({ host: "git" }, { ...env, EDGE: undefined }, req)).status, 503);
});

test("keys.graft's active slot is the Release view's: slot B after a Rotate switch, with no variable", async () => {
  const env = { SSH_HOST_KEY_A: { get: async () => "A-PEM" }, SSH_HOST_KEY_B: { get: async () => "B-PEM" }, SITE: site("B") };
  const keys = await ssh.outbound({ host: "keys" }, env, new Request("http://keys.graft/slots"));
  assert.equal(keys.status, 200);
  assert.deepEqual(await keys.json(), { active: "B", slots: { A: "A-PEM", B: "B-PEM" } });
});

test("keys.graft answers 503 while the active slot is unknown, so graft-sshd retries rather than guess", async () => {
  const keysEnv = { SSH_HOST_KEY_A: { get: async () => "A-PEM" }, SSH_HOST_KEY_B: { get: async () => "B-PEM" } };
  const req = () => new Request("http://keys.graft/slots");
  // The view has no entries yet.
  assert.equal((await ssh.outbound({ host: "keys" }, { ...keysEnv, SITE: site(null, 503) }, req())).status, 503);
  // No `SITE` binding.
  assert.equal((await ssh.outbound({ host: "keys" }, keysEnv, req())).status, 503);
});

// When the platform stops the container after its last session, from the session's end: the object goes inactive
// only once nothing holds it, a pending `monitor()` holds it up to 15 minutes and an alarm wakes it [doc: Durable
// Object Container API, `monitor` and `setInactivityTimeout`], and the container then runs its inactivity timeout.
const MONITOR_HOLD_MS = 15 * 60_000;
function stopsAfter(f, sessionEnd) {
  const c = f.o.ctx.container;
  const inactive = Math.max(sessionEnd, c.monitors ? sessionEnd + MONITOR_HOLD_MS : 0, f.alarm() ?? 0);
  return inactive + c.timeout - sessionEnd;
}

test("a front's container stops within IDLE_MS of its last session's end, with nothing holding the object", async () => {
  // B0-24d: fronts whose last session ended at 05:01Z stopped at 06:16Z and 06:17Z, an hour and 15 minutes later.
  const f = object({ coldTries: 1 });
  await ssh.connect(f.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
  await ssh.connect(f.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
  const end = Date.now();
  assert.equal(f.starts.length, 1, "the second session reused the running container");
  assert.equal(f.o.ctx.container.timeout, ssh.IDLE_MS);
  assert.ok(stopsAfter(f, end) <= ssh.IDLE_MS, `stops ${stopsAfter(f, end) / 60_000} min after the session`);
});

test("a running front restarts once on a version that names another image, and on one no object recorded", async () => {
  const f = object({ coldTries: 0, image: "registry/sshfront@sha256:X" });
  const c = f.o.ctx.container;
  const session = () => ssh.connect(f.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
  await session();
  await session();
  assert.equal(f.starts.length, 1, "the same image keeps the running container");
  assert.deepEqual(f.destroys, []);
  assert.equal(await f.o.ctx.storage.get("image"), "registry/sshfront@sha256:X");
  // A new version whose image map names another `ssh` image.
  c.images = { ssh: "registry/sshfront@sha256:Y" };
  await session();
  await session();
  assert.deepEqual(f.destroys, ["sshfront: this version names another image"]);
  assert.deepEqual(f.starts.map((s) => s.image), ["registry/sshfront@sha256:X", "registry/sshfront@sha256:Y"]);
  assert.equal(await f.o.ctx.storage.get("image"), "registry/sshfront@sha256:Y");
  // The restart registers the intercepts again before its start.
  assert.deepEqual(f.intercepts.slice(2).map((i) => [i.host, i.running]), [["keys.graft", false], ["git.graft", false]]);

  // A container an object from before the `image` key started: running, nothing recorded.
  const old = object({ coldTries: 0, image: "registry/sshfront@sha256:Y" });
  old.o.ctx.container.running = true;
  await ssh.connect(old.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
  await ssh.connect(old.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
  assert.equal(old.destroys.length, 1);
  assert.deepEqual(old.starts.map((s) => s.image), ["registry/sshfront@sha256:Y"]);
  assert.equal(await old.o.ctx.storage.get("image"), "registry/sshfront@sha256:Y");
});

// A socket that stays open until `end()`, or until its writable is closed, as graft-sshd closes when its client does:
// its readable yields `first`, then nothing until it closes.
function held(first) {
  let ctl;
  const s = {
    readable: new ReadableStream({
      start(c) {
        ctl = c;
        if (first) c.enqueue(new TextEncoder().encode(first));
      },
    }),
    writable: new WritableStream({ write() {}, close: () => s.end() }),
    opened: Promise.resolve({}),
    end() {
      try {
        ctl.close();
      } catch {
        // already closed
      }
    },
    close() {
      this.end();
    },
  };
  return s;
}

// A running front whose container sockets stay open until a `destroy()` ends them all, as a kill does.
function live(env) {
  const f = object({ coldTries: 0 });
  const c = f.o.ctx.container;
  const sockets = [];
  c.getTcpPort = () => ({
    connect: () => {
      if (!c.running) return socket([]);
      const s = held("SSH-2.0-graftyard_2\r\n");
      sockets.push(s);
      return s;
    },
  });
  const destroy = c.destroy;
  c.destroy = async function (reason) {
    await destroy.call(this, reason);
    for (const s of sockets.splice(0)) s.end();
  };
  f.o.env = env;
  return f;
}
const tick = () => new Promise((r) => setTimeout(r, 10));

test("kill answers only on an SSH_KILL version, and destroys a running front with the sessions in flight counted", async () => {
  // A version without the variable, or with any other value, has no kill route and keeps the front running.
  for (const env of [undefined, {}, { SSH_KILL: "0" }, { SSH_KILL: "true" }]) {
    const f = live(env);
    await ssh.connect(f.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
    const r = await ssh.kill(f.o);
    assert.equal(r.status, 404, JSON.stringify(env));
    assert.deepEqual(f.destroys, []);
    assert.equal(f.o.ctx.container.running, true);
  }

  const f = live({ SSH_KILL: "1" });
  // Two sessions held open, and a third that ends before the kill: two are in flight.
  const a = held(), b = held(), done = held();
  const sa = ssh.connect(f.o, a), sb = ssh.connect(f.o, b), sd = ssh.connect(f.o, done);
  await tick();
  assert.equal((await ssh.status(f.o)).open, 3);
  done.end();
  await tick();
  const before = Date.now();
  const r = await ssh.kill(f.o);
  assert.equal(r.status, 200);
  const k = await r.json();
  assert.ok(k.at >= before && k.at <= Date.now());
  assert.equal(k.running, true);
  assert.equal(k.open, 2);
  assert.deepEqual(f.destroys, ["b024a kill"]);
  assert.equal(k.mode, "destroy");
  // The kill ended every session on the front, and the count with them.
  await Promise.all([sa, sb, sd]);
  assert.equal((await ssh.status(f.o)).open, 0);
  assert.equal(f.o.ctx.container.running, false);

  // A stopped front is not destroyed again.
  const again = await (await ssh.kill(f.o)).json();
  assert.deepEqual([again.running, again.open], [false, 0]);
  assert.deepEqual(f.destroys, ["b024a kill"]);
  // The next session starts it again, and is counted.
  const starts = f.starts.length;
  const next = held();
  const sn = ssh.connect(f.o, next);
  await tick();
  assert.equal(f.starts.length, starts + 1);
  assert.equal((await ssh.status(f.o)).open, 1);
  next.end();
  await ssh.kill(f.o);
  await sn;
});

test("a session that never got its banner is not counted in flight", async () => {
  const f = object({ coldTries: Infinity });
  f.o.env = { SSH_KILL: "1" };
  await ssh.connect(f.o, socket([]), 50);
  assert.equal((await ssh.status(f.o)).open, 0);
  assert.equal((await (await ssh.kill(f.o)).json()).open, 0);
});

test("status answers a running front's banner without CR/LF and never starts a stopped one", async () => {
  const f = object({ coldTries: 0, image: "registry/sshfront@sha256:Y" });
  assert.deepEqual(await ssh.status(f.o), { running: false, image: null, version_image: "registry/sshfront@sha256:Y", banner: null, open: 0, draining: false });
  assert.equal(f.starts.length, 0);
  assert.equal(f.tries(), 0, "a stopped front is not dialled");
  await ssh.connect(f.o, socket(["SSH-2.0-OpenSSH_10.6\r\n"]));
  assert.deepEqual(await ssh.status(f.o), {
    running: true,
    image: "registry/sshfront@sha256:Y",
    version_image: "registry/sshfront@sha256:Y",
    banner: "SSH-2.0-graftyard",
    open: 0,
    draining: false,
  });
  assert.equal(f.starts.length, 1, "status started nothing");
  assert.deepEqual(f.destroys, []);
});

// A running front whose graft-sshd drains on SIGTERM, as containers/ssh/server/main.go's `serveUntil` does: the
// listener closes, so a new connection gets no banner, the ones in flight keep going, and the container stops when
// the last ends. `exitOnDrain: false` keeps it running past its last connection, as one stuck past the bound.
function draining({ exitOnDrain = true } = {}) {
  const f = live({ SSH_KILL: "1" });
  const c = f.o.ctx.container;
  const signals = [];
  let listening = true;
  const open = [];
  const connect = c.getTcpPort().connect;
  c.getTcpPort = () => ({
    connect: () => {
      if (!c.running || !listening) return socket([]);
      const s = connect();
      open.push(s);
      const end = s.end.bind(s);
      s.end = () => {
        end();
        open.splice(open.indexOf(s), 1);
        if (!listening && !open.length && exitOnDrain) c.running = false;
      };
      return s;
    },
  });
  c.signal = (n) => {
    signals.push(n);
    if (n === 15) listening = false;
  };
  // A new container listens again.
  const start = c.start;
  c.start = function (opts) {
    listening = true;
    return start.call(this, opts);
  };
  // The drain bound's timer is kept, so a test fires it when it wants; a retry's sleep passes at once.
  const timers = [];
  f.o.sleep = (ms) => (ms === ssh.DRAIN_MS + ssh.DRAIN_SLACK_MS ? new Promise((r) => timers.push({ ms, fire: r })) : Promise.resolve());
  return { ...f, signals, timers, open };
}

test("a stop kill drains: SIGTERM, no new session on the draining front, the ones in flight finish", async () => {
  const f = draining();
  const a = held();
  const sa = ssh.connect(f.o, a);
  await tick();
  const r = await ssh.kill(f.o, "stop");
  const k = await r.json();
  assert.deepEqual([k.running, k.open, k.mode], [true, 1, "stop"]);
  assert.deepEqual(f.signals, [15], "SIGTERM, not a destroy");
  assert.deepEqual(f.destroys, []);
  assert.equal(f.o.ctx.container.running, true, "the container runs while it drains");
  assert.equal((await ssh.status(f.o)).draining, true);
  // A new session on the draining front is closed at once with no byte, so the edge tries the next site's front, and
  // it starts no container and does not wait out BANNER_WAIT_MS.
  const n = socket([]);
  let closed = false;
  n.close = () => (closed = true);
  const t0 = Date.now();
  await ssh.connect(f.o, n, 2000);
  assert.ok(closed);
  assert.deepEqual(n.written, []);
  assert.ok(Date.now() - t0 < 1000, "it did not wait for a banner");
  assert.equal(f.starts.length, 1, "no second container while one drains");
  // The session in flight keeps going and is counted until it ends; then graft-sshd exits.
  assert.equal((await ssh.status(f.o)).open, 1);
  a.end();
  await sa;
  assert.equal((await ssh.status(f.o)).open, 0);
  assert.equal(f.o.ctx.container.running, false);
  // The bound passes with the container already gone: nothing is destroyed.
  f.timers.find((t) => t.ms === ssh.DRAIN_MS + ssh.DRAIN_SLACK_MS).fire();
  await tick();
  assert.deepEqual(f.destroys, []);
  // The next session starts a new container, which is not draining.
  const b = held();
  const sb = ssh.connect(f.o, b);
  await tick();
  assert.equal(f.starts.length, 2);
  assert.equal((await ssh.status(f.o)).draining, false);
  b.end();
  await sb;
});

test("a stop kill destroys a container still running past the drain bound", async () => {
  const f = draining({ exitOnDrain: false });
  const a = held();
  const sa = ssh.connect(f.o, a);
  await tick();
  await ssh.kill(f.o, "stop");
  const t = f.timers.find((x) => x.ms === ssh.DRAIN_MS + ssh.DRAIN_SLACK_MS);
  assert.ok(t, "a destroy is set for the bound");
  assert.ok(ssh.DRAIN_MS + ssh.DRAIN_SLACK_MS < 15 * 60_000, "inside the platform's 15 minutes before SIGKILL");
  t.fire();
  await tick();
  assert.deepEqual(f.destroys, ["b024a stop: past the drain"]);
  await sa;
  assert.equal(f.o.ctx.container.running, false);
});

test("a platform SIGTERM, which the object never sees, also turns new sessions away at once", async () => {
  // The platform signals the container before a rollout or an inactivity stop; the object learns it only when the
  // container, which sent a banner before, closes a connection with none.
  const f = draining();
  const a = held();
  const sa = ssh.connect(f.o, a);
  await tick();
  f.o.ctx.container.signal(15);
  const n = socket([]);
  let closed = false;
  n.close = () => (closed = true);
  const t0 = Date.now();
  await ssh.connect(f.o, n, 2000);
  assert.ok(closed);
  assert.ok(Date.now() - t0 < 1000, "it did not retry the draining container for BANNER_WAIT_MS");
  assert.equal(f.starts.length, 1);
  assert.equal((await ssh.status(f.o)).draining, true);
  a.end();
  await sa;
});

test("a cold front that closes before its first banner is retried, not taken for a draining one", async () => {
  const f = object({ coldTries: 3 });
  const client = socket(["SSH-2.0-OpenSSH_10.6\r\n"]);
  await ssh.connect(f.o, client);
  assert.deepEqual(client.written, ["SSH-2.0-graftyard\r\n", "rest"]);
  assert.equal(f.tries(), 4);
});

test("kill refuses an unknown mode", async () => {
  const f = live({ SSH_KILL: "1" });
  assert.equal((await ssh.kill(f.o, "nuke")).status, 400);
  assert.deepEqual(f.destroys, []);
});

test("a stop kill on an object that has served no session yet still turns new sessions away at once", async () => {
  // The object was evicted and woke for the kill: its container runs, but this instance never saw a banner.
  const f = draining();
  f.o.ctx.container.running = true;
  await ssh.kill(f.o, "stop");
  const n = socket([]);
  let closed = false;
  n.close = () => (closed = true);
  const t0 = Date.now();
  await ssh.connect(f.o, n, 2000);
  assert.ok(closed);
  assert.ok(Date.now() - t0 < 1000, "it did not retry the draining container");
  assert.equal(f.starts.length, 0, "nothing started while it drains");
});

// F175: the `ssh-hops` line a session logs at its end. A container port that sends `banner`, then `reply` once it has
// read anything, and closes when its writable does or when `end()` is called; `stallAfter` writes are accepted, and
// the next one hangs until the port ends, as a hop that stopped carrying the client's bytes.
function port({ banner = "B\r\n", reply = "0123456789", stallAfter = Infinity } = {}) {
  const enc = new TextEncoder();
  let ctl, release;
  let writes = 0, replied = false;
  const s = {
    opened: Promise.resolve({}),
    readable: new ReadableStream({ start: (c) => { ctl = c; c.enqueue(enc.encode(banner)); } }),
    writable: new WritableStream({
      write() {
        if (++writes > stallAfter) return new Promise((_, rej) => (release = rej));
        if (!replied) { replied = true; ctl.enqueue(enc.encode(reply)); }
      },
      close: () => s.end(),
    }),
    end() {
      try { ctl.close(); } catch { /* already closed */ }
      release?.(new Error("the port closed"));
    },
    close() { this.end(); },
  };
  return s;
}

async function hops(f, client) {
  const log = console.log;
  const lines = [];
  console.log = (x) => lines.push(x);
  try {
    await ssh.connect(f.o, client);
  } finally {
    console.log = log;
  }
  const h = lines.map((l) => { try { return JSON.parse(l); } catch { return null; } }).filter((l) => l?.kind === "ssh-hops");
  assert.equal(h.length, 1, "one ssh-hops line a session");
  return h[0];
}

test("F175: a session logs each hop's bytes in each direction, once, at its end", async () => {
  const f = object({ coldTries: 0 });
  const p = port();
  f.o.ctx.container.getTcpPort = () => ({ connect: () => p });
  // The client sends 2 + 4 bytes; the container sends a 3-byte banner and a 10-byte reply.
  const client = socket(["ab", "cdef"]);
  const h = await hops(f, client);
  assert.deepEqual(client.written, ["B\r\n", "0123456789"]);
  assert.deepEqual([h.edgeIn.bytes, h.portOut.bytes, h.portIn.bytes, h.edgeOut.bytes], [6, 6, 13, 13]);
  for (const k of ["edgeIn", "portOut", "portIn", "edgeOut"]) assert.ok(h[k].lastMs >= 0 && h[k].lastMs <= h.ms, k);
  assert.deepEqual([h.upEnd, h.downEnd], ["closed", "closed"]);
});

test("F175: a hop that stops taking the client's bytes shows as the edge's count above the port's", async () => {
  const f = object({ coldTries: 0 });
  const p = port({ stallAfter: 1 });
  f.o.ctx.container.getTcpPort = () => ({ connect: () => p });
  // The client's second chunk is read from the edge's socket and never accepted by the port, until graft-sshd closes.
  const client = held();
  const enc = new TextEncoder();
  const done = hops(f, { ...client, readable: new ReadableStream({ start: (c) => { c.enqueue(enc.encode("ab")); c.enqueue(enc.encode("cdef")); } }) });
  await tick();
  p.end();
  const h = await done;
  assert.deepEqual([h.edgeIn.bytes, h.portOut.bytes], [6, 2]);
  assert.ok(h.edgeIn.lastMs >= h.portOut.lastMs);
  assert.deepEqual([h.portIn.bytes, h.edgeOut.bytes], [13, 13]);
  assert.match(h.upEnd, /the port closed/);
  assert.equal(h.downEnd, "closed");
});

// F182: an upload-pack answer through git.graft reaches graft-sshd byte for byte, and one line logs its length and
// SHA-256 once it ends, from a tee, in any chunking; any other path is passed on with no line.
test("SshOutbound logs an upload-pack answer's length and SHA-256 and passes it on unchanged", async () => {
  const parts = ["000dpackfile\n", "0010\u0001PACK\u0000\u0000\u0000\u0002", "0000"];
  const whole = new TextEncoder().encode(parts.join(""));
  const env = {
    EDGE: {
      fetch: async () => new Response(new ReadableStream({
        start(c) {
          for (const p of parts) c.enqueue(new TextEncoder().encode(p));
          c.close();
        },
      }), { status: 200, headers: { "content-type": "application/x-git-upload-pack-result" } }),
    },
  };
  const lines = [];
  const waits = [];
  const log = console.log;
  console.log = (l) => lines.push(l);
  // workerd's crypto.DigestStream, which Node lacks: a WritableStream whose `digest` resolves at close.
  const had = crypto.DigestStream;
  const Digest = class extends WritableStream {
    constructor(algo) {
      const { createHash } = nodeCrypto;
      const h = createHash(algo.replace("-", "").toLowerCase());
      let done;
      const p = new Promise((r) => (done = r));
      super({ write: (c) => h.update(c), close: () => done(new Uint8Array(h.digest()).buffer) });
      this.digest = p;
    }
  };
  crypto.DigestStream = Digest;
  try {
    const ctx = { waitUntil: (p) => waits.push(p) };
    const r = await ssh.outbound({ host: "git" }, env, new Request("http://git.graft/o/r.git/git-upload-pack", { method: "POST", body: "x" }), ctx);
    assert.equal(r.headers.get("content-type"), "application/x-git-upload-pack-result");
    assert.deepEqual(new Uint8Array(await r.arrayBuffer()), whole);
    await Promise.all(waits);
    const info = await ssh.outbound({ host: "git" }, env, new Request("http://git.graft/o/r.git/info/refs?service=git-upload-pack"), ctx);
    await info.arrayBuffer();
    await Promise.all(waits);
  } finally {
    console.log = log;
    crypto.DigestStream = had;
  }
  // Past the bound the answer streams: a reader that takes the head and stops reads at most one chunk past it from the
  // edge, and the line, logged at the cancel, counts what passed.
  let pulled = 0;
  const endless = new Response(new ReadableStream({
    pull(c) {
      pulled++;
      c.enqueue(new Uint8Array(1000).fill(pulled));
    },
  }, { highWaterMark: 0 }));
  const waits2 = [];
  const lines2 = [];
  console.log = (l) => lines2.push(l);
  crypto.DigestStream = Digest;
  try {
    const r = await ssh.answerLogged(endless, "/o/r.git/git-upload-pack", { waitUntil: (p) => waits2.push(p) }, 2999);
    const rd = r.body.getReader();
    const head = (await rd.read()).value;
    assert.equal(head.byteLength, 3000, "the head is every chunk read until past the bound, as one piece");
    assert.deepEqual([head[0], head[1000], head[2000]], [1, 2, 3]);
    await new Promise((d) => setTimeout(d, 20));
    assert.ok(pulled <= 4, `the edge's body was read ${pulled - 3} chunks past the head ahead of graft-sshd`);
    assert.equal((await rd.read()).value[0], 4, "then the rest streams in order");
    await rd.cancel();
    await Promise.all(waits2);
  } finally {
    console.log = log;
    crypto.DigestStream = had;
  }
  assert.equal(lines2.length, 1, lines2.join("\n"));
  const v2 = JSON.parse(lines2[0]);
  assert.deepEqual({ end: v2.end, sent: v2.sent, bytes: v2.bytes }, { end: "cancelled", sent: "stream", bytes: 4000 });
  const want = [...new Uint8Array(await crypto.subtle.digest("SHA-256", whole))].map((b) => b.toString(16).padStart(2, "0")).join("");
  assert.equal(lines.length, 1, lines.join("\n"));
  const v = JSON.parse(lines[0]);
  assert.deepEqual({ answer: v.answer, path: v.path, status: v.status, bytes: v.bytes, sha256: v.sha256, chunks: v.chunks, sent: v.sent, end: v.end },
    { answer: "outbound", path: "/o/r.git/git-upload-pack", status: 200, bytes: whole.byteLength, sha256: want, chunks: parts.map((p) => new TextEncoder().encode(p).byteLength), sent: "whole", end: "ok" });
});

// F182 #3781 (row f182, `decisions/OPEN-QUESTIONS.md`): the edge's ls-refs answer left SshOutbound in nine chunks and
// reached graft-sshd with the last chunk ahead of chunks 5 to 8. The stand-in intercept below does that to whatever
// chunks the Response's body is made of; an answer under the bound must still reach graft-sshd byte for byte.
test("F182: an upload-pack answer under the bound crosses the intercept as one piece, so a chunk reorder cannot change it", async () => {
  const sizes = [80, 27, 1045, 27, 1045, 27, 1045, 25, 241];
  const whole = new Uint8Array(sizes.reduce((a, b) => a + b));
  for (let i = 0; i < whole.length; i++) whole[i] = (i * 7 + (i >> 8)) & 0xff;
  const env = { EDGE: { fetch: async () => {
    let at = 0;
    let k = 0;
    return new Response(new ReadableStream({
      pull(c) {
        if (k === sizes.length) return c.close();
        c.enqueue(whole.slice(at, at + sizes[k]));
        at += sizes[k++];
      },
    }), { status: 200 });
  } } };
  // #3781's transport: chunk 9 delivered after chunk 4.
  const intercept = async (r) => {
    const got = [];
    const rd = r.body.getReader();
    for (;;) {
      const x = await rd.read();
      if (x.done) break;
      got.push(x.value);
    }
    if (got.length >= 9) got.splice(4, 0, got.splice(8, 1)[0]);
    const out = new Uint8Array(got.reduce((a, b) => a + b.byteLength, 0));
    let o = 0;
    for (const g of got) {
      out.set(g, o);
      o += g.byteLength;
    }
    return out;
  };
  const had = crypto.DigestStream;
  const log = console.log;
  const lines = [];
  crypto.DigestStream = class extends WritableStream {
    constructor() {
      let done;
      const p = new Promise((r) => (done = r));
      super({ close: () => done(new ArrayBuffer(32)) });
      this.digest = p;
    }
  };
  console.log = (l) => lines.push(l);
  try {
    const waits = [];
    const r = await ssh.outbound({ host: "git" }, env, new Request("http://git.graft/o/r.git/git-upload-pack", { method: "POST", body: "x" }), { waitUntil: (p) => waits.push(p) });
    assert.deepEqual(await intercept(r), whole);
    // An answer exactly at the bound is still one piece.
    const atBound = await ssh.answerLogged(await env.EDGE.fetch(), "/o/r.git/git-upload-pack", { waitUntil: (p) => waits.push(p) }, whole.length);
    assert.deepEqual(await intercept(atBound), whole);
    await Promise.all(waits);
  } finally {
    crypto.DigestStream = had;
    console.log = log;
  }
  assert.deepEqual(JSON.parse(lines[0]).chunks, sizes, "the edge's own chunks are still logged");
  assert.deepEqual(lines.map((l) => JSON.parse(l).sent), ["whole", "whole"]);
});
