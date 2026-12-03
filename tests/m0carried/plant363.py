#!/usr/bin/env python3
"""M7-WP13's site-admin gates (`crates/identity/src/authz.rs`'s `decide_site_admin`, `crates/git/src/site_admin.rs`,
`crates/git/src/issue_ops/call.rs`): an undelete after `retain_until`, a non-admin who deletes or undeletes, a delete
kept past 90 days, a deleted account whose repositories still resolve, an unlock by a non-admin or past its cap, a
bypass without its audit, and a bypass under a lapsed unlock. Run from the repository root:

    python3 tests/m0carried/plant363.py          # every mutant
    python3 tests/m0carried/plant363.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

AUTHZ = 'crates/identity/src/authz.rs'
UNLOCK = 'crates/git/src/site_admin.rs'
CALL = 'crates/git/src/issue_ops/call.rs'
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'site_admin']
GIT = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'lifecycle']
MUTANTS = [
    ("an account undeletes after its retain_until, so day 91 restores", AUTHZ,
     '                    if s.at >= t.retain_until {\n                        return Err(AuthzErr::RetentionEnded { retain_until: t.retain_until });\n',
     '                    if false {\n                        return Err(AuthzErr::RetentionEnded { retain_until: t.retain_until });\n',
     ID),
    ("a repository undeletes after its retain_until, so day 91 restores", AUTHZ,
     '                    if s.at >= retain_until {\n                        return Err(AuthzErr::RetentionEnded { retain_until });\n',
     '                    if false {\n                        return Err(AuthzErr::RetentionEnded { retain_until });\n',
     ID),
    ("anyone deletes and undeletes accounts, not only a site admin", AUTHZ,
     '            if !is_site_admin {\n                return Err(AuthzErr::Forbidden);\n            }\n            if reason.trim()',
     '            let _ = is_site_admin;\n            if reason.trim()', ID),
    ("a deleted account's repositories still resolve, so its private repositories serve while it is deleted", AUTHZ,
     '        if self.tombstone().is_some() {\n            return None;\n        }\n', '', ID),
    ("a deleted account's own admins still write to it", AUTHZ,
     '        if s.tombstone().is_some() && !self.cred.is_operator() {\n', '        if false {\n', ID),
    ("anyone unlocks a repository, not only a site admin", UNLOCK,
     '        if !is_site_admin(deps, UserId(admin)) {\n            return Err(SiteAdminErr::Forbidden);\n        }\n', '',
     GIT),
    ("an unlock has no cap, so one unlock opens a repository for good", UNLOCK,
     ' || self.until.0 > s.at().0.saturating_add(UNLOCK_MAX_MS)', '', GIT),
    ("a bypass write carries no audit event", CALL,
     '        if let Some((admin, l)) = bypass\n            && !evs.is_empty()\n',
     '        if let Some((admin, l)) = bypass\n            && evs.is_empty()\n', GIT),
    ("a lapsed unlock still bypasses", CALL,
     '                Some(l) if l.until > s.at() && crate::site_admin::is_site_admin(deps, u) => Some((u.0, l)),\n',
     '                Some(l) if crate::site_admin::is_site_admin(deps, u) => Some((u.0, l)),\n', GIT),
]

if __name__ == '__main__':
    run(MUTANTS)
