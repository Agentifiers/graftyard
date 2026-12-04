#!/usr/bin/env python3
"""capbed's early-answer check (`run.sh`; `decisions/DECISIONS.md`, "`push-caps`", the early answer): a push refused at
admission is answered before the client has sent its pack.

    python3 tests/capbed/early.py <front url> <bed dir> <cap pushes>

Account `capa` holds its `<cap pushes>` leases with that many small pushes that a proxy slows to `HOLD_BPS` bytes a
second, then pushes `PROBE_KIB` KiB of random data (a Content-Length body: `http.postBuffer` 500 MB, as the driver
sets) through a proxy that passes `PROBE_BPS` bytes a second. That push is refused at its lease cap. The proxy records
how many of the probe's request bytes it had passed upstream when the refusal's first byte came back. Exit 1 unless the
probe is refused naming the cap and `capa`, and the refusal came back before the client had sent `MAX_SENT` bytes
(default 256 KiB, a quarter of `INLINE_MAX`, so a reader that waits for an inline-sized body fails).
CHUNKED=1 pushes the probe with `http.postBuffer` at 64 KiB, so git sends it chunked, which the edge drains as before
(OPEN-QUESTIONS F308): exit 1 unless the refusal names the cap and carries git's `[remote rejected]` line, which an
early answer to a chunked body loses. Tokens come from <bed>/seed.json and never reach argv or the output.
"""
import json, os, socket, subprocess, sys, tempfile, threading, time, urllib.parse

F, B, CAP_PUSHES = sys.argv[1], sys.argv[2], int(sys.argv[3])
PROBE_KIB = int(os.environ.get("PROBE_KIB", "8192"))
PROBE_BPS = int(os.environ.get("PROBE_BPS", str(1 << 20)))
HOLD_KIB = int(os.environ.get("HOLD_KIB", "256"))
HOLD_BPS = int(os.environ.get("HOLD_BPS", str(16 << 10)))
MAX_SENT = int(os.environ.get("MAX_SENT", str(256 << 10)))
CHUNKED = os.environ.get("CHUNKED") == "1"
seed = json.load(open(f"{B}/seed.json"))
up = urllib.parse.urlsplit(F)


class Proxy:
    """A TCP proxy to the bed's front that passes client bytes at `bps` a second, answers at full speed, and records
    per connection how many client bytes it had passed when a response first carried `Push refused`."""

    def __init__(self, bps):
        self.bps, self.seen = bps, []
        self.s = socket.socket()
        self.s.bind(("127.0.0.1", 0))
        self.s.listen(16)
        self.port = self.s.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            c, _ = self.s.accept()
            t = socket.create_connection((up.hostname, up.port))
            conn = {"up": 0, "refused_at": None}
            threading.Thread(target=self.upstream, args=(c, t, conn), daemon=True).start()
            threading.Thread(target=self.downstream, args=(t, c, conn), daemon=True).start()

    def upstream(self, a, b, conn):
        try:
            while (d := a.recv(16 << 10)):
                b.sendall(d)
                conn["up"] += len(d)
                time.sleep(len(d) / self.bps)
        except OSError:
            pass
        self.close(a, b)

    def downstream(self, a, b, conn):
        try:
            while (d := a.recv(64 << 10)):
                if conn["refused_at"] is None and b"Push refused" in d:
                    conn["refused_at"] = conn["up"]
                    self.seen.append(conn)
                b.sendall(d)
        except OSError:
            pass
        self.close(a, b)

    @staticmethod
    def close(*socks):
        # Closed, not only shut down, as a server closes: a socket left open with unread bytes holds the client's
        # upload against a full window, where a closed one resets it.
        for s in socks:
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            s.close()


def push(port, edge, kib, post_buffer=524288000):
    """One capa push of `kib` random KiB through the proxy on `port`: (exit code, stderr, seconds)."""
    d = tempfile.mkdtemp(prefix="cb-early-")
    tok = os.path.join(d, "token")
    with open(os.open(tok, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
        f.write(seed["capa"]["token"])
    ask = os.path.join(d, "askpass.sh")
    with open(ask, "w") as f:
        f.write(f"#!/bin/sh\ncase \"$1\" in Username*) echo x;; *) cat '{tok}';; esac\n")
    os.chmod(ask, 0o700)
    env = dict(os.environ, GIT_ASKPASS=ask, GIT_TERMINAL_PROMPT="0", GIT_AUTHOR_NAME="cb", GIT_AUTHOR_EMAIL="cb@x",
               GIT_COMMITTER_NAME="cb", GIT_COMMITTER_EMAIL="cb@x", GIT_HTTP_MAX_RETRIES="1")
    w = os.path.join(d, "w")
    git = lambda *a: subprocess.run(["git", "-C", w, *a], env=env, capture_output=True, text=True)
    subprocess.run(["git", "init", "-q", "-b", "e", w], env=env, check=True)
    with open(os.path.join(w, "f"), "wb") as f:
        f.write(os.urandom(kib * 1024))
    git("add", "f")
    git("commit", "-qm", "early")
    url = f"http://127.0.0.1:{port}/e{edge}/{seed['capa'].get('login', 'capa')}/{seed['capa']['repo']}.git"
    t0 = time.monotonic()
    r = git("-c", f"http.postBuffer={post_buffer}", "push", "-q", url, f"HEAD:refs/heads/early-{edge}-{kib}", "--force")
    return r.returncode, r.stderr, time.monotonic() - t0


hold, probe = Proxy(HOLD_BPS), Proxy(PROBE_BPS)
holders = [threading.Thread(target=push, args=(hold.port, i % 4, HOLD_KIB)) for i in range(CAP_PUSHES)]
for t in holders:
    t.start()
# The holders' leases are taken at their POST, after git's advertisement and pack build.
time.sleep(float(os.environ.get("HOLD_WAIT_S", "3")))
code, err, secs = push(probe.port, 3, PROBE_KIB, 65536 if CHUNKED else 524288000)
for t in holders:
    t.join()
login = seed["capa"].get("login", "capa")
named = ("push cap" in err or "Push refused" in err) and login in err
sent = probe.seen[0]["refused_at"] if probe.seen else None
out = {"chunked": CHUNKED, "probe_kib": PROBE_KIB, "probe_bps": PROBE_BPS, "exit": code, "seconds": round(secs, 2), "named": named,
       "rejected_line": "[remote rejected]" in err, "sent_when_refused": sent, "max_sent": MAX_SENT,
       "stderr": err.strip()[-600:]}
print(json.dumps(out, indent=1))
fails = []
if code == 0:
    fails.append("the probe push was admitted: the holders did not hold the lease cap")
if not named:
    fails.append("the probe's refusal does not name the cap and capa")
if CHUNKED:
    if "[remote rejected]" not in err:
        fails.append("the chunked probe's refusal lost git's [remote rejected] line")
elif sent is None:
    fails.append("no refusal came back through the proxy")
elif sent > MAX_SENT:
    fails.append(f"the refusal came back after the client sent {sent} bytes, past {MAX_SENT}")
print("PASS" if not fails else "FAIL: " + "; ".join(fails))
sys.exit(1 if fails else 0)
