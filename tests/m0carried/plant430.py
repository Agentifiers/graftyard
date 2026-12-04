#!/usr/bin/env python3
"""F298 (`decisions/DECISIONS.md`, "`push-caps`", revised): planted bugs in the counter's push ledger
(`crates/wire/src/rate.rs`, `PushLedger`), which admits a capped push, reserves its bytes and trues them up. A window
admitted at its cap, a push that declared no size reserving nothing, a retried ask counted twice, a refused push left
holding its bytes, the true-up ignored, a check that reserves, and the previous window counted in the current one.

Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line prints
CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant430.py          # every mutant
    python3 tests/m0carried/plant430.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
WIRE = 'crates/wire/src/rate.rs'
WIRE_T = (['cargo', 'test', '-q', '-p', 'graftyard-wire', '--lib', 'rate::'], '.')

MUTANTS = [
    ("a byte window at its cap admits one more push", WIRE,
     "            && used >= cap\n        {\n            return PushAnswer::Bytes",
     "            && used > cap\n        {\n            return PushAnswer::Bytes", WIRE_T),
    ("a push that declares no size reserves nothing", WIRE,
     "            Some(cap) => a.want.unwrap_or(cap - used),\n",
     "            Some(_) => a.want.unwrap_or(0),\n", WIRE_T),
    ("a retried ask reserves again", WIRE,
     "        if let Some(r) = self.pushes.get(&a.id).filter(|_| !a.check) {\n",
     "        if let Some(r) = self.pushes.get(&a.id).filter(|_| false) {\n", WIRE_T),
    ("a push refused at its lease cap keeps a reservation", WIRE,
     "        {\n            return PushAnswer::Pushes { held };\n        }\n",
     "        {\n            self.pushes.insert(a.id.clone(), Reserved { window: w, bytes: a.want.unwrap_or(0), isolate: a.isolate.clone(), done: false });\n            return PushAnswer::Pushes { held };\n        }\n",
     WIRE_T),
    ("the true-up keeps the reservation", WIRE,
     "            r.bytes = bytes;\n            r.done = true;\n",
     "            r.done = true;\n", WIRE_T),
    ("a check reserves the window's rest", WIRE,
     "        if a.check {\n            return PushAnswer::Admitted { reserved: 0, used };\n        }\n",
     "", WIRE_T),
    ("the previous window counts in the current one", WIRE,
     "        self.pushes.values().filter(|r| r.window == window).map(|r| r.bytes).sum()\n",
     "        self.pushes.values().filter(|r| r.window <= window).map(|r| r.bytes).sum()\n", WIRE_T),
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
