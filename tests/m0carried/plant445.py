#!/usr/bin/env python3
"""F316 (`decisions/OPEN-QUESTIONS.md`; `decisions/DECISIONS.md`, `feed-ring-miss`): planted bugs in the ring-miss
fallback. A cursor below a member's floor is not marked a miss (the fifth run's 410), a cursor past every commit index
or of another group is marked one (a restore's cursor would reach the leader and skip events), a miss counts among the
three tried (a fifth member that holds it is never asked), the leader is asked beside a member that proved the cursor
gone, a leader serves every poll (the leader's load the design keeps off it), and a witness that leads serves the
fallback. Plants one mutant at a time, runs the tests that guard it, and restores the file byte for byte. Each line
prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant445.py          # every mutant
    python3 tests/m0carried/plant445.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
FEED = 'crates/git/src/feed.rs'
SITE = 'workers/site/src/feed.rs'
GIT_T = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'lease_gates', '--', 'cursor', 'learner_that_has_not']
SITE_T = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', '--', 'feed::']

MUTANTS = [
    ("a cursor below the floor is no miss", FEED,
     '    cursor.and_then(FeedCursor::decode).is_some_and(|c| c.group == group && c.index < oldest)',
     '    cursor.and_then(FeedCursor::decode).is_some_and(|c| c.group == group && c.index < oldest && false)', GIT_T),
    ("a cursor past the floor is a miss too", FEED,
     '    cursor.and_then(FeedCursor::decode).is_some_and(|c| c.group == group && c.index < oldest)',
     '    cursor.and_then(FeedCursor::decode).is_some_and(|c| c.group == group)', GIT_T),
    ("another group's cursor is a miss", FEED,
     '    cursor.and_then(FeedCursor::decode).is_some_and(|c| c.group == group && c.index < oldest)',
     '    cursor.and_then(FeedCursor::decode).is_some_and(|c| c.index < oldest)', GIT_T),
    ("a miss counts among the three tried", FEED,
     '    let tried: Vec<(usize, Answer)> = (answers.iter().enumerate().filter(|(_, a)| **a != Answer::Miss).take(3))',
     '    let tried: Vec<(usize, Answer)> = (answers.iter().enumerate().take(3).filter(|(_, a)| **a != Answer::Miss))',
     GIT_T),
    ("the leader is asked beside a proved gone", FEED,
     '    !answers.is_empty() && answers.iter().all(|a| *a == Answer::Miss)',
     '    answers.iter().any(|a| *a == Answer::Miss)', GIT_T),
    ("a leader serves every poll", SITE,
     '        (true, Full) if ring_miss => FeedRole::Follower,',
     '        (true, Full) => FeedRole::Follower,', SITE_T),
    ("a leading witness serves the fallback", SITE,
     '        (true, Full) if ring_miss => FeedRole::Follower,',
     '        (true, _) if ring_miss => FeedRole::Follower,', SITE_T),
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
