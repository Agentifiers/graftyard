#!/usr/bin/env python3
"""F170 (`decisions/OPEN-QUESTIONS.md`): the edge's `connect()` waits at most FRONT_WAIT (10 s) on one SSH front for
its banner before it takes the next in `order`, and FRONTS_WAIT (27 s) on the whole search, under a client's 30 s
`ConnectTimeout` (`workers/edge/src/ssh.rs`, `first_front`); the site's `SshFront` gives up inside that, at
BANNER_WAIT_MS (9 s), and leaves the start it began running (`workers/site/ssh.mjs`). Run from the repository root:

    python3 tests/m0carried/plant303.py          # every mutant
    python3 tests/m0carried/plant303.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

RS = 'workers/edge/src/ssh.rs'
JS = 'workers/site/ssh.mjs'
RS_T = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'ssh::']
JS_T = ['node', '--test', 'workers/site/tests/ssh.test.mjs']
MUTANTS = [
    ("no per-front wait: one silent front holds the search to its bound, as #4736's held the client", RS,
     '        let one = std::pin::pin!(sleep(FRONT_WAIT));\n',
     '        let one = std::pin::pin!(sleep(std::time::Duration::from_secs(1 << 30)));\n', RS_T),
    ("no search bound: three silent fronts take 30 s, the client's whole ConnectTimeout", RS,
     '    let mut all = std::pin::pin!(sleep(FRONTS_WAIT));\n',
     '    let mut all = std::pin::pin!(sleep(std::time::Duration::from_secs(1 << 30)));\n', RS_T),
    ("the per-front wait is the whole 27 s, so a silent first front takes the client's timeout", RS,
     'pub const FRONT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);\n',
     'pub const FRONT_WAIT: std::time::Duration = std::time::Duration::from_secs(27);\n', RS_T),
    ("the per-front wait cuts a healthy front answering at 9 s", RS,
     'pub const FRONT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);\n',
     'pub const FRONT_WAIT: std::time::Duration = std::time::Duration::from_secs(8);\n', RS_T),
    ("the bound running out reads as one front's miss, so the search goes on past 27 s", RS,
     '            Either::Right((Either::Right(_), _)) => FrontMiss::OutOfTime,\n',
     '            Either::Right((Either::Right(_), _)) => FrontMiss::Late,\n', RS_T),
    ("a front whose socket fails mid-wait ends the search, as kill 28's ended #5576 and #5578", RS,
     '            Either::Left((Err(e), _)) => FrontMiss::Failed(e),\n',
     '            Either::Left((Err(_), _)) => FrontMiss::OutOfTime,\n', RS_T),
    ("a late front's socket is left open", RS,
     '        close(h);\n        let out', '        drop(h);\n        let out', RS_T),
    ("the site keeps its 45 s banner wait, past the edge's 10 s", JS,
     'export const BANNER_WAIT_MS = 9_000;\n', 'export const BANNER_WAIT_MS = 45_000;\n', JS_T),
    ("the site destroys the container it started when the wait ends", JS,
     '    if (Date.now() >= deadline) throw new Error(`no SSH banner by the deadline: ${last?.message ?? last}`);\n',
     '    if (Date.now() >= deadline) {\n      await o.ctx.container.destroy("no banner");\n'
     '      throw new Error(`no SSH banner by the deadline: ${last?.message ?? last}`);\n    }\n', JS_T),
]

if __name__ == '__main__':
    run(MUTANTS)
