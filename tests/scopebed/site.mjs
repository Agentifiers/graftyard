// scopebed's site entry (`run.sh`): coldwrite's site entry, with each site's `GitShard` in front of one local
// `shard-server` (`SHARD_ORIGIN`), in place of the Containers runtime local workerd does not run. `/validate` and
// `/info-refs` go to it with the repository's network, after `/init` makes its disk; every other shard route answers 200
// with nothing, as an idle shard would. So a push's validate is the container's own: the pack indexed, and each
// update's changed paths reported as the edge asks for them.
import site, * as classes from "./cw-site.mjs";

export const { Member, Registry, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

export class GitShard {
  constructor(state, env) {
    this.origin = env.SHARD_ORIGIN;
  }
  async fetch(req) {
    const url = new URL(req.url);
    const net = url.searchParams.get("net") ?? url.searchParams.get("repo");
    if (url.pathname !== "/validate") return new Response("{}", { status: 200 });
    await fetch(`${this.origin}/init?net=${net}`, { method: "POST" });
    const q = new URLSearchParams(url.search);
    q.set("net", net);
    for (const k of ["repo", "record"]) q.delete(k);
    const r = await fetch(`${this.origin}/validate?${q}`, { method: "POST", body: await req.arrayBuffer() });
    if (r.status !== 200) return new Response(await r.text(), { status: r.status });
    // The container's answer as the site's shard object turns it into the edge's (`graftyard_git::host`): the index
    // with its checksum as `Digest`'s 32 bytes, alone, or beside the detail the edge asked for.
    const v = await r.json();
    const ix = v.checksum ? { checksum: v.checksum.match(/../g).map((h) => parseInt(h, 16)), bytes: v.bytes, objects: v.objects,
      trailer: v.trailer } : null;
    return Response.json(q.get("detailn") ? { index: ix, detail: v.detail ?? [] } : ix);
  }
}

export default site;
