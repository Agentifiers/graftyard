// B0-24a's port watcher, run beside the load (stop rule: the lead, 2026-12-02, below):
//   node tests/m6/hosted/b024a-portwatch.mjs <load dir>
// Every 5 s it reads <dir>/sessions.jsonl for new failed sessions. A failure in flight at a kill is the kill's: it
// ended within KILL_WINDOW_MS after a kill in the driver's own kill log (<dir>/kills.jsonl, `at` on Cloudflare's clock
// less the kill's orbClockOffsetMs; never the SshFront event's timestamp, which is the invocation's end) and its error
// is kill-shaped. Every other failure is background, and each source port it logged is bound by hand against
// github.com:22 (3 s, an SSH banner byte); a port that is dead there too is F177-class: it is added to the kernel's
// reservation (sudo sysctl) and to <dir>/f177-class.jsonl, and the row goes on (the failure still counts).
// Every reading goes to <dir>/portwatch.jsonl. It ends with the row (<dir>/row.done) or a stop.
// A stop is `portstop.json`, which the driver reads between sessions and stops on; the SIGTERM after it only cuts a
// session in flight short. d5's watcher found its driver with `pgrep` on `load <absolute dir>`, the driver ran with a
// relative dir, and the stop at 18:09:00Z reached no process: `driverPids` resolves the driver's own argument instead.
import { appendFileSync, existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";
import { driverPids } from "./b024a.mjs";

const isMain = import.meta.url === pathToFileURL(process.argv[1] ?? "").href;
const [dir] = process.argv.slice(2);
const KILL_WINDOW_MS = 1_000;
const killShaped = (e = "") => /closed by remote host|Connection closed by/.test(e);
const row = (f, v) => appendFileSync(`${dir}/${f}`, JSON.stringify({ at: new Date().toISOString(), ...v }) + "\n");
const jsonl = (f) => (existsSync(`${dir}/${f}`) ? readFileSync(`${dir}/${f}`, "utf8").trim().split("\n").filter(Boolean).flatMap((l) => { try { return [JSON.parse(l)]; } catch { return []; } }) : []);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// A port the probe cannot bind ("busy": errno 98, still held by a connection on this orb) was never tried, so it is
// neither dead nor alive. d6b's watcher read every bind failure as a dead port and shaped 9 failures f177
// (#3885, #4830, #8506, #8616, #12535, #13533, #15618, #17484, #19102), none on a dead-set port.
const PROBE = `
import socket, sys
lp = int(sys.argv[1]); ip = socket.gethostbyname("github.com")
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
try:
    s.bind(("", lp))
except OSError as e:
    print("busy:" + str(e)[:40]); sys.exit()
try:
    s.settimeout(3); s.connect((ip, 22)); print("ok" if s.recv(4).startswith(b"SSH") else "eof")
except socket.timeout: print("timeout")
except OSError as e: print("err:" + str(e)[:40])
`;
// A probe's answer is a dead port only when the port was bound and github.com:22 then gave no banner.
export const deadAnswer = (a) => a !== "ok" && a !== "eof" && !a.startsWith("busy");
export const probe = (port) => execFileSync("python3", ["-c", PROBE, String(port)], { encoding: "utf8" }).trim();
// A port the kernel holds back can still be bound by hand, so a reserved dead port probes as dead.
const reserve = (port) => {
  const now = readFileSync("/proc/sys/net/ipv4/ip_local_reserved_ports", "utf8").trim();
  execFileSync("sudo", ["-n", "sysctl", "-q", "-w", `net.ipv4.ip_local_reserved_ports=${[now, port].filter(Boolean).join(",")}`]);
  return readFileSync("/proc/sys/net/ipv4/ip_local_reserved_ports", "utf8").trim();
};

function stop(why, s) {
  writeFileSync(`${dir}/portstop.json`, JSON.stringify({ at: new Date().toISOString(), why, session: s }));
  try {
    const st = JSON.parse(readFileSync(`${dir}/state.json`, "utf8"));
    st.stopped ??= { at: Date.now(), why };
    writeFileSync(`${dir}/state.json`, JSON.stringify(st));
  } catch { /* the driver stores its own on SIGTERM */ }
  const pids = driverPids(dir);
  for (const p of pids) process.kill(p, "SIGTERM");
  row("portwatch.jsonl", { stop: why, n: s.n, killed: pids.length });
}

// d6's stop rule (the lead, 2026-12-02), which replaces d5's: a known product class or a one-off background failure no
// longer stops the row, since the gate allows 0.1%. The watcher still classes every background failure live and
// writes it to portwatch.jsonl (`shape`: f177 when a port is dead at github.com:22 too, which is reserved and the row
// goes on; f179, graft-sshd's key lookup gave up, read by the client as a publickey refusal; f180, a stall into the
// harness's 90 s session timeout; other). It stops the row on:
//   - an acknowledged push missing from the group log once the log is past it: two pushes that started after its ack
//     ended are logged, with the driver's log tail (`logged.jsonl`) read at least 2 min after the second's end;
//   - BACKGROUND_STOP background failures (kills apart, FRAME 2026-11-30), when 99.9% over a day's ~28k is out of reach.
// The cost stops are the driver's; the loop gate is the DO-request watcher's.
const BACKGROUND_STOP = 30;
const shape = (s, dead) => (dead.length ? "f177" : /Permission denied \(publickey\)/.test(s.err ?? "") ? "f179"
  : /\[b024a: session timeout\]/.test(s.err ?? "") ? "f180" : "other");

// A session's class is its last row: a restart reads them back, and a correction row (`corrected`) replaces a class.
const seen = new Set();
const cls = new Map();
for (const r of jsonl("portwatch.jsonl")) if (r.n) { seen.add(r.n); cls.set(r.n, r.cls); }
let background = [...cls.values()].filter((c) => c === "background").length;
for (; isMain;) {
  const kills = jsonl("kills.jsonl").filter((k) => !k.error).map((k) => k.at - (k.orbClockOffsetMs ?? 0));
  // The driver counts a kill in state.json before it kills, and logs its line only once the front is back (up to the
  // next kill): while one is unlogged, every failure waits for it. d6's #1394 ended 37 ms after kill 7, whose line
  // came after the 15 s this used to wait, and was counted background.
  let pending = false;
  try { pending = JSON.parse(readFileSync(`${dir}/state.json`, "utf8")).kills > jsonl("kills.jsonl").length; } catch { /* not yet */ }
  const sessions = jsonl("sessions.jsonl");
  for (const s of sessions) {
    if (s.ok || seen.has(s.n)) continue;
    const end = s.start + s.ms;
    if (pending) continue;
    // A failure that ended just before the next kill was logged waits for that kill's line.
    if (!kills.some((k) => k >= end - KILL_WINDOW_MS) && Date.now() - end < 15_000) continue;
    seen.add(s.n);
    const atKill = killShaped(s.err) && kills.some((k) => end - k >= -KILL_WINDOW_MS / 2 && end - k <= KILL_WINDOW_MS);
    if (atKill) { row("portwatch.jsonl", { n: s.n, cls: "inFlightAtKill", ports: s.ports ?? [] }); continue; }
    const ports = s.ports ?? [];
    const probes = ports.map((p) => ({ port: p, github: probe(p) }));
    const dead = probes.filter((p) => deadAnswer(p.github));
    for (const d of dead) {
      const reserved = reserve(d.port);
      row("f177-class.jsonl", { n: s.n, port: d.port, github: d.github, reserved });
    }
    background++;
    row("portwatch.jsonl", { n: s.n, cls: "background", shape: shape(s, dead), background, op: s.op, err: (s.err ?? "").slice(0, 160), probes });
    if (background >= BACKGROUND_STOP) { stop(`${background} background failures (kills apart): 99.9% over a day is out of reach`, s); process.exit(0); }
  }
  const logged = new Set(jsonl("logged.jsonl").map((x) => `${x.ref} ${x.sha}`));
  const tailAt = existsSync(`${dir}/logged.jsonl`) ? statSync(`${dir}/logged.jsonl`).mtimeMs : 0;
  const pushes = sessions.filter((s) => s.op === "push" && s.acked);
  for (const s of pushes) {
    if (logged.has(`${s.ref} ${s.sha}`)) continue;
    const after = pushes.filter((p) => p.start > s.start + s.ms && logged.has(`${p.ref} ${p.sha}`)).sort((a, b) => a.start - b.start);
    if (after.length >= 2 && tailAt >= after[1].start + after[1].ms + 120_000) {
      stop(`acknowledged push #${s.n} (${s.ref} ${s.sha}) is not in the group log, which holds #${after[0].n} and #${after[1].n} started after its ack`, s);
      process.exit(0);
    }
  }
  if (existsSync(`${dir}/row.done`) || existsSync(`${dir}/portstop.json`)) break;
  try { if (JSON.parse(readFileSync(`${dir}/state.json`, "utf8")).stopped) break; } catch { /* not yet */ }
  await sleep(5_000);
}
