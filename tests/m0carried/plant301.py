#!/usr/bin/env python3
"""B0-24a's drain (`decisions/DECISIONS.md`, "`ssh-drain`"): graft-sshd drains on a planned stop, closing its listener
and waiting for the connections in flight up to its bound (`containers/ssh/server/main.go`, `serveUntil`), and the
site's `SshFront` turns a new session away at once while its container drains, so the edge tries the next site's
front, and a `stop` kill sends SIGTERM and destroys only a container still running past the bound
(`workers/site/ssh.mjs`, `open` and `kill`). Run from the repository root:

    python3 tests/m0carried/plant301.py          # every mutant
    python3 tests/m0carried/plant301.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

GO = 'containers/ssh/server/main.go'
JS = 'workers/site/ssh.mjs'
GO_T = ['sh', '-c', 'cd containers/ssh/server && go test -count=1 -run TestPlannedStopDrainsTheConnectionsInFlight ./...']
JS_T = ['node', '--test', 'workers/site/tests/ssh.test.mjs']
MUTANTS = [
    ("the stop leaves the listener open, so a new connection still gets a banner", GO,
     '\t\tstopping.Store(true)\n\t\tl.Close()\n', '\t\tstopping.Store(true)\n', GO_T),
    ("graft-sshd exits at the stop without waiting for the connections in flight", GO,
     '\tcase <-done:\n\t\treturn true\n', '\tcase <-done:\n\t\treturn true\n\tdefault:\n\t\treturn false\n', GO_T),
    ("the drain waits for its connections with no bound", GO,
     '\tcase <-time.After(bound):\n\t\treturn false\n', '\tcase <-time.After(time.Hour):\n\t\treturn false\n', GO_T),
    ("a draining front is retried until BANNER_WAIT_MS, as a cold one", JS,
     '    if (o.bannered && o.ctx.container.running) {\n',
     '    if (false && o.bannered && o.ctx.container.running) {\n', JS_T),
    ("a draining front's sessions start nothing but still wait on it: the draining check is skipped", JS,
     '    if (o.draining != null && o.ctx.container.running) throw new Draining("the front is draining");\n',
     '', JS_T),
    ("a stop kill destroys at once, as the SIGKILL kill does", JS,
     '    c.signal(15);\n', '    await c.destroy("b024a kill");\n', JS_T),
    ("a stop kill never destroys a container stuck past the bound", JS,
     '      if (o.draining === at && c.running) await c.destroy("b024a stop: past the drain");\n',
     '      void at;\n', JS_T),
    ("a new container is still taken for a draining one", JS,
     '  o.draining = null;\n  o.bannered = false;\n', '  o.bannered = false;\n', JS_T),
]

if __name__ == '__main__':
    run(MUTANTS)
