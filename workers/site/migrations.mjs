// The site script's Durable Object migrations, per script (`deploy.mjs`). Wrangler applies only the steps after the
// script's applied tag, and applies every step again when that tag is not in the list, so the list each script gets
// must hold its own tag and put a class it lacks after that tag:
//
//   v1 Member, Registry; v2 GitShard; v3 HookSequencer (M4-WP1); v4 SearchShard, Inbox (M4-WP2); v5 LogRelay,
//   RunnerBroker (M4-WP3); v6 SshFront (M6-WP2), only on a script that turns SSH on before v7; v7 RateCounter
//   (M7-WP3); v8 SshFront, for a script that reached v7 without it and then turns SSH on.
//
// `tag` is the script's applied migration tag (undefined for a new script), `ssh` whether this deploy turns the SSH
// front on, and `hasSshFront` whether the script already defines the `SshFront` class (from its v6 or v8).
export function migrations(tag, ssh, hasSshFront) {
  const v8 = tag === "v8" || (ssh && tag === "v7" && !hasSshFront);
  return [
    { tag: "v1", new_sqlite_classes: ["Member", "Registry"] },
    { tag: "v2", new_sqlite_classes: ["GitShard"] },
    { tag: "v3", new_sqlite_classes: ["HookSequencer"] },
    { tag: "v4", new_sqlite_classes: ["SearchShard", "Inbox"] },
    { tag: "v5", new_sqlite_classes: ["LogRelay", "RunnerBroker"] },
    // A script at v6 keeps v6 in its list, whether or not this deploy turns SSH on, so its tag is found.
    ...((ssh && !v8) || tag === "v6" ? [{ tag: "v6", new_sqlite_classes: ["SshFront"] }] : []),
    { tag: "v7", new_sqlite_classes: ["RateCounter"] },
    ...(v8 ? [{ tag: "v8", new_sqlite_classes: ["SshFront"] }] : []),
  ];
}

// The steps wrangler sends for a script at `tag` (its `getMigrationsToUpload`), for the tests.
export function applied(tag, list) {
  if (!tag) return list.map((m) => m.tag);
  const i = list.findIndex((m) => m.tag === tag);
  if (i === -1) return list.map((m) => m.tag);
  return list.slice(i + 1).map((m) => m.tag);
}
