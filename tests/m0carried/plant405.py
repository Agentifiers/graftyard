#!/usr/bin/env python3
"""Per-token keys and content limits (M7-WP14, F278; `design/AGENT-LAYER.md`, A1.12): planted bugs in
`crates/wire/src/rate.rs` (`RateKey::limit`) and `workers/edge/src/rate.rs` (`token_key`, `agent_key`,
`content_exempt`): a content limit ten times GitHub's, every App's tokens keyed per token, every token one key, and
an exemption that covers a request for changes or a human's pull request.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant405.py          # every mutant
    python3 tests/m0carried/plant405.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
WIRE = 'crates/wire/src/rate.rs'
RATE = 'workers/edge/src/rate.rs'
WIRE_T = (['cargo', 'test', '-q', '-p', 'graftyard-wire', '--lib', 'rate::'], '.')
ED_T = (['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', 'rate::'], '.')

MUTANTS = [
    ("the content limit is 800 a minute", WIRE,
     "            Resource::ContentMinute => (!anon).then_some(80),\n",
     "            Resource::ContentMinute => (!anon).then_some(800),\n", WIRE_T),
    ("every App's installation token is keyed per token, not only an AgentApp's", RATE,
     "Some(Credential::Stateless(claims))) if flagged => token_key(&claims.jti),",
     "Some(Credential::Stateless(claims))) => token_key(&claims.jti),", ED_T),
    ("every token hashes to one key", RATE,
     '.chain_update(b"graftyard/rate/jti/").chain_update(jti.0.to_string()).finalize()',
     '.chain_update(b"graftyard/rate/jti/").finalize()', ED_T),
    ("any agent review is exempt, a request for changes too", RATE,
     "IssueOp::Review { state, .. } => *state == graftyard_git::issues::ReviewState::Approved && agent_meta,",
     "IssueOp::Review { .. } => agent_meta,", ED_T),
    ("any approval is exempt, of a human's pull request too", RATE,
     "IssueOp::Review { state, .. } => *state == graftyard_git::issues::ReviewState::Approved && agent_meta,",
     "IssueOp::Review { state, .. } => *state == graftyard_git::issues::ReviewState::Approved,", ED_T),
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
