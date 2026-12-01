# F168 raws: what the warmed git shards did between their warm and the kill

Read 2026-12-01 by LM-3 from Workers Logs (the telemetry query API), at $0. Filters: `$workers.scriptName` and
`$workers.entrypoint` = `GitShard`, in 60 s windows of at most 2,000 events. One field per event: the time, the
Durable Object id (first 16 hex), the event type (`fetch` or `alarm`), the path, the `warm` query, the status, and
the first 160 characters of the message. The spare's 06:49Z window hit the 2,000 limit, so that minute is cut
short. No other window was, and the quiet windows below are not affected.

- `spare-gs.jsonl`: `graft-m6a-spare-wnam`, 2026-11-30 06:48 to 07:16Z (the `ReplaceMember`'s warms, then kill 1).
- `sitea-gs.jsonl`: `graft-m6a-site-a`, 2026-12-01 07:07 to 07:21Z (`RestorePlacement{0}`'s warms, then kill 3).

Both sites ran 70aa964b, before F168's fix (035c2ce3).

## What the raws show [measured]

- Spare: 75 objects. 836 of 838 `warm=start` `/catchup` asks answered 503 (warming) and 2 answered 200. The
  `WARMING_KEY` alarms ran until 06:50:44Z, the last invocation for every object, and then nothing ran at all: 0
  GitShard events from 06:51:00Z until the first `/teardown` at 07:13:53Z (75 of 75 answered 200 by 07:14:39Z).
  So the objects sat inactive for 23 minutes while `spare-0704.json` still counted 75 running containers.
- Site a: 75 objects. 881 `warm=start` asks answered 503 and 2 answered 200, from 07:10 to 07:11Z. For 74 objects
  the last invocation was an alarm between 07:11:29 and 07:12:19Z. The 75th, net 131072, took a prsync keep-warm
  (`warm=1`) at 07:16:17Z and an alarm at 07:16:47Z. Kill 3's first `/teardown` landed at 07:18:27Z, 6 m 08 s after the
  74th's last invocation, and 1 m 40 s after the 75th's.

## Reading [inference from code and the platform's documented semantics]

- The timeout counts from when the object goes inactive. The spare's objects were inactive 23 minutes and the
  containers still ran, so the timeout in force was not 10 minutes. On 70aa964b the last writer was the alarm's
  `WARMING_KEY` catch-up restart: its pieces call `ShardHost::up`, which set the constant 6 h `INACTIVITY`
  (70aa964b `crates/git/src/host.rs`, `up`). That alarm's `on_alarm` set nothing, because a shard with no
  `last_request` lapses `renewal`. This is the overwrite 035c2ce3 removes.
- The restore was killed before any 10-minute lapse could end. Its "failed again" is not a measurement: the raws
  are what a working lapse would also show at 07:18Z. It ran the same 70aa964b code, so it would have failed the same
  way [code read], but the hosted cell is still open.
- Nothing kept the objects active after their catch-ups ended. The 30 s `WARMING_KEY` alarm stopped once each
  catch-up finished. The spare took no prsync keep-warm. On site a, the keep-warm reached only the networks whose
  groups applied entries (131072 and 65536). On current main, those are the paths that could hold a marked shard
  past 10 minutes, and each one needs the group to keep catching up or applying entries.
