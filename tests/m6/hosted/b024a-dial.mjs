// B0-24a's SSH dialer (F177): OpenSSH's `ProxyCommand` for the driver's sessions. It opens the TCP connection to
// <host> <port> itself, appends the connection's local (source) port to $B024A_PORT_FILE, then pipes stdin to the
// socket and the socket to stdout, keeping half-closes, so the bytes on the wire are OpenSSH's own. The probe of
// 2026-12-01 found that the client orb's network answers nothing on source ports 51001-51020, and neither d1 nor d4
// logged a session's port (`decisions/OPEN-QUESTIONS.md`, F177).
//
//   ssh -o ProxyCommand="node tests/m6/hosted/b024a-dial.mjs %h %p" ...
//
// Stdout is a stream of its own over fd 1, not `process.stdout`: Node never closes `process.stdout`, so piping the
// socket into it passed the server's close (a FIN) on to no one, and OpenSSH waited on a session the server had ended
// until its own timers gave up. That is B0-24a d5's nine sessions in flight at a kill, which hung 45 to 62 s
// ("Timeout, server not responding", "Connection to UNKNOWN port 65535 timed out") where d4's direct connections
// closed at once (`tests/m6/results/m6-wp2.md`, "B0-24a d5").
//
// One address, as OpenSSH dials: Node's default happy-eyeballs gave the IPv4 connect 500 ms, then failed on the client
// orb's unreachable IPv6 route with an empty AggregateError, which is d5's #800 and #1671 (0.58 s, no port logged).
import { appendFileSync, createWriteStream } from "node:fs";
import { connect } from "node:net";

const [host, port] = process.argv.slice(2);
const sock = connect({ host, port: Number(port), allowHalfOpen: true, autoSelectFamily: false });
sock.on("connect", () => {
  if (process.env.B024A_PORT_FILE) appendFileSync(process.env.B024A_PORT_FILE, `${sock.localPort}\n`);
  process.stdin.pipe(sock);
  sock.pipe(createWriteStream("", { fd: 1 }));
});
sock.on("error", (e) => {
  process.stderr.write(`b024a-dial: ${host}:${port}: ${e.message}\n`);
  process.exit(255);
});
sock.on("close", () => process.exit(0));
