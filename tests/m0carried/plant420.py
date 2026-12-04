#!/usr/bin/env python3
"""F286, F287 and F288 (`decisions/OPEN-QUESTIONS.md`). F286: an App JWT's `GET /app` and `GET /app/installations`
render GHES's `integration` and `installation` (`crates/api/src/rest.rs`), with `external_url` the App's page when the
record holds no homepage, and a page link when more follow. F287: the `Webhooks` consumer renders an entry only with App rows
read after it committed (`workers/site/src/hookseq.rs`, `rows_serve` and `rows_cover`), so a vendor App installed
just before its first pull request gets that delivery. F288: `graft-ops` uploads a rolled version with the deployed version's bindings
(`crates/release/src/ops.rs`, `upload_metadata`), and a version read returns a service binding without its `props`, so
the upload must set `BINDING_PROPS` again: without `AGENTS_FRONT`'s `{"pointer": true}` a rolled controller's `TaskBox`
alarms read every pointer as `Unread` (LF-19 r1 cell 7). Plants one mutant at a time, runs the test that guards it,
and restores the file byte for byte. Each line prints CAUGHT, MISSED, or DID NOT COMPILE. Run from the repository root:

    python3 tests/m0carried/plant420.py          # every mutant
    python3 tests/m0carried/plant420.py 0 2      # by number
"""
import os
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..'))
OPS = 'crates/release/src/ops.rs'
OPS_T = (['cargo', 'test', '-q', '-p', 'graftyard-release', '--lib', 'r57_'], '.')
HS = 'workers/site/src/hookseq.rs'
HS_T = (['cargo', 'test', '-q', '-p', 'graftyard-site', '--lib', 'app_rows_render'], '.')
REST = 'crates/api/src/rest.rs'
REST_T = (['cargo', 'test', '-q', '-p', 'graftyard-api', '--test', 'webhooks', 'an_apps_jwt_reads'], '.')

MUTANTS = [
    ("a record with no homepage renders no external_url", REST,
     "    let (external_url, description) = external.unwrap_or((&html, None));\n",
     "    let (external_url, description) = external.unwrap_or((\"\", None));\n", REST_T),
    ("the installations page drops its next link", REST,
     "pub fn installations_page(h: &crate::wire::Host, all: Vec<Value>, page: Page) -> Reply {\n    let more = all.len() > page.end();\n",
     "pub fn installations_page(h: &crate::wire::Host, all: Vec<Value>, page: Page) -> Reply {\n    let more = false;\n", REST_T),
    ("an installation's selection is always all", REST,
     "        graftyard_identity::RepoScope::Selected(_) => \"selected\",\n    };\n    let at = iso(since);\n",
     "        graftyard_identity::RepoScope::Selected(_) => \"all\",\n    };\n    let at = iso(since);\n", REST_T),
    ("the upload sends the read's bindings as they are (main before F288)", OPS,
     "                b[\"props\"][*k] = json!(v);\n",
     "", OPS_T),
    ("no binding is listed for props", OPS,
     "pub const BINDING_PROPS: &[(&str, &str, bool)] = &[(\"AGENTS_FRONT\", \"pointer\", true), (\"EDGE\", \"ssh\", true)];",
     "pub const BINDING_PROPS: &[(&str, &str, bool)] = &[(\"EDGE\", \"ssh\", true)];", OPS_T),
    ("every service binding gets the props", OPS,
     "            if b[\"type\"] == \"service\"\n                && let Some((_, k, v)) = BINDING_PROPS.iter().find(|(n, _, _)| b[\"name\"] == *n)\n",
     "            if b[\"type\"] == \"service\"\n                && let Some((_, k, v)) = BINDING_PROPS.first()\n", OPS_T),
    ("held rows render every entry (main before F287, with a cache age)", HS,
     "    read_at >= entry_at\n", "    read_at + 30_000 >= entry_at\n", HS_T),
    ("rows render the entry they were read beside", HS,
     "    read_at >= entry_at\n", "    read_at + 1 >= entry_at\n", HS_T),
    ("a batch runs to its end whatever its rows' age", HS,
     "        .take_while(|i| at(Index(*i)).is_none_or(|t| rows_serve(read_at, t)))\n",
     "        .take_while(|i| at(Index(*i)).is_some() || rows_serve(read_at, 0))\n", HS_T),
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
