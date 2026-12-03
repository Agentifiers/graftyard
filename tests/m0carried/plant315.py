#!/usr/bin/env python3
"""F182's fix (`decisions/OPEN-QUESTIONS.md`, F182; `decisions/DECISIONS.md`, "`answer-whole`"): an upload-pack answer
crosses an outbound intercept into a container as one body when it is at most ANSWER_WHOLE, in `SshOutbound`
(`workers/site/ssh.mjs`, `answerLogged`) and in the task box's Graftyard-host path
(`crates/git/src/outbound.rs`, `read_answer`), and a longer one sends that head as one piece and streams the rest.

Plants one mutant at a time, runs the test that guards it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant315.py          # every mutant
    python3 tests/m0carried/plant315.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

OUT = 'workers/site/ssh.mjs'
OUT_T = ['node', '--test', 'workers/site/tests/ssh.test.mjs']
ANS = 'crates/git/src/outbound.rs'
ANS_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'outbound', 'an_answer_within']
MUTANTS = [
    ("the front passes the edge's chunks on as they came, as before the fix", OUT,
     '  if (ended) {\n    finish("ok");\n    return new Response(one, r);\n  }\n',
     '  if (ended) {\n    finish("ok");\n    return new Response(new ReadableStream({ start(c) { for (const h of head) c.enqueue(h); c.close(); } }), r);\n  }\n',
     OUT_T),
    ("an answer exactly at the bound streams", OUT, '  while (headBytes <= whole) {', '  while (headBytes < whole) {', OUT_T),
    ("past the bound the head is dropped and only the rest is sent", OUT,
     '      if (first) {\n        first = false;\n        c.enqueue(one);\n        return;\n      }\n',
     '      if (first) {\n        first = false;\n      }\n', OUT_T),
    ("past the bound the whole answer is read ahead of graft-sshd", OUT,
     '  }, { highWaterMark: 0 });\n  return new Response(body, r);', '  }, { highWaterMark: 64 });\n  return new Response(body, r);',
     OUT_T),
    ("the task box's answer exactly at the bound streams", ANS, '    while head.len() <= bound {', '    while head.len() < bound {',
     ANS_T),
    ("the task box drops an upstream error and answers short", ANS,
     '            Some(c) => head.extend_from_slice(&c?),', '            Some(Ok(c)) => head.extend_from_slice(&c),\n            Some(Err(_)) => break,',
     ANS_T),
    ("the task box reads a long answer whole, past the bound", ANS, '    while head.len() <= bound {', '    while head.len() <= usize::MAX - 1 {',
     ANS_T),
]

if __name__ == '__main__':
    run(MUTANTS)
