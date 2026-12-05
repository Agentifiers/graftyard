// f321bed's site entry (`run.sh`): coldwrite's site entry (`tests/coldwrite/site.mjs`, here `cw-site.mjs`) plus one
// fault. `/refuse?chain=C&sites=0,1&n=N` makes the bootstrap members `C#1#f<s>` of those sites answer their next N
// `/join`s 409, as graft-m2b's `#f0` and `#f1` of `repo:17235970` did while the repository's `Names` shard was itself
// created on first use (OPEN-QUESTIONS F321); the body is `check_source`'s for a source it could not read. The count
// lives in the site isolate's memory, so a member object that is evicted and rebuilt still refuses.
import cw, * as classes from "./cw-site.mjs";

export const { Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

const REFUSE = new Map();

export class Member extends classes.Member {
  constructor(state, env) {
    super(state, env);
    this.f321Name = state.id.name ?? "?";
  }
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/__refuse") {
      REFUSE.set(this.f321Name, Number(url.searchParams.get("n") ?? 1));
      return new Response("armed");
    }
    const left = REFUSE.get(this.f321Name) ?? 0;
    if (url.pathname === "/join" && left > 0) {
      REFUSE.set(this.f321Name, left - 1);
      console.log(`f321refused ${Date.now()} ${this.f321Name}`);
      return Response.json({ refused: { source: "names shard has no group yet (f321bed)" } }, { status: 409 });
    }
    if (url.pathname === "/join") console.log(`f321join ${Date.now()} ${this.f321Name}`);
    return super.fetch(req);
  }
}

export default class extends cw {
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname !== "/refuse") return super.fetch(req);
    const chain = url.searchParams.get("chain");
    const n = url.searchParams.get("n") ?? "1";
    for (const s of (url.searchParams.get("sites") ?? "0,1").split(",").map(Number)) {
      await this.env[`MEMBER_${s}`].getByName(`${chain}#1#f${s}`).fetch(`https://member/__refuse?n=${n}`);
    }
    return new Response("armed");
  }
}
