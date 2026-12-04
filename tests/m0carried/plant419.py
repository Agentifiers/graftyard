#!/usr/bin/env python3
"""F282 (`decisions/OPEN-QUESTIONS.md`): the backstop's count (`crates/git/src/catchup.rs`, `Report::backstop`), which
the shard's log lines carry and BF-79 b's row fb2 counts on its base's network, is 0 on a chain whose fork merges carry
whole packs and 1 when a thin pack needed the retry. Plants one mutant at a time, runs the test that guards it, and
restores the file byte for byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant419.py          # every mutant
    python3 tests/m0carried/plant419.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
CU = 'crates/git/src/catchup.rs'
CU_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'catchup', 'a_fork_merge'], '.')

MUTANTS = [
    ("the catch-up's retries are never counted", CU,
     "        if matches!(r, Err(Stop::Unresolved(_))) && std::mem::take(&mut backstop) {\n            retried += 1;\n",
     "        if matches!(r, Err(Stop::Unresolved(_))) && std::mem::take(&mut backstop) {\n", CU_T),
    ("the rehydrate reports no tail retry", CU,
     "        room_calls: t.room_calls + c.room_calls,\n        backstop: retried,\n",
     "        room_calls: t.room_calls + c.room_calls,\n        backstop: 0,\n", CU_T),
    ("every catch-up on a network with forks reports a retry", CU,
     "        room_calls: t.room_calls,\n        backstop: retried,\n",
     "        room_calls: t.room_calls,\n        backstop: retried.max(usize::from(chains.len() > 1)),\n", CU_T),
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
