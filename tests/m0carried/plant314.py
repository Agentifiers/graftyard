#!/usr/bin/env python3
"""F182 (`decisions/OPEN-QUESTIONS.md`): each upload-pack answer is logged with its length, SHA-256 and first write
sizes where it leaves the shard's container (`containers/git/server/answerlog.go`), where the front's `SshOutbound`
gets it from the edge (`workers/site/ssh.mjs`, `answerLogged`) and where graft-sshd relays it
(`containers/ssh/server/relay.go`), and graft-sshd checks its v2 framing and logs a break's offset and the bytes around
it. Plants one mutant at a time, runs the test that guards it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant314.py          # every mutant
    python3 tests/m0carried/plant314.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

SHARD = 'containers/git/server/main.go'
SHARD_T = ['go', '-C', 'containers/git/server', 'test', '-count=1', '-run', 'TestEachAnswerLogsTheDigestOfWhatItSent', '.']
RELAY = 'containers/ssh/server/relay.go'
OUT = 'workers/site/ssh.mjs'
OUT_T = ['node', '--test', 'workers/site/tests/ssh.test.mjs']
RELAY_T = ['go', '-C', 'containers/ssh/server', 'test', '-count=1', '-run', 'TestRelayFindsTheBreakAtItsByte', '.']
MUTANTS = [
    ("the shard counts only the stock copy's writes, so the ls-refs reply and the advertisement log nothing", SHARD,
     '\tw = al.response(w)\n', '', SHARD_T),
    ("the shard hashes upload-pack's ls-refs output, not the cut reply it sent", SHARD,
     '\t\tb, _ := io.ReadAll(stdout)\n\t\tw.Write(lsRefsOnly(b, sessions))\n',
     '\t\tb, _ := io.ReadAll(stdout)\n\t\tal.add(b)\n\t\tw.(*answerResponse).ResponseWriter.Write(lsRefsOnly(b, sessions))\n',
     SHARD_T),
    ("the window keeps sliding after the break, so it shows bytes far past it", RELAY,
     '\tif r.check.broke == "" {\n\t\tif over := len(r.hist) - 4*relayWindow; over > 0 {',
     '\tif true {\n\t\tif over := len(r.hist) - 4*relayWindow; over > 0 {', RELAY_T),
    ("ls-refs lines are not checked, so #4320's cut line passes until a later header", RELAY,
     '\tcase c.cmd == "ls-refs":\n', '\tcase c.cmd == "ls-refs-off":\n', RELAY_T),
    ("a delim does not start a fetch section, so #15618's ref line passes", RELAY,
     '\t\tif n == 1 && c.cmd == "fetch" {\n\t\t\tc.section = true\n\t\t}\n', '', RELAY_T),
    ("length 3 passes as a packet", RELAY, '\t\tif !ok || n == 3 {', '\t\tif !ok {', RELAY_T),
    ("an answer that ends mid-packet passes", RELAY, '\tif err == nil {\n\t\tr.check.end()\n\t}\n', '', RELAY_T),
    ("a packet's head is kept from the one before, so a pack's band reads as the section name", RELAY,
     '\t\tc.payload, c.checked = c.payload[:0], false\n', '\t\tc.checked = false\n', RELAY_T),
    ("the front's digest misses a chunk's first byte", OUT, '    w.write(got.value.slice());\n    head.push(got.value);',
     '    w.write(got.value.slice(1));\n    head.push(got.value);', OUT_T),
    ("the front reads the edge's body ahead of graft-sshd", OUT, '  }, { highWaterMark: 0 });\n  return new Response(body, r);',
     '  }, { highWaterMark: 64 });\n  return new Response(body, r);', OUT_T),
    ("a cancelled answer logs no line", OUT, '      finish("cancelled");\n', '', OUT_T),
    ("the front logs every answer through git.graft, not only upload-pack's", OUT,
     'return url.pathname.endsWith("/git-upload-pack") && r.body ? await answerLogged(r, url.pathname, ctx) : r;',
     'return r.body ? await answerLogged(r, url.pathname, ctx) : r;', OUT_T),
]

if __name__ == '__main__':
    run(MUTANTS)
