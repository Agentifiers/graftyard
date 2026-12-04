// The evaluation bundle's pump (`graftyard evaluation bundle`; `design/DESIGN.md`, "Deployment modes"; F250): workerd
// has no Cron Triggers and its queue binding is "implemented by the named service", so this Worker stands in for both
// on the one site.
//
// - **Queue.** The site's `PRSYNC` binding is `queue = "pump"`: workerd turns `send` into `POST /message` here, with
//   `X-Msg-Fmt` (`json`, `text` or `bytes`) and `X-Msg-Delay-Secs`. Each message is stored in the `Pump` object before
//   the 200, so a restart loses none, and delivered to the site's queue handler (`env.SITE.queue`, which needs the
//   `service_binding_extra_handlers` flag and `--experimental`) in batches of `BATCH`, at least once: one the handler
//   neither acks nor finishes is retried `RETRY_S` later, up to `RETRIES` times, as the hosted queue is configured
//   (`workers/site/deploy.mjs`).
// - **Cron.** The object's own alarm calls the site's scheduled handler (`env.SITE.scheduled`) once per `CRON_MS`
//   period. The period is claimed in storage before the call, so a second tick in the same period, after a restart or
//   an early alarm, runs no second pass; a crash between the claim and the call skips that one period. A site runs one
//   job per invocation, chosen by the trigger's expression (`workers/site/src/lib.rs`, `cron_job`; F295): every period
//   is the sweep's `CRON`, except every `AUDIT_EVERY`th, which is the fold audit's `AUDIT_CRON`.
//
// `GET /status` answers the stored backlog and the last period claimed, and arms the alarm when none is set: the
// bundle's `start.sh` calls it on the pump's loopback socket at every start, so the first tick needs no message.
//
// `Pump` is a plain class (`constructor(state, env)`), so `node --test` imports this module (`tests/pump.test.mjs`).

const BATCH = 10;
const RETRIES = 10;
const RETRY_S = 2;
const CRON_MS = 60_000;
const OBJECT = "pump";
const CRON = "*/15 * * * *";
const AUDIT_CRON = "7,22,37,52 * * * *";
const AUDIT_EVERY = 15;

function pump(env) {
  return env.PUMP.get(env.PUMP.idFromName(OBJECT));
}

// The queue binding's request, as a stored message, or an error string.
async function decode(request, now) {
  const url = new URL(request.url);
  if (request.method !== "POST" || url.pathname !== "/message") return { error: `${request.method} ${url.pathname}` };
  const fmt = request.headers.get("x-msg-fmt") ?? "v8";
  const raw = new Uint8Array(await request.arrayBuffer());
  let body;
  if (fmt === "json") body = JSON.parse(new TextDecoder().decode(raw));
  else if (fmt === "text") body = new TextDecoder().decode(raw);
  else if (fmt === "bytes") body = [...raw];
  else return { error: `message format ${fmt}: the pump takes json, text and bytes` };
  const delay = Number(request.headers.get("x-msg-delay-secs") ?? 0) || 0;
  return { msg: { id: crypto.randomUUID(), fmt, body, timestamp: now, attempts: 0, due: now + delay * 1000 } };
}

// What one delivery's answer leaves: the messages to drop, and those to keep with their next due time.
function settle(batch, answer, now) {
  const done = [];
  const again = [];
  const ok = answer?.outcome === "ok";
  const acked = new Set(answer?.explicitAcks ?? []);
  const retried = new Map((answer?.retryMessages ?? []).map((r) => [r.msgId, r.delaySeconds]));
  const all = ok && answer.retryBatch?.retry === true;
  for (const m of batch) {
    const retry = ok ? all || retried.has(m.id) : !acked.has(m.id) && !answer?.ackAll;
    if (!retry) {
      done.push(m);
      continue;
    }
    const n = { ...m, attempts: m.attempts + 1 };
    if (n.attempts > RETRIES) {
      done.push(m);
      continue;
    }
    const s = retried.get(m.id) ?? answer?.retryBatch?.delaySeconds ?? RETRY_S;
    again.push({ ...n, due: now + s * 1000 });
  }
  return { done, again };
}

