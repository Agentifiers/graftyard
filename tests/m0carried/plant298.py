#!/usr/bin/env python3
"""F162 and F161 (`decisions/DECISIONS.md`, "`tier-off-leader`", the `elect-self` amendment, and "`claim-wait`"):
a leader's own self-naming decline counts as no leader known (`graftyard_lookup::spread_verdict`), so a quiet
group's dump goes `Elect` and is served on the second pass, while a member that names another member as leader still
makes `TierOff`; and a bootstrap member waits CLAIM_WAIT for its claim, inside the edge's JOIN_WAIT. Run from the
repository root:

    python3 tests/m0carried/plant298.py          # every mutant
    python3 tests/m0carried/plant298.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

LK = 'crates/lookup/src/lib.rs'
MB = 'workers/site/src/member.rs'
LOOK = ['cargo', 'test', '-q', '-p', 'graftyard-lookup', '--lib', '--', 'leaders_own_decline',
        'whole_tier_read_every_member', 'leaderless_group_read_only']
SITE = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', '--', 'the_claim_wait_covers']
NAMED = '.and_then(Value::as_u64).is_some_and(|l| from.get(i).is_none_or(|s| u64::from(s.0) != l)))'
FROM = '        let from: Vec<SiteId> = asked.iter().map(|(t, _)| t.site).collect();'
MUTANTS = [
    ("main's rule: a leader naming itself counts as a named leader, so r2b's read is TierOff", LK, NAMED,
     '.and_then(Value::as_u64).is_some_and(|_| { let _ = (i, from); true }))', LOOK),
    ("any member naming site 0 counts as no leader, so another member's leader is ignored", LK, NAMED,
     '.and_then(Value::as_u64).is_some_and(|l| { let _ = (i, from); l != 0 }))', LOOK),
    ("every named leader counts as none, so a known leader's decline elects", LK, NAMED,
     '.and_then(Value::as_u64).is_some_and(|_| { let _ = (i, from); false }))', LOOK),
    ("the pass gives the verdict no sites, so the leader's own name still counts", LK, FROM,
     '        let from: Vec<SiteId> = Vec::new();\n        let _ = &asked;', LOOK),
    ("the pass gives the sites in reverse, so each answer is matched to the wrong member", LK, FROM,
     '        let from: Vec<SiteId> = asked.iter().rev().map(|(t, _)| t.site).collect();', LOOK),
    ("main's claim wait of 5 s", MB, 'pub const CLAIM_WAIT: Duration = Duration::from_secs(10);',
     'pub const CLAIM_WAIT: Duration = Duration::from_secs(5);', SITE),
    ("a claim wait past what the join leaves of JOIN_WAIT", MB, 'pub const CLAIM_WAIT: Duration = Duration::from_secs(10);',
     'pub const CLAIM_WAIT: Duration = Duration::from_secs(30);', SITE),
]

if __name__ == '__main__':
    run(MUTANTS)
