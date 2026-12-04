#!/usr/bin/env python3
"""`push-caps`, the early answer (`decisions/DECISIONS.md`): planted bugs in how a push refused at admission is
answered before its pack (`workers/edge/src/lib.rs`, `receive_pack_body`; `crates/git/src/smart.rs`,
`BodyReader::commands`): the answer waits for the whole body as before, the commands are never reported, and the early
answer also takes a chunked body (OPEN-QUESTIONS F308).

Plants one mutant at a time, runs the check that guards it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. The edge's mutants run capbed's early check (`EARLY_ONLY=1 bash
tests/capbed/run.sh`, which builds the edge, and the site unless `SITE_BUILD` names a build of it, and checks a
Content-Length push and a chunked one). Run from the repository root:

    python3 tests/m0carried/plant436.py          # every mutant
    python3 tests/m0carried/plant436.py 0        # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
SMART = 'crates/git/src/smart.rs'
ED = 'workers/edge/src/lib.rs'
SMART_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'smart::'], '.')
# A fresh bed directory each run, so the edge is built from the planted source; SITE_BUILD (a capbed `site/` build of
# the same source) skips the site's 10-minute build, since no mutant touches the site.
BED_T = (['bash', '-c', 'B=$(mktemp -d); [ -n "${SITE_BUILD:-}" ] && ln -s "$SITE_BUILD" "$B/site"; '
          'B=$B EARLY_ONLY=1 bash tests/capbed/run.sh'], '.')


MUTANTS = [
    ("a refused push waits for its whole body", ED,
     "    let answer_early = early.is_some() && !gz && req.headers().get(\"content-length\")?.is_some();\n",
     "    let answer_early = false;\n", BED_T),
    ("the reader never reports the commands", SMART,
     "    pub fn commands(&self) -> Option<&ReceivePack> {\n        self.head.as_ref()\n",
     "    pub fn commands(&self) -> Option<&ReceivePack> {\n        None\n", SMART_T),
    ("a chunked body is answered early too", ED,
     "    let answer_early = early.is_some() && !gz && req.headers().get(\"content-length\")?.is_some();\n",
     "    let answer_early = early.is_some() && !gz;\n", BED_T),
]


def main():
    pick = [int(a) for a in sys.argv[1:]] or range(len(MUTANTS))
    caught = 0
    for i in pick:
        name, f, old, new, (cmd, cwd) = MUTANTS[i]
        p = os.path.join(ROOT, f)
        orig = open(p, 'rb').read()
        text = orig.decode()
        if text.count(old) != 1:
            print(f'{i} {name}: anchor found {text.count(old)} times')
            sys.exit(2)
        try:
            open(p, 'w').write(text.replace(old, new))
            r = subprocess.run(cmd, cwd=os.path.join(ROOT, cwd), capture_output=True, text=True, timeout=1800)
            out = r.stdout + r.stderr
            if r.returncode == 0:
                verdict = 'MISSED'
            elif 'error[E' in out or 'could not compile' in out or '[build failed]' in out:
                verdict = 'DID NOT COMPILE'
            else:
                verdict = 'CAUGHT'
                caught += 1
        finally:
            open(p, 'wb').write(orig)
        print(f'{i} {name}: {verdict}', flush=True)
    print(f'{caught} of {len(pick)} caught')
    sys.exit(0 if caught == len(pick) else 1)


if __name__ == '__main__':
    main()
