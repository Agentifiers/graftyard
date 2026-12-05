#!/usr/bin/env python3
"""hot-shards: planted bugs in the git cache shard's catch-up and rehydrate (`crates/git/src/catchup.rs`), the
whole-tier read's byte budget (`crates/api/src/hosted.rs`), and the shard container (`containers/git/server`). Plants one
mutant at a time, runs the tests that gate it, and restores the file byte for byte. Each line prints CAUGHT with the
failing tests, MISSED, or DID NOT COMPILE. Never run it while a site day builds from this worktree. Run from the
worktree root:

    python3 tests/am1/hotshards/plant.py          # every mutant
    python3 tests/am1/hotshards/plant.py 0 3      # by number
"""
import os, subprocess, sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..', '..', '..'))
CU = 'crates/git/src/catchup.rs'
HOSTED = 'crates/api/src/hosted.rs'
GO = 'containers/git/server/main.go'
CATCHUP = ('cargo', ['-p', 'graftyard-git', '--test', 'catchup'], '')
SURFACES = ('cargo', ['-p', 'graftyard-api', '--test', 'surfaces'], 'tier')
GOTEST = ('go', [], 'Derived|Have|409|Ingest')
PRSYNC = 'crates/git/src/prsync.rs'
PRSYNC_T = ('cargo', ['-p', 'graftyard-git', '--test', 'prsync'], 'a_leader_far')
PACK = 'crates/git/src/pack.rs'
PACK_T = ('cargo', ['-p', 'graftyard-git', '--lib'], 'base64')
EDGE = 'workers/edge/src/lib.rs'
EDGE_T = ('cargo', ['-p', 'graftyard-edge', '--lib'], 'validate_falls_back')
EDGE_C = ('cargo', ['-p', 'graftyard-edge', '--lib'], 'cold_shard_is_tried_last')
SHARD = 'crates/git/src/shard.rs'
SHARD_T = ('cargo', ['-p', 'graftyard-git', '--test', 'shard'], 'a_promotion')
SHARD_W = ('cargo', ['-p', 'graftyard-git', '--test', 'shard'], 'a_shard_answers_warming')
EDGE_N = ('cargo', ['-p', 'graftyard-edge', '--lib'], 'every_shard_try')
SITEHOST = 'workers/site/src/host.rs'
GOMIDX = ('go', [], 'Midx')
GOBATCH = ('go', [], 'IngestBatch')
CATCHUP_B = ('cargo', ['-p', 'graftyard-git', '--test', 'catchup'], 'a_rehydrate_ingests_runs')
SITE_P = ('cargo', ['-p', 'graftyard-site', '--lib'], 'local_entries')
GODER = ('go', [], 'Derived')
GOREPACK = ('go', [], 'RefsRepacks')
SHARD_P = ('cargo', ['-p', 'graftyard-git', '--test', 'shard'], 'a_pool_shard')
SHARD_K = ('cargo', ['-p', 'graftyard-git', '--test', 'shard'], 'a_leader_keeps')
SHARD_V = ('cargo', ['-p', 'graftyard-git', '--test', 'shard'], 'a_shard_answers_422')
EDGE_V = ('cargo', ['-p', 'graftyard-edge', '--lib'], 'only_a_shards_422')

