#!/usr/bin/env python3
"""F305 (`decisions/OPEN-QUESTIONS.md`): a `graftyard_task` token request whose workspace fork could not be read
answers 503 with `retry-after`, not the 422 of a task check on the fork alone (`workers/edge/src/api.rs`,
`workspace_base`, `unread_unless_absent`, `fork_or_retry`). Plants one mutant at a time, runs the test that guards it,
and restores the file byte for byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository
root:

    python3 tests/m0carried/plant434.py          # every mutant
    python3 tests/m0carried/plant434.py 0        # by number

The reads inside `workspace_base` need a request context, so no native test reaches them; these mutants cover the
two rules every failed read goes through.
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
API = 'workers/edge/src/api.rs'
T = (['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'a_workspace_fork_that_does_not_answer'], '.')

MUTANTS = [
    ("a fork that did not answer is read as no fork (main before F305)", API,
     "    found.map_err(|why| unavailable(&format!(\"the workspace fork could not be read ({why}); retry\")))\n",
     "    Ok(found.unwrap_or(None))\n", T),
    ("a failed RepoOwner read of the fork is no fork", API,
     "    if e.ends_with(crate::NO_REPO_OWNER) { Ok(None) } else { Err(format!(\"the fork's RepoOwner: {e}\")) }\n",
     "    let _ = e;\n    Ok(None)\n", T),
    ("a fork proved absent is a read to retry", API,
     "    if e.ends_with(crate::NO_REPO_OWNER) { Ok(None) } else { Err(format!(\"the fork's RepoOwner: {e}\")) }\n",
     "    Err(format!(\"the fork's RepoOwner: {e}\"))\n", T),
    ("an unread fork answers GitHub's 422", API,
     "    found.map_err(|why| unavailable(&format!(\"the workspace fork could not be read ({why}); retry\")))\n",
     "    found.map_err(|why| Reply::error(422, &format!(\"the workspace fork could not be read ({why}); retry\"), \"rest\"))\n", T),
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
