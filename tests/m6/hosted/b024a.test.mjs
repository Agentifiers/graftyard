// B0-24a's reading (`b024a-judge.mjs`): `node --test tests/m6/hosted/b024a.test.mjs`. Every expected value is worked
// out by hand from the gate (build/BUILD-PLAN.md, M6-WP2: pass at 99.9%, fail under 99% or on a lost acknowledged
// push) and the plan's classes (tests/m6/results/m6-wp2.md), not from the code under test.
import { test } from "node:test";
import assert from "node:assert/strict";
import { judge, verdict } from "./b024a-judge.mjs";

const T0 = Date.parse("2026-11-30T01:45:00Z");
const S = 1000;

// The driver itself loads, and has every subcommand the plan and the day script name. Its imports resolve only when
// it is imported (b024a.mjs imported a missing `../am1/hosted/lib.mjs` until 340eb1e0). `lib.mjs` reads an install's
// token files at import, so this gives it stand-ins in a temporary folder; the driver runs nothing when imported.
test("the driver loads and has every subcommand", async () => {
  const { mkdtempSync, writeFileSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const d = mkdtempSync(`${tmpdir()}/b024a-load-`);
  for (const [f, v] of [["tools.token", "t0000000"], ["bed.token", "b0000000"], ["m3.json", "{}"], ["m3-tokens.txt", "member m0000000"], ["app.pem", ""]]) {
    writeFileSync(`${d}/${f}`, v);
  }
  Object.assign(process.env, { TOOLS_TOKEN_FILE: `${d}/tools.token`, BED_TOKEN_FILE: `${d}/bed.token`, M3_STATE: d });
  const { COMMANDS } = await import("./b024a.mjs");
  assert.deepEqual(Object.keys(COMMANDS).sort(), ["bf52", "drop-key", "kill", "load", "report", "setup"]);
  for (const [k, f] of Object.entries(COMMANDS)) assert.equal(typeof f, "function", k);
});

// F177: the load holds back every dead source port of the port survey (2026-12-01): the band 51001-51020 and the
// single ports outside it. The check reads the kernel's own syntax (comma-separated ports and ranges) on both sides
// and passes only when every dead port is held, and the SSH scripts' list (`ssh-ports.sh`) is the same one.
test("the dead source ports count as reserved only when every one of them is", async () => {
  const { readFileSync } = await import("node:fs");
  const { reserves, DEAD_PORTS } = await import("./b024a.mjs");
  assert.equal(DEAD_PORTS, "49152,49955,51001-51020");
  assert.match(readFileSync(new URL("./ssh-ports.sh", import.meta.url), "utf8"), /^ssh_ports_band=49152,49955,51001\-51020$/m);
  assert.equal(reserves("49152,49955,51001-51020\n", DEAD_PORTS), true);
  assert.equal(reserves("8080,49000-50000,51000-51030,60000\n", DEAD_PORTS), true);
  assert.equal(reserves("\n", DEAD_PORTS), false);
  // The band alone, as before the survey: the single dead ports are not held.
  assert.equal(reserves("51001-51020\n", DEAD_PORTS), false);
  // One port short at either end of the band, and a gap in its middle.
  assert.equal(reserves("49000-50000,51002-51020\n", DEAD_PORTS), false);
  assert.equal(reserves("49000-50000,51001-51019\n", DEAD_PORTS), false);
  assert.equal(reserves("49000-50000,51001-51009,51011-51020\n", DEAD_PORTS), false);
  // Each single dead port outside the band, missing alone.
  assert.equal(reserves("49152,51001-51020\n", DEAD_PORTS), false);
  assert.equal(reserves("49955,51001-51020\n", DEAD_PORTS), false);
  // A port next to a single dead one is not it.
  assert.equal(reserves("49151,49153,49954,49956,51001-51020\n", DEAD_PORTS), false);
});

// The dialer is OpenSSH's ProxyCommand: it records the connection's source port and passes the bytes through both
// ways, unchanged, keeping half-closes: here the server sends its banner and closes its side first, and the client's
// bytes sent after that still reach it, as OpenSSH's do after a server's half-close.
test("the SSH dialer logs its source port and passes bytes both ways", async () => {
  const { createServer } = await import("node:net");
  const { spawn } = await import("node:child_process");
  const { mkdtempSync, readFileSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  let peerPort;
  let got = "";
  const heard = new Promise((done) => {
    const srv = createServer({ allowHalfOpen: true }, (c) => {
      peerPort = c.remotePort;
      c.end("SSH-2.0-test\r\n");
      c.on("data", (d) => { got += d; });
      c.on("end", () => { srv.close(); done(); });
    });
    srv.listen(0, "127.0.0.1", () => {
      const file = `${mkdtempSync(`${tmpdir()}/b024a-dial-`)}/ports`;
      const p = spawn(process.execPath, [new URL("./b024a-dial.mjs", import.meta.url).pathname, "127.0.0.1", String(srv.address().port)],
        { env: { ...process.env, B024A_PORT_FILE: file } });
      let out = "";
      p.stdout.on("data", (d) => {
        out += d;
        if (out === "SSH-2.0-test\r\n") setTimeout(() => p.stdin.end("hi"), 100);
      });
      p.on("close", (code) => Object.assign(heard, { code, out, ports: readFileSync(file, "utf8") }));
    });
  });
  await heard;
  await new Promise((r) => setTimeout(r, 200));
  assert.equal(heard.out, "SSH-2.0-test\r\n");
  assert.equal(got, "hi");
  assert.equal(heard.code, 0);
  assert.deepEqual(heard.ports.split("\n").filter(Boolean).map(Number), [peerPort]);
});

// B0-24a d5's server close: graft-sshd (or a killed front) closes its side cleanly, and OpenSSH must see that close at
// once, as it does on a direct connection. Through the old dialer, which piped into `process.stdout` (never closed by
// Node), ssh waited on its own timers instead: 45 to 62 s in d5, `Connection to UNKNOWN port 65535 timed out` here at
// ConnectTimeout. Real OpenSSH, through the real dialer, against a server that sends its banner and then a FIN.
test("OpenSSH through the dialer sees a server's clean close at once", async () => {
  const { createServer } = await import("node:net");
  const { spawn } = await import("node:child_process");
  const srv = createServer({ allowHalfOpen: true }, (c) => {
    c.on("error", () => {});
    c.write("SSH-2.0-graftyard_2\r\n");
    setTimeout(() => c.end(), 300);
  });
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  const dial = new URL("./b024a-dial.mjs", import.meta.url).pathname;
  const t0 = Date.now();
  const r = await new Promise((done) => {
    const p = spawn("ssh", ["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
      "-o", "ConnectTimeout=8", "-o", `ProxyCommand=${process.execPath} ${dial} %h %p`, "-p", String(srv.address().port), "git@127.0.0.1", "true"]);
    let err = "";
    p.stderr.on("data", (d) => { err += d; });
    p.on("close", (code) => done({ code, err, ms: Date.now() - t0 }));
    setTimeout(() => p.kill("SIGKILL"), 15_000); // the old dialer's ssh never ends on its own
  });
  srv.close();
  assert.match(r.err, /Connection closed by/);
  assert.ok(r.ms < 4000, `ssh took ${r.ms} ms to see the close: ${r.err.trim()}`);
});

// A watcher stops the load by writing `portstop.json`: the driver reads it between sessions, stops, and exits, whatever
// the signal did. And `driverPids` finds the driver by its own `load <dir>` resolved against its working directory, as
// d5's driver ran (`load tests/m6/raw/b024a/d5`, relative), where d5's watcher matched an absolute path and found none.
// A real driver process: the stand-in install points every host at a closed local port, so its sessions fail fast and
// it never leaves this machine. With no account in its environment its cost reads fail too, which stops only after
// three 10-minute reads, and `LOG_SITE` spares the checker's last pass the leader search (20 s of retries here).
test("a driver started with a relative directory is found by it and exits on portstop.json", async () => {
  const { mkdtempSync, mkdirSync, writeFileSync, readFileSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { spawn } = await import("node:child_process");
  const home = mkdtempSync(`${tmpdir()}/b024a-stop-`);
  for (const [f, v] of [["tools.token", "t0000000"], ["bed.token", "b0000000"], ["m3.json", "{}"], ["m3-tokens.txt", "member m0000000"], ["app.pem", ""]]) {
    writeFileSync(`${home}/${f}`, v);
  }
  const stand = { TOOLS_TOKEN_FILE: `${home}/tools.token`, BED_TOKEN_FILE: `${home}/bed.token`, M3_STATE: home };
  Object.assign(process.env, stand);
  const { driverPids } = await import("./b024a.mjs");
  mkdirSync(`${home}/rows/d`, { recursive: true });
  writeFileSync(`${home}/rows/d/setup.json`, JSON.stringify({ tag: "t", key: `${home}/none`, known: `${home}/none`, repo: "o/r", chain: "repo:1" }));
  const closed = "http://127.0.0.1:9";
  const p = spawn(process.execPath, [new URL("./b024a.mjs", import.meta.url).pathname, "load", "rows/d", "--hours", "1", "--row-cap", "20"], {
    cwd: home, stdio: ["ignore", "pipe", "pipe"],
    env: { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(CLOUDFLARE|CF)_/.test(k))), LOG_SITE: "0", ...stand,
      GRAFT_EDGE: closed, GRAFT_TOOLS_EDGE: closed, HOST: "127.0.0.1" },
  });
  let out = "";
  p.stdout.on("data", (d) => { out += d; });
  p.stderr.on("data", (d) => { out += d; });
  const exited = new Promise((done) => p.on("exit", (code) => done(code)));
  try {
    // It reserves the dead ports first (sudo, as the load does); wait until it is loading, then find it.
    for (let i = 0; i < 100 && !/load start\/resume/.test(out); i++) await new Promise((r) => setTimeout(r, 100));
    assert.match(out, /load start\/resume/);
    // The row's cost stop is the argument as this process reads it (d6: $20 by the operator's ruling); the install's
    // and the account's stay fixed.
    for (let i = 0; i < 50 && !/cost stops/.test(out); i++) await new Promise((r) => setTimeout(r, 100));
    assert.match(out, /cost stops: row \$20 from .*install \$40 a UTC day, account \$200 a UTC day/);
    assert.deepEqual(driverPids(`${home}/rows/d`), [p.pid]);
    assert.deepEqual(driverPids(`${home}/rows`), []);
    writeFileSync(`${home}/rows/d/portstop.json`, JSON.stringify({ why: "session #1 failed in the background" }));
    const code = await Promise.race([exited, new Promise((r) => setTimeout(() => r("still running"), 15_000))]);
    assert.equal(code, 0, out.slice(-600));
    assert.match(JSON.parse(readFileSync(`${home}/rows/d/state.json`, "utf8")).stopped.why, /^portstop\.json: session #1/);
  } finally {
    p.kill("SIGKILL");
  }
});

// `--row-cap` sets the row's stop alone; without it the row stops at $10, as every row before d6 did.
test("the row's cost stop is an argument, $10 unless given, and the other stops are fixed", async () => {
  const { stops } = await import("./b024a.mjs");
  assert.deepEqual(stops(), { row: 10, install: 40, account: 200 });
  assert.deepEqual(stops(20), { row: 20, install: 40, account: 200 });
});

test("the verdict is the gate's, on both sides of each line", () => {
  assert.equal(verdict(1, 0), "pass");
  assert.equal(verdict(0.999, 0), "pass");
  assert.equal(verdict(0.9989, 0), "between");
  assert.equal(verdict(0.99, 0), "between");
  assert.equal(verdict(0.9899, 0), "fail");
  // One lost acknowledged push fails whatever the rate.
  assert.equal(verdict(1, 1), "fail");
});

test("failures fall in one class each, by the kill on the orb's clock", () => {
  // Cloudflare's clock runs 4 s ahead of the orb's: the kill is at T0 + 100 s on the orb's.
  const kills = [{ site: 0, at: T0 + 104 * S, orbClockOffsetMs: 4 * S, open: 1 }];
  const s = (n, start, ms, ok) => ({ n, op: "clone", start: T0 + start * S, ms: ms * S, ok });
  const sessions = [
    s(1, 98, 3, false), // running 98 to 101 s: in flight at 100 s
    s(2, 101, 2, false), // started 1 s after: after the kill, not in flight (with the wrong offset sign it would be)
    s(3, 219, 1, false), // 119 s after: inside the 2 minutes
    s(4, 222, 1, false), // 122 s after: background
    s(5, 102, 1, true), // ok sessions are in no failure class
    s(6, 300, 1, true),
    s(7, 400, 1, true),
    s(8, 500, 1, true),
  ];
  const r = judge({ sessions, kills });
  assert.deepEqual([r.failures.inFlight, r.failures.afterKill, r.failures.background], [1, 2, 1]);
  // The background rate is over the sessions outside every kill window: 4, 6, 7 and 8, one of them failed.
  assert.equal(r.failures.backgroundRate, 1 / 4);
  assert.equal(r.openAtKills, 1);
  assert.equal(r.successRate, 4 / 8);
  assert.equal(r.verdict, "fail");
});

test("a failure in flight at a kill is in flight even inside an earlier kill's window", () => {
  // Kills at 100 s and 160 s; a session from 150 s to 165 s started 50 s after the first and was running at the second.
  const kills = [{ site: 0, at: T0 + 100 * S }, { site: 1, at: T0 + 160 * S }];
  const r = judge({ sessions: [{ n: 1, op: "push", start: T0 + 150 * S, ms: 15 * S, ok: false }], kills });
  assert.deepEqual([r.failures.inFlight, r.failures.afterKill, r.failures.background], [1, 0, 0]);
});

test("an acknowledged push missing from the log fails the row; a failed push found there is reported", () => {
  const p = (n, ok, acked, sha) => ({ n, op: "push", start: T0 + n * 10 * S, ms: S, ok, acked, ref: `refs/heads/b024a/${n}`, sha });
  const sessions = [p(1, true, true, "a1"), p(2, true, true, "b2"), p(3, false, false, "c3")];
  const logged = ["refs/heads/b024a/1 a1", "refs/heads/b024a/3 c3", "refs/heads/b024a/2 zz"];
  const r = judge({ sessions, kills: [], logged });
  assert.deepEqual(r.pushes.lost.map((x) => x.n), [2], "the log names ref 2 at another commit");
  assert.equal(r.pushes.ackedInLog, 1);
  assert.equal(r.pushes.failedFoundInLog, 1);
  assert.equal(r.verdict, "fail");
});

test("sessions that overlap an orb pause are left out of every count and the span", () => {
  const sessions = [];
  for (let i = 0; i < 1000; i++) sessions.push({ n: i, op: "fetch", start: T0 + i * 10 * S, ms: 2 * S, ok: true });
  // A pause from 5,000 s to 5,500 s: sessions 500 to 550 overlap it, 51 of them (499 ends at 4,992 s).
  const pauses = [[T0 + 5000 * S, T0 + 5500 * S]];
  for (const x of sessions) if (x.start >= T0 + 5000 * S && x.start <= T0 + 5500 * S) x.ok = false;
  const r = judge({ sessions, kills: [], pauses });
  assert.equal(r.leftOutForPauses, 51);
  assert.equal(r.sessions, 949);
  assert.equal(r.successRate, 1);
  assert.equal(r.verdict, "pass");
  // First start 0 s, last end 9,992 s, less the 500 s pause.
  assert.equal(r.spanMs, (9992 - 500) * S);
});

test("the kills alone allow 1 - kills·d / (3 fronts · span): d = 1.8 s at one kill every 10 minutes is 99.9%", () => {
  const day = 86_400;
  const sessions = [];
  // A session every 6 s for a day, each 1.8 s, the last ending at the day's end.
  for (let t = 0; t + 1.8 <= day; t += 6) sessions.push({ n: sessions.length, op: "clone", start: T0 + t * S, ms: 1.8 * S, ok: true });
  const span = sessions.at(-1).start + sessions.at(-1).ms - T0;
  const kills = Array.from({ length: 144 }, (_, i) => ({ site: i % 3, at: T0 + (i * 600 + 3) * S, orbClockOffsetMs: 0, open: 0 }));
  const r = judge({ sessions, kills });
  assert.equal(r.meanSessionMs, 1800);
  assert.ok(Math.abs(r.ceilingFromKills - (1 - (144 * 1.8 * S) / (3 * span))) < 1e-12);
  assert.ok(Math.abs(r.ceilingFromKills - 0.999) < 1e-5, String(r.ceilingFromKills));
});

// d6b's watcher read a port it could not bind (errno 98, still held on the orb) as dead and shaped 9 failures f177.
// A held port is "busy", not dead; a bound port that gets no banner from github.com:22 is dead.
test("the port watcher reads a port it cannot bind as busy, not dead", async () => {
  const { createServer } = await import("node:net");
  const { mkdtempSync, writeFileSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  // The watcher imports the driver, whose `lib.mjs` reads token files at import: stand-ins, as above.
  const d = mkdtempSync(`${tmpdir()}/b024a-pw-`);
  for (const [f, v] of [["tools.token", "t0000000"], ["bed.token", "b0000000"], ["m3.json", "{}"], ["m3-tokens.txt", "member m0000000"], ["app.pem", ""]]) {
    writeFileSync(`${d}/${f}`, v);
  }
  process.env.TOOLS_TOKEN_FILE ??= `${d}/tools.token`;
  process.env.BED_TOKEN_FILE ??= `${d}/bed.token`;
  process.env.M3_STATE ??= d;
  const { probe, deadAnswer } = await import("./b024a-portwatch.mjs");
  const held = createServer();
  await new Promise((r) => held.listen(0, "0.0.0.0", r));
  try {
    const a = probe(held.address().port);
    assert.match(a, /^busy:/);
    assert.equal(deadAnswer(a), false);
  } finally {
    held.close();
  }
  for (const [a, dead] of [["ok", false], ["eof", false], ["timeout", true], ["err:[Errno 111] Connection refused", true], ["busy:[Errno 98] Address already in use", false]]) {
    assert.equal(deadAnswer(a), dead, a);
  }
});

// F182's row: `--kill-every-min 0` kills nothing (before it, a 0 period killed a front on every pass of the killer),
// and `--ops` gives each worker its own op. The driver runs against a stand-in tools edge that counts `/ssh_kill`
// calls; the same driver at a 0.01 min period must call it, so a stand-in that never hears a kill cannot pass.
test("a load with no kill period kills nothing, and one with a period does", async () => {
  const { mkdtempSync, mkdirSync, writeFileSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { spawn } = await import("node:child_process");
  const { createServer } = await import("node:http");
  const kills = [];
  const srv = createServer((q, r) => {
    if (q.url === "/ssh_kill") kills.push(Date.now());
    r.setHeader("content-type", "application/json");
    r.end(JSON.stringify({ at: Date.now(), running: false, open: 0 }));
  });
  await new Promise((done) => srv.listen(0, "127.0.0.1", done));
  const toolsEdge = `http://127.0.0.1:${srv.address().port}`;
  const home = mkdtempSync(`${tmpdir()}/b024a-nokill-`);
  for (const [f, v] of [["tools.token", "t0000000"], ["bed.token", "b0000000"], ["m3.json", "{}"], ["m3-tokens.txt", "member m0000000"], ["app.pem", ""]]) {
    writeFileSync(`${home}/${f}`, v);
  }
  const stand = { TOOLS_TOKEN_FILE: `${home}/tools.token`, BED_TOKEN_FILE: `${home}/bed.token`, M3_STATE: home };
  const run = async (name, args) => {
    const d = `${home}/${name}`;
    // Work trees already cloned, so the workers and the killer start at once.
    for (let w = 0; w < 3; w++) mkdirSync(`${d}/work-${w}/.git`, { recursive: true });
    writeFileSync(`${d}/setup.json`, JSON.stringify({ tag: "t", key: `${home}/none`, known: `${home}/none`, repo: "o/r", chain: "repo:1" }));
    const p = spawn(process.execPath, [new URL("./b024a.mjs", import.meta.url).pathname, "load", d, "--hours", "1", "--workers", "3", "--ops", "clone,clone,push", ...args], {
      cwd: home, stdio: ["ignore", "pipe", "pipe"],
      env: { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(CLOUDFLARE|CF)_/.test(k))), LOG_SITE: "0", ...stand,
        GRAFT_EDGE: "http://127.0.0.1:9", GRAFT_TOOLS_EDGE: toolsEdge, HOST: "127.0.0.1" },
    });
    let out = "";
    p.stdout.on("data", (b) => { out += b; });
    p.stderr.on("data", (b) => { out += b; });
    try {
      for (let i = 0; i < 100 && !/b024a workers:/.test(out); i++) await new Promise((r) => setTimeout(r, 100));
      await new Promise((r) => setTimeout(r, 3_000));
    } finally {
      p.kill("SIGKILL");
    }
    return out;
  };
  try {
    const none = await run("none", ["--kill-every-min", "0"]);
    assert.match(none, /b024a workers: clone,clone,push; kills none/, none.slice(-600));
    assert.equal(kills.length, 0, "a load with --kill-every-min 0 called /ssh_kill");
    const some = await run("some", ["--kill-every-min", "0.01"]);
    assert.match(some, /kills every 0\.01 min/);
    assert.ok(kills.length >= 2, `a 0.6 s period over 3 s made ${kills.length} kills`);
  } finally {
    srv.close();
  }
});

test("each worker runs its own op, mix cycles all three, and a bad list is refused", async () => {
  const { plan } = await import("./b024a.mjs");
  assert.deepEqual(plan({}), { ops: ["mix", "mix"], killEveryMs: 600_000 });
  assert.deepEqual(plan({ workers: "7", ops: "clone,clone,clone,clone,clone,clone,push", "kill-every-min": "0" }),
    { ops: ["clone", "clone", "clone", "clone", "clone", "clone", "push"], killEveryMs: null });
  assert.throws(() => plan({ workers: "7", ops: "clone,push" }), /each of 7 workers/);
  assert.throws(() => plan({ workers: "1", ops: "ls-remote" }), /--ops/);
  assert.throws(() => plan({ "kill-every-min": "-1" }), /not a period/);
});
