#!/usr/bin/env python3
"""F310 (`decisions/OPEN-QUESTIONS.md`; `tests/m7/results/m7-wp4-bf62.md`, "F310"): planted bugs in the fix. A whole-tier
dump's budget counts the rows' own bytes again (main's rule, so a 64 KiB-blob tier packs to four times
`ROWS_BYTES_MAX`), counts the packed JSON without its escapes, a voting follower streams any number of dumps up to
`HEAVY_READS` (main's rule), a learner is held to the follower's one dump, and the git data API's writes read the whole
tiers again. Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line
prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant357.py          # every mutant
    python3 tests/m0carried/plant357.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
HOSTED = 'crates/api/src/hosted.rs'
MEMBER = 'workers/site/src/member.rs'
EDGE = 'workers/edge/src/api.rs'
API_T = ['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'surfaces', '--', 'an_oversized_tier_read']
SITE_T = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', '--', 'a_follower_serves_only', 'a_learner_serves']
EDGE_T = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--lib', '--', 'only_row_free']

MUTANTS = [
    ("main's budget: a dump counts the rows' own bytes", HOSTED,
     '                    let bytes = packed_bytes(def.name, &k, &cols);',
     '                    let bytes: usize = k.iter().chain(&cols).map(|v| match v {\n'
     '                        Val::Text(t) => t.len(),\n'
     '                        Val::Blob(b) => b.len(),\n'
     '                        _ => 8,\n'
     '                    }).sum();', API_T),
    ("the packed count leaves out the escapes", HOSTED,
     "            self.0 += b.len() + b.iter().filter(|c| matches!(c, b'\"' | b'\\\\')).count();",
     '            self.0 += b.len();', API_T),
    ("main's follower: any number of dumps up to HEAVY_READS", MEMBER,
     '    if heavy && index && !leading && !learner && heavies >= FOLLOWER_DUMPS {',
     '    if heavy && index && !leading && !learner && heavies >= HEAVY_READS {', SITE_T),
    ("a learner is held to one dump", MEMBER,
     '    if heavy && index && !leading && !learner && heavies >= FOLLOWER_DUMPS {',
     '    if heavy && index && !leading && heavies >= FOLLOWER_DUMPS {', SITE_T),
    ("the git data API's writes read the whole tiers", EDGE,
     ' | ["git", "blobs" | "trees" | "commits" | "tags"])\n    )',
     ')\n    )', EDGE_T),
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
