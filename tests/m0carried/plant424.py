#!/usr/bin/env python3
"""`lifeboat-owner-share` (M7-WP14, F277; `decisions/DECISIONS.md`, "`lifeboat-owner-share`"): planted bugs in the
lifeboat's per-owner share of a pass (`lifeboat/src/pass.rs`, `pass`, `next_cut`, `shared`, `take`, `page`): a turn
that takes the whole page budget while other owners' chains wait, a share that serves owners in key order instead of
by the bytes taken, pack copies that go to the owner with the most bytes or count copies not bytes, page bytes counted
against no owner, a repository's owner never recorded, a full page's rest never kept for the share, and a copy current
while a chain still waits.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant424.py          # every mutant
    python3 tests/m0carried/plant424.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
PASS = 'lifeboat/src/pass.rs'
T = (['cargo', 'test', '-q', '-p', 'graftyard-lifeboat', '--test', 'pass'], '.')

MUTANTS = [
    ("the turn takes the whole page budget while other owners' chains wait", PASS,
     "let turn_pages = if waiting == 0 { PAGES_PER_PASS } else { (PAGES_PER_PASS / (waiting + 1)).max(1) };",
     "let turn_pages = { let _ = waiting; PAGES_PER_PASS };", T),
    ("the share serves waiting chains in key order, not the owner with the fewest bytes", PASS,
     "        .min_by_key(|(o, c)| (bytes.get(o).copied().unwrap_or(0), *o, *c))\n",
     "        .min_by_key(|(o, c)| (*o, *c, bytes.len()))\n", T),
    ("pack copies go to the owner with the most bytes taken", PASS,
     "queues.iter_mut().filter(|(_, _, q)| !q.is_empty()).min_by_key(|(b, k, _)| (*b, *k))",
     "queues.iter_mut().filter(|(_, _, q)| !q.is_empty()).max_by_key(|(b, k, _)| (*b, *k))", T),
    ("pack copies are shared by count, not bytes", PASS,
     "        *b += o.bytes;\n", "        *b += 1;\n", T),
    ("page bytes count against no owner", PASS,
     "            *bytes.entry(owner_of(st, chain)).or_default() += b;\n",
     "            *bytes.entry(None).or_default() += b;\n", T),
    ("a repository's owner is never recorded", PASS,
     "        st.owners.insert(repo, o);\n", "        let _ = (repo, o);\n", T),
    ("a full page's rest is not kept for the share", PASS,
     "                    st.puller.cut.insert(p.chain);\n", "", T),
    ("a copy is current while a chain still waits", PASS,
     "        if drained && st.puller.cut.is_empty() && st.puller.behind.is_empty() && st.puller.halted.is_empty() {\n",
     "        if true {\n", T),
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
