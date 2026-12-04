// capbed's front script (`run.sh`): wrangler dev serves the first config, so this one sends `/mk` to site 0's
// script and every other request to edge script `x-cb-edge` (default 0), unchanged. Git reaches an edge through a
// `/e<N>/` path prefix instead, since git sends no custom header: `/e2/capa/r.git/...` goes to edge 2 as `/capa/r.git/...`.
export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (url.pathname === "/mk") return env.SITE0.fetch(req);
    let n = req.headers.get("x-cb-edge") ?? "0";
    const m = url.pathname.match(/^\/e(\d+)(\/.*)$/);
    if (m) {
      n = m[1];
      url.pathname = m[2];
      req = new Request(url, req);
    }
    return env[`EDGE${n}`].fetch(req);
  },
};
