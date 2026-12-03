// restorebed's front (`run.sh`): the one address the CLI and the driver reach an install at. `/call` and `/raw` go to
// site 0's driver (`driver.mjs`); everything else goes to the edge, as graft-front passes requests on.
export default {
  async fetch(req, env) {
    const path = new URL(req.url).pathname;
    if (path === "/call" || path === "/raw") return env.SITE.fetch(req);
    const r = await env.EDGE.fetch(req);
    return new Response(r.body, { status: r.status, headers: r.headers });
  },
};