# (name, file, old, new, tests)
MUTANTS = [
    ('the cursor moves to the end of the range asked for, not the last entry received (blocker 12)', CU,
     '        Some(l) if ok && l.index <= to => Ok(l.index),', '        Some(l) if ok && l.index <= to => Ok(to),',
     CATCHUP),
    ('an empty page ends the catch-up as if caught up', CU,
     '        page_end(chain, from, to, &page)?;\n        let k = fits(',
     '        if page.is_empty() {\n            break;\n        }\n        page_end(chain, from, to, &page)?;\n        let k = fits(',
     CATCHUP),
    ('no page is read ahead while one applies', CU, '        if next <= to && !full {\n', '        if false {\n', CATCHUP),
    ('a resumed rehydrate starts a new repository (blocker 11)', CU,
     '    let resumed = saved.rehydrating().await?.filter(|(d, _)| *d == disk).map(|(_, s)| s);',
     '    let resumed: Option<Rehydrating> = None;', CATCHUP),
    ('a resumed rehydrate reads its tail from the last Promoted again', CU,
     '        let from = |state: &Rehydrating| Index(tail_start(promoted.as_ref()).0.max(state.tail.at(*chain).0 + 1));',
     '        let from = |_: &Rehydrating| tail_start(promoted.as_ref());', CATCHUP),
    ('a resumed rehydrate ingests the marked packs again', CU, '    if !state.marked {\n        // Every promoted pack first', '    if true {\n        // Every promoted pack first', CATCHUP),
    ('packs the container already holds are sent again', CU,
     '    let held = if loads.len() > 1 { io.have(&sums).await? } else { BTreeSet::new() };',
     '    let held: BTreeSet<Digest> = BTreeSet::new();\n    let _ = &sums;', CATCHUP),
    ('a rehydrate reads the whole log, not only above the last Promoted (blocker 9)', CU,
     '        let from = |state: &Rehydrating| Index(tail_start(promoted.as_ref()).0.max(state.tail.at(*chain).0 + 1));',
     '        let from = |state: &Rehydrating| Index(1u64.max(state.tail.at(*chain).0 + 1));', CATCHUP),
    ('an unresolved pack keeps the cursor, so every call fails on it', CU,
     '            Err(Stop::Unresolved(e)) => {\n                saved.drop_cursor().await?;\n',
     '            Err(Stop::Unresolved(e)) => {\n', CATCHUP),
    ('the catch-up cursor is saved only at the end of the range', CU,
     '            cursor.advance(chain, last);\n            saved.put_cursor(disk, cursor).await?;\n',
     '            cursor.advance(chain, last);\n            if last == Index(u64::MAX) {\n'
     '                saved.put_cursor(disk, cursor).await?;\n            }\n', CATCHUP),
    ('a rehydrate loads only the last promotion first, not the earlier ones still in the log', CU,
     '                if let Some(p) = e.promoted.as_ref().filter(|p| p.pack.stored_id() == Some(*id)) {',
     '                if let Some(p) = e.promoted.as_ref().filter(|p| false && p.pack.stored_id() == Some(*id)) {', CATCHUP),
    ('the promotions load newest range first, not oldest first', CU,
     '                    gc.or_else(|| records.get(&id).map(|(_, p)| p.from)).or_else(|| at.get(&id).copied())',
     '                    gc.or_else(|| records.get(&id).map(|(_, p)| Index(u64::MAX - p.from.0))).or_else(|| at.get(&id).copied())',
     CATCHUP),
    ('a leader scan reads every stored row in one alarm', PRSYNC,
     '        if bytes >= SCAN_BYTES {\n            return Ok(true);\n        }\n', '', PRSYNC_T),
    ('a scan cut at its byte budget says nothing is left', PRSYNC,
     '        if bytes >= SCAN_BYTES {\n            return Ok(true);\n', '        if bytes >= SCAN_BYTES {\n            return Ok(false);\n',
     PRSYNC_T),
    ('base64 decode accepts a byte outside the alphabet', PACK,
     'Some(VALUE[*b as usize]).filter(|v| *v != 0xff)?', 'Some(VALUE[*b as usize] & 63)?', PACK_T),
    ('a whole-tier read counts rows only (blocker 5)', HOSTED,
     '                    if budget.rows == 0 || budget.bytes < bytes {',
     '                    if budget.rows == 0 {', SURFACES),
    ('an ingest missing a named object answers 422, not 409', GO,
     ' ||\n\t\tstrings.Contains(s, "did not receive expected object")', '', GOTEST),
    ('derived git work counts in /load (A31)', GO, '\t\tmarked = marked || e == derivedEnv',
     '\t\tmarked = marked && e == derivedEnv', GOTEST),
    ('/have lists packs never ingested', GO,
     '\t\tif _, err := os.Stat(filepath.Join(rp, "graft", sum+".objs")); err == nil {',
     '\t\tif _, err := os.Stat(filepath.Join(rp, "graft")); err == nil {',
     GOTEST),
    ('a push validate falls back to a Witness site, which has no git cache', EDGE,
     "**s != record.home && **k == graftyard_types::MemberKind::Full", "**s != record.home", EDGE_T),
    ('a push validate tries the sites in record order, not the home site first', EDGE,
     '    std::iter::once(record.home).chain(others).collect()',
     '    record.sites.iter().copied().filter(|s| others.contains(s) || *s == record.home).collect()',
     EDGE_T),
    ('a cold shard is skipped altogether rather than tried last', EDGE,
     '    warm.into_iter().chain(cold).collect()', '    if warm.is_empty() { cold } else { warm }', EDGE_C),
    ('the warm shards are reordered by site id, losing the home-first order', EDGE,
     "    let (warm, cold): (Vec<_>, Vec<_>) = sites.into_iter().partition(|s| !cold(*s));",
     "    let (mut warm, cold): (Vec<_>, Vec<_>) = sites.into_iter().partition(|s| !cold(*s));\n    warm.sort();",
     EDGE_C),
    ('a promotion falls back to a Witness site, which has no git cache', SHARD,
     '    let full = record.content_sites();\n', '    let full: Vec<SiteId> = record.sites.iter().copied().collect();\n', SHARD_T),
    ('a promotion tries the home site first, not the leader\'s own', SHARD,
     '    full.iter().copied().filter(|s| *s == me).chain(full.iter().copied().filter(|s| *s != me)).collect()',
     '    let _ = me;\n    full.iter().copied().filter(|s| *s == record.home).chain(full.iter().copied().filter(|s| *s != record.home)).collect()', SHARD_T),
    ('a promotion moves on after the packs\' own 422', SHARD, '    status != 422', '    status != 0', SHARD_T),
    ('a promotion gives up on its own shard\'s 503 warming', SHARD, '    status != 422',
     '    status != 422 && status != 503', SHARD_T),
    ('a rehydrating shard answers warming at once even to a caller\'s last try', SHARD,
     '    pool_cold || (follows && rehydrating)', '    pool_cold || rehydrating', SHARD_W),
    ('a shard answers warming at once to any caller with somewhere else to go, rehydrating or not', SHARD,
     '    pool_cold || (follows && rehydrating)', '    pool_cold || follows', SHARD_W),
    ('a cold pool shard waits on a forwarded push', SHARD,
     '    pool_cold || (follows && rehydrating)', '    follows && rehydrating', SHARD_W),
    ('the edge\'s last shard try also says another follows', EDGE,
     '    let next = if i + 1 < n { "&next=1" } else { "" };', '    let next = "&next=1";', EDGE_N),
    ('the edge\'s home try waits as long as the others', EDGE,
     '    let wait = if i == 0 { VALIDATE_WAIT_HOME_S } else { VALIDATE_WAIT_OTHER_S };\n    let next',
     '    let wait = VALIDATE_WAIT_OTHER_S;\n    let next', EDGE_N),
    ('a remote /entries read gets the large page too', SITEHOST, '        Some(b) if local =>', '        Some(b) =>',
     SITE_P),
    ('a local /entries read is not capped', SITEHOST,
     'b.clamp(ENTRIES_PAGE_BYTES as u64, max as u64) as usize',
     'b.max(ENTRIES_PAGE_BYTES as u64) as usize', SITE_P),
    ('a resumed rehydrate never loads a promotion recorded after its marked phase', CU,
     '    if state.marked && gap {', '    if false && gap {', CATCHUP),
    ('a place an older release saved is trusted to have loaded up to its tail cursor', CU,
     '        None => true,', '        None => tail_start(p.as_ref()) > Index(state.tail.at(*c).0 + 1),', CATCHUP),
    ('ingest never writes a multi-pack-index', GO,
     '\tm.n++\n\tif m.n < midxEvery || !m.mu.TryLock() {', '\tm.n++\n\tif true || !m.mu.TryLock() {',
     GOMIDX),
    ('the multi-pack-index is written once and never again', GO, '\tm.n = 0\n\tgo func() {',
     '\tm.n = -1 << 30\n\tgo func() {', GOMIDX),
    # hot-shards-3
    ('a running derived command counts its children only once they exit (A31 accounting)', GO,
     '\t\t\tusec += cpu[p]\n', '', GODER),
    ('a shard answers every failed validate 422, so a kill refuses the push', SHARD,
     '        Some(s) if (400..500).contains(&s) => 422,', '        _ if true => 422,', SHARD_V),
    ('a container 5xx is the pack\'s answer', SHARD,
     '        Some(s) if (400..500).contains(&s) => 422,', '        Some(s) if (400..600).contains(&s) => 422,', SHARD_V),
    ('the edge answers unpacker error when every shard failed without a 422', EDGE,
     '    if let Some((_, _, e)) = tries.iter().find(|(_, s, _)| *s == 422) {',
     '    if let Some((_, _, e)) = tries.last() {', EDGE_V),
    ('the edge refuses a push no shard could check as unpacker error (merge with LM-1\'s ShardRefusal)', EDGE,
     '        ShardRefusal::Unavailable(_) => None,', '        ShardRefusal::Unavailable(why) => Some(Refusal::unpack_failed(why)),',
     ('cargo', ['-p', 'graftyard-edge', '--lib'], 'a_busy_git_cache')),
    ('a rehydrate drops its place with the cursor, before its last catch-up reaches the head (05:12 stall)', CU,
     '    saved.put_cursor(&disk, &cursor).await?;\n    lap(&mut ms, "refs");',
     '    saved.put_cursor(&disk, &cursor).await?;\n    saved.drop_rehydrating().await?;\n    lap(&mut ms, "refs");',
     ('cargo', ['-p', 'graftyard-git', '--test', 'catchup'], 'a_rehydrate_is_marked')),
    ('the catch-up that finishes a cut-off rehydrate keeps its place', CU,
     '    if finishing && !behind {\n        saved.drop_rehydrating().await?;\n    }', '    let _ = finishing;',
     ('cargo', ['-p', 'graftyard-git', '--test', 'catchup'], 'a_rehydrate_is_marked')),
    ('the repack writes no commit-graph (B0-29 CPU climb)', GO,
     '"commit-graph", "write", "--reachable"', '"commit-graph", "verify", "--no-progress", "--reachable"', GOREPACK),
    ('a pool shard that answered warming still gets every push', SHARD,
     '    cold_at.is_none_or(|at| now >= at.saturating_add(POOL_COLD_SKIP_MS))', '    let _ = (cold_at, now);\n    true',
     SHARD_P),
    ('a pool shard that answered warming is never tried again', SHARD,
     '    cold_at.is_none_or(|at| now >= at.saturating_add(POOL_COLD_SKIP_MS))', '    let _ = now;\n    cold_at.is_none()',
     SHARD_P),
    ('a leadership catches the shards up once and never again', SHARD,
     '    last.is_none_or(|(at, was)| applied > was && now >= at.saturating_add(KEEP_WARM_MS))',
     '    let _ = (now, applied);\n    last.is_none()', SHARD_K),
    ('an idle group keeps waking its shards', SHARD,
     '    last.is_none_or(|(at, was)| applied > was && now >= at.saturating_add(KEEP_WARM_MS))',
     '    let _ = applied;\n    last.is_none_or(|(at, _)| now >= at.saturating_add(KEEP_WARM_MS))', SHARD_K),
    # rehydrate-batch (tests/am1/results/rehydrate-batch.md)
    ('each inline pack is still one ingest call', CU,
     '                        if !batch.is_empty() && bytes + b.len() > INGEST_BATCH_BYTES {',
     '                        if !batch.is_empty() {', CATCHUP_B),
    ('a batch whose packs answer Later is not retried from the pack that did', CU,
     '                        retry.push(left[i + k]);', '                        retry.push(left[i]);',
     CATCHUP_B),
    ('a batch never splits: two packs carrying one object fail the call', GO,
     '\t\tmid := len(run) / 2\n', '\t\treturn fmt.Errorf("batch of %d: %v", len(run), err)\n\t\tmid := len(run) / 2\n',
     GOBATCH),
    ('a batch records every object under its first pack', GO, '\t\tif k < len(run) {\n\t\t\tobjs[k]',
     '\t\tif k = 0; k < len(run) {\n\t\t\tobjs[k]', GOBATCH),
    ('a batch records the thin bases --fix-thin appended as the last pack\'s', GO,
     '\t\tif k < len(run) {\n\t\t\tobjs[k]', '\t\tif k = min(k, len(run)-1); k < len(run) {\n\t\t\tobjs[k]', GOBATCH),
    ('a pack whose base is missing fails the batch instead of answering later', GO,
     '\t\t\tif unresolved(err) {\n\t\t\t\tresults[run[0]] = "later"',
     '\t\t\tif false && unresolved(err) {\n\t\t\t\tresults[run[0]] = "later"', GOBATCH),
    # hot-shards-4
    ('a repack searches no deltas (--window=0)', GO,
     '"repack", "-d", "-q", "--geometric=2", "--write-midx"}', '"repack", "-d", "-q", "--geometric=2", "--write-midx", "--window=0"}', GOREPACK),
    ('fsck runs alongside a repack', GO,
     '\trepacking.Lock()\n\tdefer repacking.Unlock()\n\tout, err := git(rp, nil, nil, "fsck"',
     '\tout, err := git(rp, nil, nil, "fsck"', ('go', [], 'RepackHolds')),
    ('a busy member still serves 4 MB local pages', SITEHOST,
     '    let max = if reads >= ENTRIES_BUSY_READS { ENTRIES_BUSY_PAGE_BYTES } else { ENTRIES_LOCAL_PAGE_BYTES_MAX };',
     '    let _ = reads;\n    let max = ENTRIES_LOCAL_PAGE_BYTES_MAX;', SITE_P),
]


