#!/usr/bin/env python3
"""F282 (`decisions/OPEN-QUESTIONS.md`; `decisions/DECISIONS.md`, `fork-merge-head`, amendment): the catch-up's backstop for a chain written before the fix: never run, or the failed page's packs left seen. Plants one
mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints CAUGHT, MISSED,
or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant417.py          # every mutant
    python3 tests/m0carried/plant417.py 0 2      # by number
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
    ("the catch-up has no backstop", CU,
     "    let all_ends: Vec<(ChainId, Index)> = chains.iter().zip(&ends).map(|(c, (e, _))| (*c, *e)).collect();\n    let mut backstop = chains.len() > 1;\n",
     "    let all_ends: Vec<(ChainId, Index)> = chains.iter().zip(&ends).map(|(c, (e, _))| (*c, *e)).collect();\n    let mut backstop = false;\n", CU_T),
    ("the rehydrate's tail has no backstop", CU,
     "    let mut heads = Vec::with_capacity(chains.len());\n    let mut backstop = chains.len() > 1;\n",
     "    let mut heads = Vec::with_capacity(chains.len());\n    let mut backstop = false;\n", CU_T),
    ("the tail's retry plans with the failed page's packs still seen", CU,
     "            // The failed page's stored packs were marked seen when it was planned: plan them again.\n            seen = before;\n",
     "            // The failed page's stored packs were marked seen when it was planned: plan them again.\n            let _ = before;\n", CU_T),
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
