#!/usr/bin/env python3
"""M7-WP9's email gates (`crates/identity/src/email.rs`, `crates/identity/src/identity.rs`'s `decide_email`,
`crates/git/src/email.rs`): a lapsed code still spent, a verify code that verifies nothing, a code spent by the account
itself instead of the edge, a reply token whose tag is not checked, a comment body that reaches the HTML unescaped, and a
reply whose DMARC pass Cloudflare's MX did not write, and a
reply from an address that is not one of the token account's verified addresses. Run from the repository root:

    python3 tests/m0carried/plant343.py          # every mutant
    python3 tests/m0carried/plant343.py 0 2      # by number
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

ROWS = 'crates/identity/src/email.rs'
DECIDE = 'crates/identity/src/identity.rs'
MAIL = 'crates/git/src/email.rs'
ID = ['cargo', 'test', '-q', '-p', 'graftyard-identity', '--test', 'email']
GIT = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'email']
MUTANTS = [
    ("a code past its expires is still live, so a lapsed link verifies or resets", ROWS,
     '        self.codes.get(hash).filter(|c| c.expires > now)\n', '        self.codes.get(hash)\n', ID),
    ("a verify code is accepted and spends nothing, so the address stays unverified and the link works again", DECIDE,
     '                    done(smallvec![ev(EmailEvent::CodeUsed { hash: *hash })])\n',
     '                    done(smallvec![])\n', ID),
    ("the account itself may spend a code, so it verifies an address without the link", DECIDE,
     '            if !ops {\n                return Err(IdentityErr::Forbidden);\n            }\n            let Some(EmailCode',
     '            let Some(EmailCode', ID),
    ("a reply token's tag is not checked, so anyone can comment as any account", MAIL,
     '        (diff == 0).then_some(token)\n', '        Some(token)\n', GIT),
    ("a value is not escaped in the HTML part, so a comment body injects markup", MAIL,
     '            if html { escape_html(v, &mut out) } else { out.push_str(v) }\n',
     '            out.push_str(v)\n', GIT),
    ("a DMARC pass from any server counts, so a sender vouches for itself", MAIL,
     'ar.trim_start().starts_with("mx.cloudflare.net")\n            && ', '', GIT),
    ("the last Authentication-Results is read, so a pass the sender put under Cloudflare's fail counts", MAIL,
     'let first_ar = msg.headers().iter().find(', 'let first_ar = msg.headers().iter().rev().find(', GIT),
    ("the reply's From is not checked against the account's verified addresses, so a forwarded notice posts as its "
     "account", MAIL,
     'if verified.any(|a| a.eq_ignore_ascii_case(&self.from)) {', 'if { let _ = verified.next(); true } {', GIT),
]

if __name__ == '__main__':
    run(MUTANTS)
