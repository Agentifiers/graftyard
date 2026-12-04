#!/usr/bin/env python3
"""`residency` (`decisions/DECISIONS.md`, M7-WP14, F280): planted bugs in the residency rule and the detached fork.
`crates/identity/src/authz.rs`, `check_residency`: a root moves across a residency boundary, or a resident destination
takes a repository of an outside network. `crates/identity/src/finish.rs`, `fork`: a detached fork is finished as a
fork that joins the parent's network. `crates/git/src/lifecycle.rs`, `Detach`: refs without their copied pack.
`crates/git/src/tiers.rs`: no `detached` row. `crates/git/src/repo.rs`, `check`: an older entry's own-network
`Genesis` verifies.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant437.py          # every mutant
    python3 tests/m0carried/plant437.py 0        # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
AUTHZ = 'crates/identity/src/authz.rs'
FINISH = 'crates/identity/src/finish.rs'
LIFE = 'crates/git/src/lifecycle.rs'
TIERS = 'crates/git/src/tiers.rs'
REPO = 'crates/git/src/repo.rs'
WP3_T = (['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'wp3', 'residency'], '.')
AUDIT_T = (['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'audit', 'detached'], '.')
LIFE_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'lifecycle', 'detach'], '.')
GENESIS_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'lifecycle', 'own_network'], '.')


MUTANTS = [
    ("a network's root crosses a residency boundary", AUTHZ,
     "    let root_crosses = repo == network.root() && r_from != r_to && (r_from.is_some() || r_to.is_some());\n",
     "    let root_crosses = false;\n", WP3_T),
    ("a resident destination takes a repository of an outside network", AUTHZ,
     "    let network_outside = r_to.is_some() && r_net != r_to;\n",
     "    let network_outside = false;\n", WP3_T),
    ("a detached fork is finished as a fork that joins its parent's network", FINISH,
     "    let detached = f.network.root() == f.repo;\n",
     "    let detached = false;\n", AUDIT_T),
    ("a detached fork's refs commit without their copied pack", LIFE,
     "                if refs.is_empty() != pack.is_none() || *parent == repo {\n",
     "                if *parent == repo {\n", LIFE_T),
    ("a detached fork keeps no detached row", TIERS,
     "                    put_rec(w, \"detached\", Vec::new(), cut)\n",
     "                    let _ = cut;\n", LIFE_T),
    ("an older entry's own-network Genesis writes a detached row, moving committed history's digest", TIERS,
     "                    && format.version >= crate::lifecycle::REPO_FORMAT_DETACH.version\n",
     "                    && format.version > 0\n", (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'agent_load',
                                                    'a_roots_rows_do_not_move'], '.')),
    ("an older entry's Genesis on its own network verifies", REPO,
     "                    None if Some(network.root()) == self.base.repo\n",
     "                    None if false && Some(network.root()) == self.base.repo\n", GENESIS_T),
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
