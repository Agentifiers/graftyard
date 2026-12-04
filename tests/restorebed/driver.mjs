// restorebed's site entry (`run.sh`): the site script's own build (`workers/site`, test-faults) with three driver routes
// in front. `POST /call {site, name, path, body}` is one call to a member on that site's `Member` binding, answered as
// `{status, body}`; `GET /raw?site=&name=&path=` is one GET whose binary answer comes back as hex (a `/log_rows`
// page); `GET /bucket?site=&prefix=` lists site `site`'s bucket under `prefix`, each object's key, size, SHA-256 and
// custom metadata, as R2 holds them. Every other request goes to the site script unchanged, and the members' answers
// are the product's.
import site, * as classes from "./out/index.js";

export const { Registry, GitShard, HookSequencer, Inbox, LogRelay, RunnerBroker, SearchShard } = classes;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Local workerd's sites are under a millisecond apart, so `Placement::new` refuses every pair under MIN_PAIR_RTT. A
// `/ping`, which a member's round-trip measure times, waits PING_MS first, as a region's round trip would.
export class Member extends classes.Member {
  async fetch(req) {
    if (new URL(req.url).pathname === "/ping") await sleep(Number(this.env?.PING_MS ?? 40));
    return super.fetch(req);
  }
}

export default class extends site {
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/raw") {
      const q = (k) => url.searchParams.get(k);
      const r = await this.env[`MEMBER_${q("site")}`].getByName(q("name")).fetch(`https://member${q("path")}`);
      const b = new Uint8Array(await r.arrayBuffer());
      return Response.json({ status: r.status, hex: [...b].map((x) => x.toString(16).padStart(2, "0")).join("") });
    }
    if (url.pathname === "/bucket") {
      const b = this.env[`BUCKET_${url.searchParams.get("site")}`];
      const l = await b.list({ prefix: url.searchParams.get("prefix") ?? "" });
      const out = [];
      for (const o of l.objects) {
        const h = await b.head(o.key);
        const sum = h.checksums.sha256 ? [...new Uint8Array(h.checksums.sha256)].map((x) => x.toString(16).padStart(2, "0")).join("") : null;
        out.push({ key: o.key, size: h.size, sha256: sum, meta: h.customMetadata ?? {} });
      }
      return Response.json(out);
    }
    if (url.pathname !== "/call") return super.fetch(req);
    const { site: s, name, path, body } = await req.json();
    const r = await this.env[`MEMBER_${s}`].getByName(name).fetch(`https://member${path}`,
      body === undefined || body === null ? {} : { method: "POST", body: JSON.stringify(body) });
    const t = await r.text();
    let v = t;
    try { v = JSON.parse(t); } catch {}
    return Response.json({ status: r.status, body: v });
  }
}
