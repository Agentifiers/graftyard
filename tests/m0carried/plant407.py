#!/usr/bin/env python3
"""The account vCPU alarm (M7-WP14, F279; `workers/ops/src/lib.rs`, `vcpu_alarm`): planted bugs that page
only past 70% rather than at it, read `utilization.vcpus` (which a live call answered as 0), and accept a maximum of
zero.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant407.py          # every mutant
    python3 tests/m0carried/plant407.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
OPS = 'workers/ops/src/lib.rs'
OPS_T = (['cargo', 'test', '-q', '-p', 'graftyard-ops', '--lib', 'vcpu'], '.')

MUTANTS = [
    ("pages only past 70%, not at it", OPS,
     "    Ok((used * 100.0 >= pct * max).then(|| {\n", "    Ok((used * 100.0 > pct * max).then(|| {\n", OPS_T),
    ("reads utilization.vcpus as the usage", OPS,
     '    let used = result["usage"]["vcpus"].as_f64().ok_or("no usage.vcpus")?;\n',
     '    let used = result["utilization"]["vcpus"].as_f64().ok_or("no usage.vcpus")?;\n', OPS_T),
    ("a maximum of zero is not an error", OPS,
     "    if max <= 0.0 {\n", "    if max < 0.0 {\n", OPS_T),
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
