// B0-24a's port watcher, the stop rule the lead amended for d5 (2026-12-01), run beside the load:
//   node tests/m6/hosted/b024a-portwatch.mjs <load dir>
// Every 5 s it reads <dir>/sessions.jsonl for new failed sessions. A failure in flight at a kill is the kill's: it
// ended within KILL_WINDOW_MS after a kill in the driver's own kill log (<dir>/kills.jsonl, `at` on Cloudflare's clock
// less the kill's orbClockOffsetMs; never the SshFront event's timestamp, which is the invocation's end) and its error
// is kill-shaped. Every other failure is background, and each source port it logged is bound by hand against
// github.com:22 (3 s, an SSH banner byte):
//   - a port that is dead there too is F177-class: it is added to the kernel's reservation (sudo sysctl) and to
//     <dir>/f177-class.jsonl, and the row goes on (the failure still counts against the gate as written);
//   - a background failure with every port answering, or with no port logged (a TCP connect that never completed is
//     logged by no dialer), is not shown to be F177: the row stops, as the stopwatch stops it, and <dir>/portstop.json
//     says why, for the lead.
// Every reading goes to <dir>/portwatch.jsonl. It ends with the row (<dir>/row.done) or a stop.
// A stop is `portstop.json`, which the driver reads between sessions and stops on; the SIGTERM after it only cuts a
// session in flight short. d5's watcher found its driver with `pgrep` on `load <absolute dir>`, the driver ran with a
// relative dir, and the stop at 18:09:00Z reached no process: `driverPids` resolves the driver's own argument instead.
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { driverPids } from "./b024a.mjs";

const [dir] = process.argv.slice(2);
const KILL_WINDOW_MS = 1_000;
const killShaped = (e = "") => /closed by remote host|Connection closed by/.test(e);
const row = (f, v) => appendFileSync(`${dir}/${f}`, JSON.stringify({ at: new Date().toISOString(), ...v }) + "\n");
const jsonl = (f) => (existsSync(`${dir}/${f}`) ? readFileSync(`${dir}/${f}`, "utf8").trim().split("\n").filter(Boolean).flatMap((l) => { try { return [JSON.parse(l)]; } catch { return []; } }) : []);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const PROBE = `
import socket, sys
lp = int(sys.argv[1]); ip = socket.gethostbyname("github.com")
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
try:
    s.bind(("", lp)); s.settimeout(3); s.connect((ip, 22)); print("ok" if s.recv(4).startswith(b"SSH") else "eof")
except socket.timeout: print("timeout")
except OSError as e: print("err:" + str(e)[:40])
`;
const probe = (port) => execFileSync("python3", ["-c", PROBE, String(port)], { encoding: "utf8" }).trim();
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

const seen = new Set();
for (;;) {
  const kills = jsonl("kills.jsonl").filter((k) => !k.error).map((k) => k.at - (k.orbClockOffsetMs ?? 0));
  for (const s of jsonl("sessions.jsonl")) {
    if (s.ok || seen.has(s.n)) continue;
    const end = s.start + s.ms;
    // A failure that ended just before the next kill was logged waits for that kill's line.
    if (!kills.some((k) => k >= end - KILL_WINDOW_MS) && Date.now() - end < 15_000) continue;
    seen.add(s.n);
    const atKill = killShaped(s.err) && kills.some((k) => end - k >= -KILL_WINDOW_MS / 2 && end - k <= KILL_WINDOW_MS);
    if (atKill) { row("portwatch.jsonl", { n: s.n, cls: "inFlightAtKill", ports: s.ports ?? [] }); continue; }
    const ports = s.ports ?? [];
    const probes = ports.map((p) => ({ port: p, github: probe(p) }));
    row("portwatch.jsonl", { n: s.n, cls: "background", op: s.op, err: (s.err ?? "").slice(0, 160), probes });
    const dead = probes.filter((p) => p.github !== "ok" && p.github !== "eof");
    for (const d of dead) {
      const reserved = reserve(d.port);
      row("f177-class.jsonl", { n: s.n, port: d.port, github: d.github, reserved });
    }
    if (!ports.length) { stop(`session #${s.n} failed in the background with no source port logged`, s); process.exit(0); }
    if (!dead.length) { stop(`session #${s.n} failed in the background and its port(s) ${ports.join(",")} answer github.com:22: not F177`, s); process.exit(0); }
  }
  if (existsSync(`${dir}/row.done`) || existsSync(`${dir}/portstop.json`)) break;
  try { if (JSON.parse(readFileSync(`${dir}/state.json`, "utf8")).stopped) break; } catch { /* not yet */ }
  await sleep(5_000);
}
