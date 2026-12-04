// LF-19 cell 6's webhook receiver (`tests/am3/hosted/lf19.sh c6`): the vendor App's `hook_attributes.url`. The
// manifest flow draws the webhook secret itself, so this keeps each delivery's event, delivery id, signature header
// and body, and the driver checks every signature with the secret the conversion answered. `GET /hooks/<app>` and
// `DELETE` need `Bearer <M0_TOKEN>`. Deployed as graft-agents-m4a-lf19sink and deleted by the row's teardown.
import { DurableObject } from "cloudflare:workers";

export class HookLog extends DurableObject {
  async fetch(req) {
    const sql = this.ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS d (seq INTEGER PRIMARY KEY AUTOINCREMENT, app TEXT, at INTEGER, event TEXT, delivery TEXT, sig TEXT, body TEXT)");
    const url = new URL(req.url);
    if (req.method === "POST") {
      const b = await req.json();
      sql.exec("INSERT INTO d (app, at, event, delivery, sig, body) VALUES (?, ?, ?, ?, ?, ?)", b.app, Date.now(), b.event, b.delivery, b.sig, b.body);
      return new Response("ok");
    }
    if (req.method === "DELETE") { sql.exec("DELETE FROM d"); return new Response("ok"); }
    return Response.json(sql.exec("SELECT seq, app, at, event, delivery, sig, body FROM d WHERE app = ? ORDER BY seq", url.searchParams.get("app") ?? "").toArray());
  }
}

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const hk = /^\/hooks\/([a-z0-9-]+)$/.exec(url.pathname);
    if (!hk) return new Response("not found", { status: 404 });
    const log = env.LOG.get(env.LOG.idFromName("hooks"));
    if (req.method === "POST") {
      await log.fetch(new Request("https://log/", { method: "POST", body: JSON.stringify({ app: hk[1], event: req.headers.get("x-github-event") ?? "",
        delivery: req.headers.get("x-github-delivery") ?? "", sig: req.headers.get("x-hub-signature-256") ?? "", body: await req.text() }) }));
      return new Response("ok");
    }
    if (req.headers.get("authorization") !== `Bearer ${env.M0_TOKEN}`) return new Response("unauthorized", { status: 401 });
    return log.fetch(new Request(`https://log/?app=${hk[1]}`, { method: req.method }));
  },
};
