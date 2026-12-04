#!/usr/bin/env python3
"""connbed's stand-in container port (`run.sh`): every request but `GET /count` is held HOLD seconds, then answered
200 `ok`, unless its connection closes first. `GET /count` answers {"open", "peak", "total"}: the held requests whose
connection is still open, the most at once, and all held so far. A closed connection is seen within 50 ms.

    python3 hold.py PORT HOLD
"""
import json
import select
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

lock = threading.Lock()
state = {"open": 0, "peak": 0, "total": 0}
HOLD = float(sys.argv[2])


class Held(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def answer(self, body):
        self.send_response(200)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/count":
            with lock:
                return self.answer(json.dumps(state).encode())
        n = int(self.headers.get("content-length") or 0)
        if n:
            self.rfile.read(n)
        with lock:
            state["open"] += 1
            state["total"] += 1
            state["peak"] = max(state["peak"], state["open"])
        try:
            end = time.time() + HOLD
            while time.time() < end:
                r, _, _ = select.select([self.connection], [], [], 0.05)
                if r and self.connection.recv(1, socket.MSG_PEEK) == b"":
                    return
            self.answer(b"ok")
        except OSError:
            pass
        finally:
            with lock:
                state["open"] -= 1

    do_POST = do_GET


ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Held).serve_forever()
