// The managed row's counter access (`tests/m7/results/m7-wp3-managed-row-plan.md`), hosted as `graft-cell-ratebed` and
// in the rehearsal (`bed.sh`): `RATE` binds the cell's first site's `RateCounter` class, and `/rate/<op>?key=<name>`
// with `x-ratebed-token` equal to the `RATEBED_TOKEN` secret is that counter's own `/<op>` (`/flush`, `/hold`,
// `/release`, `/push_state`), as managedbed's front reaches it. The driver brings a key to one below its limit this
// way, as another isolate's flush would, so each check costs two requests, not hundreds. Without the token, 404.
export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (!env.RATEBED_TOKEN || req.headers.get("x-ratebed-token") !== env.RATEBED_TOKEN || !url.pathname.startsWith("/rate/")) {
      return new Response("Not Found\n", { status: 404 });
    }
    const op = url.pathname.slice("/rate/".length);
    if (!["flush", "hold", "release", "push_state"].includes(op)) return new Response("Not Found\n", { status: 404 });
    const stub = env.RATE.get(env.RATE.idFromName(url.searchParams.get("key") ?? ""));
    return stub.fetch(`https://rate/${op}`, { method: req.method, body: req.method === "GET" ? undefined : await req.text() });
  },
};
