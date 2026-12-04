#!/usr/bin/env python3
"""F315 (`decisions/OPEN-QUESTIONS.md`): planted bugs in the merge backstop (`graftyard_git::merge_cache::merge_slot`).
A merge past the cap runs at once, a waiter is served newest first, a waiter that left keeps the place handed to it,
and a freed place is lost when nobody waits. Plants one mutant at a time, runs the test that guards it, and restores
the file byte for byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. The connection half (the signal and the
cancelled bodies) runs only in workerd: `tests/connbed/run.sh` is its check. Run from the repository root:

    python3 tests/m0carried/plant450.py          # every mutant
    python3 tests/m0carried/plant450.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
GATE = 'crates/git/src/merge_cache.rs'
GATE_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', '--', 'merges_past_the_cap']

MUTANTS = [
    ("a merge past the cap runs at once", GATE,
     '        if g.running < MERGE_IN_FLIGHT {',
     '        if g.running <= MERGE_IN_FLIGHT + 4 {', GATE_T),
    ("the newest waiter goes first", GATE,
     '        while let Some(w) = g.waiting.pop_front() {',
     '        while let Some(w) = g.waiting.pop_back() {', GATE_T),
    ("a waiter that left keeps its handed place", GATE,
     '                drop(MergeSlot(self.0));',
     '                std::mem::forget(MergeSlot(self.0));', GATE_T),
    ("a freed place is lost with nobody waiting", GATE,
     '        g.running -= 1;\n    }\n}',
     '        g.running -= 0;\n    }\n}', GATE_T),
]


def main():
    pick = [int(a) for a in sys.argv[1:]] or range(len(MUTANTS))
    caught = 0
    for i in pick:
        name, f, old, new, cmd = MUTANTS[i]
        p = os.path.join(ROOT, f)
        orig = open(p, 'rb').read()
        text = orig.decode()
        if text.count(old) != 1:
            print(f'{i} {name}: anchor found {text.count(old)} times')
            sys.exit(2)
        try:
            open(p, 'w').write(text.replace(old, new))
            r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, timeout=1800)
            out = r.stdout + r.stderr
            if r.returncode == 0:
                verdict = 'MISSED'
            elif 'error[E' in out or 'could not compile' in out:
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
