// LM-4's hosted rerun of L0-05 and L0-06 (AM4-WP1, `tests/am4/results/am4-wp1.md`): the product's predictor container
// (containers/git, `POST /predict`) on k `standard-4` shards, one `PredictShard` object each, on one site (location
// hint). Its own script `graft-m4p-predict` and bucket `graft-m4p-net`, so the row's spend is the `graft-m4p` prefix.
//
// The runner (`tests/am4/predictbed`, PREDICTBED_REMOTE) sends each job to `/s/<k>/predict`, which this script passes
// to shard k's container unchanged, and samples `/s/<k>/procs` for the predictor `merge-tree`s running there. `/load`
// starts a shard and loads the replay network from the bucket: `/init`, the shallow boundary, then the pack through the
// product's own `/ingest`. The bucket is filled through `/mpu/*` and `/put`. Every route takes the harness bearer token.

import { DurableObject } from "cloudflare:workers";

export class PredictShard extends DurableObject {
  // The inactivity timeout belongs to the object instance that set it: an instance that restarts while its container
  // runs starts without one, and the runtime then stops the container soon after the object goes idle (F168,
  // `crates/git/src/host.rs`, `set_inactivity`). The first try of this row lost all 7 loaded containers that way,
  // within 5 minutes of loading. So every instance sets it on construction, as the product's shard object does.
  constructor(ctx, env) {
    super(ctx, env);
    ctx.blockConcurrencyWhile(async () => {
      if (ctx.container?.running) await ctx.container.setInactivityTimeout(30 * 60_000);
    });
  }

  get c() { return this.ctx.container; }

  async up() {
    if (!this.c.running) {
      this.c.start({ image: this.c.images.git, instance: "standard-4", enableInternet: false });
    }
    await this.c.setInactivityTimeout(30 * 60_000);
    const port = this.c.getTcpPort(8080);
    for (let i = 0; i < 300; i++) {
      try { if ((await port.fetch("http://container/health")).ok) return; } catch { /* starting */ }
      await new Promise((r) => setTimeout(r, 200));
    }
    throw new Error("container did not answer within 60 s");
  }

  async sh(cmd) {
    const p = await this.c.exec(["sh", "-c", cmd]);
    const o = await p.output();
    return new TextDecoder().decode(o.stdout) + new TextDecoder().decode(o.stderr ?? new ArrayBuffer(0));
  }

  async load(net) {
    const t0 = Date.now();
    await this.up();
    const port = this.c.getTcpPort(8080);
    const init = await (await port.fetch("http://container/init?net=1", { method: "POST" })).text();
    const shallow = await this.env.NET.get(`net/${net}/shallow`);
    if (!shallow) throw new Error("missing shallow");
    const lines = (await shallow.text()).trim();
    if (!/^[0-9a-f\n]+$/.test(lines)) throw new Error("bad shallow");
    await this.sh(`printf '%s\\n' '${lines.replaceAll("\n", "' '")}' > /data/1.git/shallow`);
    const env = await this.sh("nproc; cat /sys/fs/cgroup/cpu.max; tr '\\0' '\\n' < /proc/1/environ | grep -E '^CLOUDFLARE_(REGION|LOCATION)='");
    const pack = await this.env.NET.get(`net/${net}/pack.pack`);
    const sum = (await this.env.NET.get(`net/${net}/sha256`))?.text();
    if (!pack || !sum) throw new Error("missing pack or sha256");
    const r = await port.fetch(`http://container/ingest?net=1&sha256=${(await sum).trim()}`,
      { method: "POST", body: pack.body, headers: { "content-length": String(pack.size) } });
    const ingest = await r.text();
    if (!r.ok) throw new Error(`ingest: ${r.status} ${ingest}`);
    await this.ctx.storage.put("loaded", true);
    await this.ctx.storage.setAlarm(Date.now() + 60_000);
    return { init, env, ingest: JSON.parse(ingest), ms: Date.now() - t0 };
  }

  /** Once a minute while loaded: the timeout again, from whichever instance is live, so the container stays up. */
  async alarm() {
    if (!(await this.ctx.storage.get("loaded"))) return;
    if (this.c.running) await this.c.setInactivityTimeout(30 * 60_000);
    await this.ctx.storage.setAlarm(Date.now() + 60_000);
  }

  /** A stopped container lost the network with its disk: 503, never a fresh empty one. */
  async predict(body) {
    if (!this.c.running) return Response.json({ error: "container not running" }, { status: 503 });
    const r = await this.c.getTcpPort(8080).fetch("http://container/predict?net=1", { method: "POST", body });
    return new Response(r.body, { status: r.status, headers: { "content-type": "application/json" } });
  }

  /** The predictor `merge-tree`s (`-z`) running now, and the container's cgroup CPU. */
  async procs() {
    if (!this.c.running) return { running: false, n: 0 };
    const { procs } = await (await this.c.getTcpPort(8080).fetch("http://container/procs")).json();
    return { n: procs.filter((p) => p.cmd.includes("merge-tree") && p.cmd.includes(" -z")).length };
  }

  async cpu() {
    if (!this.c.running) return { running: false };
    return { stat: await this.sh("cat /sys/fs/cgroup/cpu.stat | head -1") };
  }

  async stop() {
    await this.ctx.storage.delete("loaded");
    await this.ctx.storage.deleteAlarm();
    if (this.c.running) await this.c.destroy();
  }
}

const json = (v, status = 200) => Response.json(v, { status });

export default {
  async fetch(req, env) {
    if (req.headers.get("authorization") !== `Bearer ${env.M4P_TOKEN}`) return new Response("unauthorized", { status: 401 });
    const url = new URL(req.url), q = url.searchParams;
    try {
      if (url.pathname === "/mpu/start") return json({ uploadId: (await env.NET.createMultipartUpload(q.get("key"))).uploadId });
      if (url.pathname === "/mpu/part") {
        const u = env.NET.resumeMultipartUpload(q.get("key"), q.get("uploadId"));
        return json(await u.uploadPart(Number(q.get("n")), req.body));
      }
      if (url.pathname === "/mpu/done") {
        const u = env.NET.resumeMultipartUpload(q.get("key"), q.get("uploadId"));
        const o = await u.complete(await req.json());
        return json({ key: o.key, size: o.size });
      }
      if (url.pathname === "/put") { const o = await env.NET.put(q.get("key"), req.body); return json({ size: o?.size }); }
      if (url.pathname === "/list") return json((await env.NET.list()).objects.map((o) => o.key));
      if (url.pathname === "/del") { await env.NET.delete(q.get("key")); return json({ ok: true }); }
      const m = url.pathname.match(/^\/s\/(\d+)\/(load|predict|procs|cpu|stop)$/);
      if (!m) return json({ error: "not found" }, 404);
      const stub = env.SHARD.get(env.SHARD.idFromName(`s${m[1]}`), { locationHint: q.get("hint") ?? "weur" });
      switch (m[2]) {
        case "load": return json(await stub.load(q.get("net") ?? "linux"));
        case "predict": return await stub.predict(await req.text());
        case "procs": return json(await stub.procs());
        case "cpu": return json(await stub.cpu());
        case "stop": await stub.stop(); return json({ ok: true });
      }
    } catch (e) {
      return json({ error: String(e) }, 500);
    }
  },
};
