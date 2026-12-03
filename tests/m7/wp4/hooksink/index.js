// BF-62's hook receiver on graft-m7w4 (`tests/m7/results/m7-wp4-bf62.md`), from tests/m4/wp1/hooksink: every
// delivery to /h/<hook> is recorded with its event, action, issue number and comment id, in arrival order (the insert
// finishes before the 200, so a sequencer that waits for each answer sees its order kept). GET /dump lists them.
export class Log {
  constructor(state) {
    this.sql = state.storage.sql;
    this.sql.exec("CREATE TABLE IF NOT EXISTS a (seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER, guid TEXT, event TEXT, action TEXT, n INTEGER, comment INTEGER)");
  }
  async fetch(req) {
    const u = new URL(req.url);
    if (u.pathname === "/add") {
      const r = await req.json();
      this.sql.exec("INSERT INTO a (at, guid, event, action, n, comment) VALUES (?,?,?,?,?,?)", r.at, r.guid, r.event, r.action, r.n, r.comment);
      return new Response("ok");
    }
    if (u.pathname === "/dump") return Response.json([...this.sql.exec("SELECT * FROM a ORDER BY seq")]);
    return new Response("?", { status: 404 });
  }
}
export default {
  async fetch(req, env) {
    const u = new URL(req.url);
    const log = env.LOG.get(env.LOG.idFromName("log"));
    if (u.pathname === "/dump") return log.fetch(req);
    if (!/^\/h\/\d+$/.test(u.pathname)) return new Response("?", { status: 404 });
    let b = {};
    try { b = JSON.parse(await req.text()); } catch {}
    const row = { at: Date.now(), guid: req.headers.get("x-github-delivery"), event: req.headers.get("x-github-event"),
      action: b.action ?? null, n: b.issue?.number ?? b.pull_request?.number ?? null, comment: b.comment?.id ?? null };
    await log.fetch("https://l/add", { method: "POST", body: JSON.stringify(row) });
    return new Response("ok");
  },
};
