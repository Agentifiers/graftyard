#!/usr/bin/env python3
"""Per-network CPU shares (M7-WP14, `design/DESIGN.md`, Git caches): planted bugs in the git cache container's
network share (`containers/git/server/main.go`, `validateGate.capLocked`, `eligibleLocked`, `stockTake`): a network
that may take every slot while another waits, a waiting network passed over for one already at its share, and a
stock refusal at the container's whole budget instead of the network's share.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant406.py          # every mutant
    python3 tests/m0carried/plant406.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
GO_MAIN = 'containers/git/server/main.go'
GO_T = (['go', 'test', '-count=1', '-run', 'TestGateNetShare|TestStockShare', '.'], 'containers/git/server')

MUTANTS = [
    ("a network's cap is every slot", GO_MAIN,
     "\t\treturn max(1, int(math.Ceil(float64(g.slots)*netShare)))\n", "\t\treturn g.slots\n", GO_T),
    ("any network's waiter is eligible, at its share or not", GO_MAIN,
     "\t\tif g.netRunning[w.net] < g.capLocked(w.net) {\n", "\t\tif w.net != \"\" {\n", GO_T),
    ("stock refuses at the container's budget, not the network's share", GO_MAIN,
     "\tif held = stockNets.running[net]; held >= share {\n",
     "\tif held = stockNets.running[net]; held >= stockMax {\n", GO_T),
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
