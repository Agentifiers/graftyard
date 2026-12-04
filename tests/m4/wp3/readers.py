#!/usr/bin/env python3
"""F167's guard: before an edge day adds a repository or chain format to FORMATS_ENABLED, every site must already
run a build that reads it. Otherwise each member refuses the marked command before it commits, and the edge answers
503 "the repository's members do not read record format ..." for it. The F160 row r1 did exactly that: it enabled
32.38 on graft-m4a's edge while the sites ran a8631a1e, which predates F160's reader.

Site deploys carry no commit annotation, and a site exposes no format list, so a site day records the commit it built
from (`record`, run by `tests/m4/wp3/bf71/days.sh site`), and an edge day checks against that record (`check`). A
format's reader commit is the first commit on the history of the site's build whose `crates/` or `workers/site/`
defines `Format { family: F, version: V }` (hex or decimal family); the format passes when that commit exists and
`git merge-base --is-ancestor <reader> <site build>` holds for every site.

    python3 tests/m4/wp3/readers.py record <install> <commit> <site>...   # after a site day deploys
    python3 tests/m4/wp3/readers.py check <install> <formats>             # before an edge day; 32.38,18.11

`check` prints one line per format and site and exits 1 when any site lacks a reader, or has no recorded build.
Records live in ~/.graft-<install>/site-builds.json: `{site: {"commit": sha, "at": iso}}`.
"""
import datetime
import json
import os
import re
import subprocess
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..', '..'))


def git(*a):
    return subprocess.run(['git', '-C', ROOT, *a], capture_output=True, text=True)


def path(install):
    return os.path.expanduser(f'~/.graft-{install}/site-builds.json')


def load(install):
    try:
        with open(path(install)) as f:
            return json.load(f)
    except FileNotFoundError:
        return {}


def reader(fmt, build):
    """The first commit in `build`'s history that defines `fmt` ("32.38"), or None."""
    fam, ver = (int(x) for x in fmt.split('.'))
    # Either spelling of the family, and nothing after the version digits but the closing brace.
    pat = rf'Format \{{ family: (0x{fam:x}|0x{fam:X}|{fam}), version: {ver} \}}'
    # -m: a format renumbered in a merge (AM3-WP6's 32.40 to 32.55 at merge, `format-order`) shows only in the merge's
    # own diff, which `git log -G` skips without it (LF-19 r1's edge day refused 32.55 and 0x12.21 the build defines).
    r = git('log', '-m', '--format=%H', '--reverse', '-G', pat, build, '--', 'crates', 'workers/site')
    hits = [h for h in r.stdout.split() if h]
    # -G also matches a commit that removed the line; keep the first whose tree still defines it.
    for h in hits:
        g = git('grep', '-qE', pat, h, '--', 'crates', 'workers/site')
        if g.returncode == 0:
            return h
    return None


def main():
    if len(sys.argv) < 4 or sys.argv[1] not in ('record', 'check'):
        print(__doc__)
        return 2
    op, install = sys.argv[1], sys.argv[2]
    if op == 'record':
        commit = git('rev-parse', '--verify', sys.argv[3] + '^{commit}').stdout.strip()
        if not commit:
            print(f'no commit {sys.argv[3]}')
            return 1
        rec = load(install)
        now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
        for site in sys.argv[4:]:
            rec[site] = {'commit': commit, 'at': now}
        os.makedirs(os.path.dirname(path(install)), exist_ok=True)
        with open(path(install), 'w') as f:
            json.dump(rec, f, indent=1, sort_keys=True)
        print(f'recorded {commit[:9]} for {", ".join(sys.argv[4:])}')
        return 0
    formats = [f for f in sys.argv[3].split(',') if f]
    rec = load(install)
    sites = sorted(s for s in rec if re.search(r'-site-[a-z]$', s))
    if not sites:
        print(f'READERS FAIL: no site build recorded in {path(install)}')
        return 1
    bad = 0
    for fmt in formats:
        for site in sites:
            build = rec[site]['commit']
            r = reader(fmt, build)
            ok = r is not None and git('merge-base', '--is-ancestor', r, build).returncode == 0
            print(f'{fmt} {site} build {build[:9]}: reader {r[:9] if r else "none"} {"ok" if ok else "MISSING"}')
            bad += not ok
    print('readers ok' if not bad else f'READERS FAIL: {bad} site and format pairs have no reader')
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main())
