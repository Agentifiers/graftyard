// migbed's front script (`run.sh`): wrangler dev serves the first config, so this one sends `/mk` to site 0's script
// and every other request to the edge, on the install's host (`mb.example`), as the API routes only there. The
// archive's 302 names that host; the driver follows it back through this front.
export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (url.pathname === "/mk") return env.SITE0.fetch(req);
    url.host = "mb.example";
    url.protocol = "https:";
    return env.EDGE.fetch(new Request(url, req));
  },
};
