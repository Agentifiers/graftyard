#!/usr/bin/env python3
"""F175, the SSH front's per-hop byte counter (`workers/site/ssh.mjs`, `connect` and `metered`): the `ssh-hops` line a
session logs at its end, which d2 reads to settle which hop of B0-24a's stalls stopped carrying the client's bytes.
Plants one mutant at a time, runs the front's tests, and restores the file byte for byte. Each line prints CAUGHT,
MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant309.py          # every mutant
    python3 tests/m0carried/plant309.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

SSH = 'workers/site/ssh.mjs'
NODE = ['node', '--test', 'workers/site/tests/ssh.test.mjs']

MUTANTS = [
    ("the two directions are swapped", SSH,
     '      socket.readable.pipeTo(metered(front.socket.writable, up, t0)),\n'
     '      front.socket.readable.pipeTo(metered(socket.writable, down, t0)),\n',
     '      socket.readable.pipeTo(metered(front.socket.writable, down, t0)),\n'
     '      front.socket.readable.pipeTo(metered(socket.writable, up, t0)),\n', NODE),
    ("the far side of each hop is never counted", SSH,
     '      m.out.bytes += chunk.byteLength;\n', '', NODE),
    ("the far side is counted before it took the chunk, so a stalled hop reads as passed", SSH,
     '      await w.write(chunk);\n      m.out.bytes += chunk.byteLength;\n',
     '      m.out.bytes += chunk.byteLength;\n      await w.write(chunk);\n', NODE),
    ("the banner is not counted on the port's side", SSH,
     '  const down = { in: { bytes: front.first.byteLength, lastMs: 0 }, out: side() };\n',
     '  const down = { in: side(), out: side() };\n', NODE),
    ("the line is logged only when both directions close cleanly", SSH,
     '    console.log(JSON.stringify({\n      kind: "ssh-hops"',
     '    if (ends.every((r) => r.status === "fulfilled")) console.log(JSON.stringify({\n      kind: "ssh-hops"', NODE),
]

if __name__ == '__main__':
    run(MUTANTS)
