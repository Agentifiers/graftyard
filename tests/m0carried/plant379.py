#!/usr/bin/env python3
"""M7-WP5, the evaluation install's agent parts dropped (`workers/site/src/feed.rs`, `feed_role`;
`workers/mcp/src/flow.rs`, `code_mode`; `decisions/DECISIONS.md`, "`solo-feed`" and "`eval-no-codemode`"): a `Solo`
group's leader that refuses every feed poll, every leader serving the feed, and Code Mode offered on an evaluation
install. Uses plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant379.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

FEED = 'workers/site/src/feed.rs'
FLOW = 'workers/mcp/src/flow.rs'
SITE = ['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'feed']
MCP = ['cargo', 'test', '-q', '-p', 'graftyard-mcp', '--test', 'wp2a', 'evaluation']
MUTANTS = [
    ("a Solo group's leader refuses every feed poll", FEED,
     '        (true, _) if alone => FeedRole::Follower,\n', '        (true, _) if alone => FeedRole::Leader,\n', SITE),
    ("every leader serves the feed", FEED,
     '        (true, _) => FeedRole::Leader,\n', '        (true, _) => FeedRole::Follower,\n', SITE),
    ("an evaluation install offers Code Mode", FLOW,
     '    if e.evaluation() {\n', '    if e.evaluation() && false {\n', MCP),
]

if __name__ == '__main__':
    run(MUTANTS)
