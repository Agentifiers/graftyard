#!/usr/bin/env python3
"""F177 (`decisions/OPEN-QUESTIONS.md`): once the front's banner is written to the client, the edge's `connect()` waits
at most HANDSHAKE_WAIT (10 s) from that point for a client byte past its SSH version line, then closes both ends with a
line that says so (`workers/edge/src/ssh.rs`, `client_past_version`). B0-24a d4's four banner timeouts sent their
version line and nothing more. Run from the repository root:

    python3 tests/m0carried/plant312.py          # every mutant
    python3 tests/m0carried/plant312.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RS = 'workers/edge/src/ssh.rs'
RS_T = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'ssh::']
MUTANTS = [
    ("the wait restarts at each read, so a client that dribbles its version line is held past 10 s", RS,
     '    let mut deadline = std::pin::pin!(sleep(HANDSHAKE_WAIT));\n    let mut seen = Vec::new();\n    loop {\n',
     '    let mut seen = Vec::new();\n    loop {\n        let mut deadline = std::pin::pin!(sleep(HANDSHAKE_WAIT));\n', RS_T),
    ("a byte count stands for the version line's end, so a split version line passes as a key exchange", RS,
     "        if seen.iter().position(|&b| b == b'\\n').is_some_and(|i| i + 1 < seen.len()) {\n",
     '        if seen.len() > 12 {\n', RS_T),
    ("the version line is not forwarded, so graft-sshd never reads the client's version", RS,
     '            return Ok(ClientStart::Through(seen));\n',
     "            let i = seen.iter().position(|&b| b == b'\\n').unwrap();\n"
     '            return Ok(ClientStart::Through(seen[i + 1..].to_vec()));\n', RS_T),
    ("a client that closed is counted as a stall", RS,
     '            Either::Left((Ok(None), _)) => return Ok(ClientStart::Closed(seen.len())),\n',
     '            Either::Left((Ok(None), _)) => return Ok(ClientStart::Stalled(seen.len())),\n', RS_T),
    ("the wait is longer than OpenSSH's own 30 s ConnectTimeout, so the client gives up first", RS,
     'pub const HANDSHAKE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);\n',
     'pub const HANDSHAKE_WAIT: std::time::Duration = std::time::Duration::from_secs(45);\n', RS_T),
]

if __name__ == '__main__':
    run(MUTANTS)
