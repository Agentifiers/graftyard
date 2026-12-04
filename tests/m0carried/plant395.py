#!/usr/bin/env python3
"""M7-WP16's classic token scopes (`crates/identity/src/tokens.rs`, `ScopeSet`; `crates/identity/src/access.rs`,
`authorize_read`; `workers/edge/src/usertok.rs`, `classic_need` and `scope_refusal`; `decisions/DECISIONS.md`,
"`classic-scopes`"): a set stored before 0x11.6 that loses `repo`'s reach, a scope that no longer grants what it
includes, a named set stored in an old format, a private repository read with `public_repo` alone, a key add that
`read:public_key` passes, a delete that `repo` passes, and a refusal that names the token's own scopes as accepted.
Run from the repository root:

    python3 tests/m0carried/plant395.py          # every mutant
    python3 tests/m0carried/plant395.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

TOK = 'crates/identity/src/tokens.rs'
ACC = 'crates/identity/src/access.rs'
EDGE = 'workers/edge/src/usertok.rs'
SCOPES = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'scopes']
ACCESS = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'access']
EDGE_TEST = ['cargo', 'test', '-q', '-p', 'graftyard-edge', '--', 'usertok']
MUTANTS = [
    ("a token stored before 0x11.6 loses repo's reach", TOK,
     '        if !self.named() || need.is_empty() {\n', '        if need.is_empty() {\n', SCOPES),
    ("a scope no longer grants what it includes", TOK,
     '        let have = Self::closure(self.0);\n', '        let have = self.0;\n', SCOPES),
    ("a named set is stored in the format before it", TOK,
     '                if scopes.named() =>\n            {\n                TOKENS_FORMAT_V6\n',
     '                if scopes.named() =>\n            {\n                TOKENS_FORMAT_V2\n', SCOPES),
    ("a private repository reads with public_repo alone", ACC,
     '    if !p.scopes.allows(&["repo"]) || token_allows', '    if !p.scopes.allows(&["public_repo"]) || token_allows',
     ACCESS),
    ("read:public_key adds a key", EDGE,
     '(Method::Post, ["user", "keys"]) => need(&["write:public_key"], KEYS),',
     '(Method::Post, ["user", "keys"]) => need(&["read:public_key"], KEYS),', EDGE_TEST),
    ("repo deletes a repository", EDGE,
     'need(&["delete_repo"], graftyard_api::repos::DOC_DELETE)', 'need(&["repo"], graftyard_api::repos::DOC_DELETE)',
     EDGE_TEST),
    ("a refusal names the token's own scopes as what it needs", EDGE,
     '.with("x-accepted-oauth-scopes", graftyard_identity::ScopeSet::accepted(need.scopes))',
     '.with("x-accepted-oauth-scopes", have.header())', EDGE_TEST),
]

if __name__ == '__main__':
    run(MUTANTS)
