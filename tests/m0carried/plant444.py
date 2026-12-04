#!/usr/bin/env python3
"""F305 after fh6 (`decisions/OPEN-QUESTIONS.md`, the lead's ruling (a)): a workspace fork whose access rows hold no
`fork` row yet is still forming, and its `graftyard_task` token is a 503 to retry, only while the fork is named its
network root's workspace, the claimed task is a live Graftyard-run task of that base, and the task was created under
90 s ago (`workers/edge/src/api.rs`, `forming`, `FORMING_MS`, `workspace_claim`). Plants one mutant at a time, runs the
test that guards it, and restores the file byte for byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Run from
the repository root:

    python3 tests/m0carried/plant444.py          # every mutant
    python3 tests/m0carried/plant444.py 0        # by number

Mutants 0 to 2 move the bound (past it, short of it, at it); 3 to 6 drop one guard each; 7 lets a check other than
the missing `fork` row probe for a forming fork; 8 drops "forming, retry" from the log line.
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
API = 'workers/edge/src/api.rs'
T = (['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'a_fork_with_no_fork_row_is_forming'], '.')
T7 = (['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'only_a_missing_fork_row_probes_for_a_forming_fork'], '.')
BOUND = "        && now.0.saturating_sub(t.created.0) < FORMING_MS\n"

MUTANTS = [
    ("the bound is 120 s", API,
     "const FORMING_MS: u64 = 90_000;\n", "const FORMING_MS: u64 = 120_000;\n", T),
    ("the bound is 30 s", API,
     "const FORMING_MS: u64 = 90_000;\n", "const FORMING_MS: u64 = 30_000;\n", T),
    ("the bound holds at 90 s", API,
     BOUND, "        && now.0.saturating_sub(t.created.0) <= FORMING_MS\n", T),
    ("no bound: any live task's fork is forming", API,
     BOUND, "", T),
    ("the names guard dropped", API,
     "    let Some(t) = task.filter(|_| named) else { return false };\n",
     "    let Some(t) = task else { return false };\n", T),
    ("the run-task guard dropped", API,
     "    t.kind == graftyard_git::task::TaskKind::GraftyardRun\n        && graftyard_git::task::effective",
     "    true\n        && graftyard_git::task::effective", T),
    ("the live guard dropped", API,
     "        && graftyard_git::task::effective(t, base_authz, base, now).is_live()\n", "", T),
    ("a fork row with no fork_of probes too", API,
     "    matches!(why, NoFork::MissingForkRow)\n",
     "    matches!(why, NoFork::MissingForkRow | NoFork::MissingForkOf)\n", T7),
    ("the log line drops forming, retry", API,
     "    format!(\"{}; forming, retry\", why.line(fork))\n", "    why.line(fork)\n", T),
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