# A mutant can leave a test looping for ever (#9's unsaved cursor never lets a run's pieces end). `timeout` kills the
# whole process group, the test binary too, and a run it ended counts as caught: the suite never passes.
LIMIT = ['timeout', '-k', '10', '600']


def run(tests):
    kind, args, filt = tests
    if kind == 'go':
        r = subprocess.run([*LIMIT, 'go', 'test', '-count=1', '-run', filt, './...'], cwd=os.path.join(ROOT, 'containers/git/server'),
                           capture_output=True, text=True)
        out = r.stdout + r.stderr
        failed = sorted({l.split()[2] for l in out.splitlines() if l.startswith('--- FAIL')})
        return r, out, failed
    env = dict(os.environ, PATH=os.path.expanduser('~/.cargo/bin:') + os.environ['PATH'])
    r = subprocess.run([*LIMIT, 'cargo', 'test', *args, '--no-fail-fast', '--', filt], cwd=ROOT, env=env,
                       capture_output=True, text=True)
    out = r.stdout + r.stderr
    failed = sorted({l.split()[1] for l in out.splitlines() if l.startswith('test ') and l.endswith('FAILED')})
    return r, out, failed


def plant(n, name, path, old, new, tests):
    f = os.path.join(ROOT, path)
    orig = open(f, 'rb').read()
    src = orig.decode()
    assert src.count(old) == 1, (name, 'anchor not unique', src.count(old))
    open(f, 'w').write(src.replace(old, new, 1))
    try:
        r, out, failed = run(tests)
        compile_err = 'error[' in out or '\nerror: could not compile' in out or 'build failed' in out
        if compile_err and not failed:
            verdict = 'DID NOT COMPILE'
        else:
            verdict = 'CAUGHT' if r.returncode != 0 and (failed or r.returncode == 124) else 'MISSED'
        if r.returncode == 124:
            failed = [*failed, '(timed out)']
        print(f'{n:2} {verdict:8} {name}: {", ".join(failed)}', flush=True)
    finally:
        open(f, 'wb').write(orig)
    assert open(f, 'rb').read() == orig


if __name__ == '__main__':
    pick = [int(a) for a in sys.argv[1:]] or range(len(MUTANTS))
    for n in pick:
        plant(n, *MUTANTS[n])
