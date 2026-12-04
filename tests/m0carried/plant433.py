#!/usr/bin/env python3
"""F299 (`decisions/OPEN-QUESTIONS.md`): a `TaskBox` alarm whose pointer read timed out (`Pointer::Unread`) re-arms
within `POINTER_TTL`, not a `HEARTBEAT` later (`crates/git/src/taskbox.rs`, `next_alarm`), so a missed pin holds the
box within F191's bound, counted from the read itself, so a long alarm (fh5: a 2,840 ms read inside a 27,955 ms
alarm) does not push it later. Plants one mutant at a time, runs the test that guards it, and restores the file byte for
byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant433.py          # every mutant
    python3 tests/m0carried/plant433.py 0        # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
TB = 'crates/git/src/taskbox.rs'
TB_T = (['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'taskbox', 'pointer_ttl'], '.')

MUTANTS = [
    ("every alarm waits a HEARTBEAT (main before F299)", TB,
     "            Duration::from_millis((read_at + graftyard_release::view::POINTER_TTL_MS).saturating_sub(now))\n",
     "            HEARTBEAT\n", TB_T),
    ("a timed-out read waits a little past POINTER_TTL", TB,
     "            Duration::from_millis((read_at + graftyard_release::view::POINTER_TTL_MS).saturating_sub(now))\n",
     "            Duration::from_millis((read_at + graftyard_release::view::POINTER_TTL_MS + 1).saturating_sub(now))\n",
     TB_T),
    ("every alarm re-arms at POINTER_TTL, read or not", TB,
     "        Pointer::Clear | Pointer::To(_) => HEARTBEAT,\n",
     "        Pointer::Clear | Pointer::To(_) => Duration::from_millis(graftyard_release::view::POINTER_TTL_MS),\n", TB_T),
    ("a timed-out read re-arms POINTER_TTL after the alarm's end, not the read (fh5's stretch, before the fix)", TB,
     "            Duration::from_millis((read_at + graftyard_release::view::POINTER_TTL_MS).saturating_sub(now))\n",
     "            Duration::from_millis(graftyard_release::view::POINTER_TTL_MS + 0 * read_at + 0 * now)\n", TB_T),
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
