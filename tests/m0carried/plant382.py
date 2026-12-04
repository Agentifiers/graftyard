#!/usr/bin/env python3
"""F250, the evaluation install on workerd (`lifeboat/src/r2.rs`, `crates/git/src/shard.rs`, `local_shard_url`,
`workers/evaluation/pump.mjs`, `crates/git/src/log_archive.rs`): graft-blob's R2 store renames metadata without
syncing its directory, drops the old data before the new metadata, drops a multipart upload before its object, and
ignores `etagMatches`; the shard seam takes `SHARD_URL` on an object with a container; the pump claims a cron period
after the scheduled call, or runs it every tick; and a `Solo` group's log archive still needs two buckets. Uses
plant121's `run`. Run from the repository root:

    python3 tests/m0carried/plant382.py          # every mutant
"""
import os
import sys

sys.path.insert(0, os.path.dirname(__file__))
from plant121 import run  # noqa: E402

R2 = 'lifeboat/src/r2.rs'
SHARD = 'crates/git/src/shard.rs'
PUMP = 'workers/evaluation/pump.mjs'
ARCHIVE = 'crates/git/src/log_archive.rs'
BLOB = ['cargo', 'test', '-q', '-p', 'graftyard-lifeboat', '--test', 'blob']
SEAM = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'shard', 'local_shard']
NODE = ['node', '--test', 'workers/evaluation/tests/pump.test.mjs']
LOG = ['cargo', 'test', '-q', '-p', 'graftyard-git', '--test', 'log_archive', 'an_archive_held']
MUTANTS = [
    ("a metadata rename is not made durable", R2,
     '    fs.rename(&tmp, path)?;\n    fs.fsync_dir(path.rsplit_once(\'/\').map_or("", |(d, _)| d))\n',
     '    fs.rename(&tmp, path)\n', BLOB),
    ("an overwrite drops the old data before the new metadata", R2,
     '        let n = self.next();\n        replace(fs, &meta_path(bucket, key), &serde_json::to_vec(&m).expect("json"), n)?;\n'
     '        let old = self.index.entry(bucket.into()).or_default().insert(key.into(), m.clone());\n'
     '        if let Some(o) = old {\n            remove(fs, &data_path(bucket, key, &o.version))?;\n        }\n',
     '        if let Some(o) = self.index.get(bucket).and_then(|b| b.get(key)).cloned() {\n'
     '            remove(fs, &data_path(bucket, key, &o.version))?;\n        }\n        let n = self.next();\n'
     '        replace(fs, &meta_path(bucket, key), &serde_json::to_vec(&m).expect("json"), n)?;\n'
     '        self.index.entry(bucket.into()).or_default().insert(key.into(), m.clone());\n', BLOB),
    ("a multipart completion drops its upload before the object is stored", R2,
     '        let m = self.put(fs, bucket, key, &body, u.custom, None, &OnlyIf::default(), now)?;\n'
     '        self.drop_upload(fs, bucket, id)?;\n',
     '        self.drop_upload(fs, bucket, id)?;\n'
     '        let m = self.put(fs, bucket, key, &body, u.custom, None, &OnlyIf::default(), now)?;\n', BLOB),
    ("etagMatches is ignored", R2,
     '        let hit = |l: &Vec<String>| have.is_some_and(|m| l.iter().any(|e| e == "*" || e == m.etag()));\n',
     '        let hit = |l: &Vec<String>| have.is_some_and(|m| l.iter().any(|e| e == "*" || e == m.etag() || true));\n',
     BLOB),
    ("a shard object with a container takes SHARD_URL", SHARD,
     '    (evaluation && !container && loopback).then_some(url)\n',
     '    (evaluation && loopback).then_some(url)\n', SEAM),
    ("the pump claims a cron period after the scheduled call", PUMP,
     '      await this.ctx.storage.put("cron", tick.period);\n      try {\n'
     '        await this.env.SITE.scheduled({ cron: tick.cron, scheduledTime: now });\n'
     '      } catch (e) {\n        console.error(`pump: scheduled pass failed: ${e}`);\n      }\n',
     '      try {\n        await this.env.SITE.scheduled({ cron: tick.cron, scheduledTime: now });\n'
     '      } catch (e) {\n        console.error(`pump: scheduled pass failed: ${e}`);\n      }\n'
     '      await this.ctx.storage.put("cron", tick.period);\n', NODE),
    ("the pump runs the scheduled pass on every tick", PUMP,
     '  return { period, run: claimed === undefined || claimed < period, cron: period % AUDIT_EVERY === 7 ? AUDIT_CRON : CRON };\n',
     '  return { period, run: true, cron: period % AUDIT_EVERY === 7 ? AUDIT_CRON : CRON };\n', NODE),
    ("a Solo group's archive still needs two buckets", ARCHIVE,
     '        if held < h.copies().count() {\n', '        if held < 2 {\n', LOG),
]

if __name__ == '__main__':
    run(MUTANTS)
