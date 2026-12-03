// ringbed's entry (`run.sh`): the site script's own build (`workers/site`, test-faults) with one driver route in front.
// `/own/<path>?chain=<chain>` sends `<path>` to this site's own member of `chain` (`<chain>#1#f<SITE_ID>`) over its own
// binding, with the request's method and body: the bed's way to join, campaign, commit and read each member. Each
// account's script binds only its own classes, so every member-to-member call goes over the ring. Everything else,
// the ring route included, goes to the site script unchanged.
import site, * as classes from "./out/index.js";

export const { Member, Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

export default class extends site {
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname.startsWith("/own/")) {
      const me = this.env.SITE_ID;
      const chain = url.searchParams.get("chain");
      const stub = this.env[`MEMBER_${me}`].getByName(`${chain}#1#f${me}`);
      const init = req.method === "GET" ? {} : { method: req.method, body: await req.text() };
      const r = await stub.fetch(`https://member/${url.pathname.slice(5)}`, init);
      return new Response(await r.text(), { status: r.status });
    }
    return super.fetch(req);
  }
}