// The period `now` falls in, and whether a tick that finds `claimed` stored runs the scheduled pass.
function due(claimed, now) {
  const period = Math.floor(now / CRON_MS);
  return { period, run: claimed === undefined || claimed < period, cron: period % AUDIT_EVERY === 7 ? AUDIT_CRON : CRON };
}

const key = (m) => `msg:${String(m.due).padStart(16, "0")}:${m.id}`;

// workerd takes only handlers and classes as a main module's exports, so the tests read the limits from the class.
export class Pump {
  static RETRIES = RETRIES;
  static CRON_MS = CRON_MS;
  static CRON = CRON;
  static AUDIT_CRON = AUDIT_CRON;

  constructor(state, env) {
    this.ctx = state;
    this.env = env;
  }

  async fetch(request) {
    const url = new URL(request.url);
    if (url.pathname === "/status") {
      if ((await this.ctx.storage.getAlarm()) === null) await this.ctx.storage.setAlarm(Date.now());
      const msgs = [...(await this.ctx.storage.list({ prefix: "msg:" })).values()];
      return Response.json({ backlog: msgs.length, claimed: (await this.ctx.storage.get("cron")) ?? null });
    }
    const msg = await request.json();
    await this.ctx.storage.put(key(msg), msg);
    const at = await this.ctx.storage.getAlarm();
    if (at === null || at > msg.due) await this.ctx.storage.setAlarm(msg.due);
    return Response.json(await this.metrics());
  }

  async metrics() {
    const msgs = [...(await this.ctx.storage.list({ prefix: "msg:" })).values()];
    const bytes = msgs.reduce((n, m) => n + JSON.stringify(m.body).length, 0);
    const oldest = msgs.reduce((t, m) => Math.min(t, m.timestamp), Infinity);
    return { metadata: { metrics: { backlogCount: msgs.length, backlogBytes: bytes, oldestMessageTimestamp: oldest === Infinity ? 0 : oldest } } };
  }

  async alarm() {
    const now = Date.now();
    const tick = due(await this.ctx.storage.get("cron"), now);
    if (tick.run) {
      await this.ctx.storage.put("cron", tick.period);
      try {
        await this.env.SITE.scheduled({ cron: tick.cron, scheduledTime: now });
      } catch (e) {
        console.error(`pump: scheduled pass failed: ${e}`);
      }
    }
    for (;;) {
      const ready = [...(await this.ctx.storage.list({ prefix: "msg:", limit: BATCH })).entries()]
        .filter(([, m]) => m.due <= Date.now());
      if (ready.length === 0) break;
      const batch = ready.map(([, m]) => m);
      let answer;
      try {
        answer = await this.env.SITE.queue(this.env.QUEUE_NAME ?? "prsync", batch.map((m) => ({
          id: m.id, timestamp: new Date(m.timestamp), body: m.body, attempts: m.attempts + 1,
        })));
      } catch (e) {
        console.error(`pump: queue delivery failed: ${e}`);
        answer = { outcome: "exception" };
      }
      const { done, again } = settle(batch, answer, Date.now());
      await this.ctx.storage.delete(ready.map(([k]) => k));
      for (const m of again) await this.ctx.storage.put(key(m), m);
      if (done.length === 0) break;
    }
    const next = [...(await this.ctx.storage.list({ prefix: "msg:", limit: 1 })).values()][0];
    const cronAt = (Math.floor(Date.now() / CRON_MS) + 1) * CRON_MS;
    await this.ctx.storage.setAlarm(Math.min(cronAt, next?.due ?? Infinity));
  }
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname === "/status") return pump(env).fetch(request);
    const d = await decode(request, Date.now());
    if (d.error) return new Response(d.error, { status: 400 });
    return pump(env).fetch("https://pump/send", { method: "POST", body: JSON.stringify(d.msg) });
  },
};
