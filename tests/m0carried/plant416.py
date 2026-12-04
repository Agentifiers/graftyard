#!/usr/bin/env python3
"""F282 (`decisions/OPEN-QUESTIONS.md`; `decisions/DECISIONS.md`, `fork-merge-head`, amendment): the Rust side never asks the container for a fork's whole pack, or a fork branch over `MERGE_PACK_MAX` plans. Plants one
mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints CAUGHT, MISSED,
or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant416.py          # every mutant
    python3 tests/m0carried/plant416.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
CU = 'crates/git/src/catchup.rs'
GO = 'containers/git/server/main.go'
MC = 'crates/git/src/merge_cache.rs'
QC = 'crates/git/src/queue_consumer.rs'
CU_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'catchup', 'a_fork_merge'], '.')
MC_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'merge_cache'], '.')
QC_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--lib', 'queue_consumer'], '.')
GO_T = (['go', 'test', '-count=1', '-run', 'TestForkMergePacks', '.'], 'containers/git/server')

MUTANTS = [
    ("chain_path never names fork=1", MC,
     "if fork { \"&fork=1\" } else { \"\" }", "if false { \"&fork=1\" } else { \"\" }", MC_T),
    ("a merge pack past MERGE_PACK_MAX plans", MC,
     "    if b.len() > MERGE_PACK_MAX {\n", "    if b.len() > MERGE_PACK_MAX + 1 {\n", MC_T),
    ("a merge pack at MERGE_PACK_MAX is refused", MC,
     "    if b.len() > MERGE_PACK_MAX {\n", "    if b.len() >= MERGE_PACK_MAX {\n", MC_T),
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
