// B0-24a's SSH dialer (F177): OpenSSH's `ProxyCommand` for the driver's sessions. It opens the TCP connection to
// <host> <port> itself, appends the connection's local (source) port to $B024A_PORT_FILE, then pipes stdin to the
// socket and the socket to stdout, keeping half-closes, so the bytes on the wire are OpenSSH's own. The probe of
// 2026-12-01 found that the client orb's network answers nothing on source ports 51001-51020, and neither d1 nor d4
// logged a session's port (`decisions/OPEN-QUESTIONS.md`, F177).
//
//   ssh -o ProxyCommand="node tests/m6/hosted/b024a-dial.mjs %h %p" ...
import { appendFileSync } from "node:fs";
import { connect } from "node:net";

const [host, port] = process.argv.slice(2);
const sock = connect({ host, port: Number(port), allowHalfOpen: true });
sock.on("connect", () => {
  if (process.env.B024A_PORT_FILE) appendFileSync(process.env.B024A_PORT_FILE, `${sock.localPort}\n`);
  process.stdin.pipe(sock);
  sock.pipe(process.stdout);
});
sock.on("error", (e) => {
  process.stderr.write(`b024a-dial: ${host}:${port}: ${e.message}\n`);
  process.exit(255);
});
sock.on("close", () => process.exit(0));
