// The SSH front's Durable Object and outbound handler (design/DESIGN.md, Shape, "SSH front"; build/BUILD-PLAN.md,
// M6-WP2), in JavaScript because the container's TCP port, its outbound intercepts, and `ctx.exports` have no
// worker-rs binding. `entry.mjs` exports them beside the Rust classes.
//
// - `SshFront`: one object per site (`ssh#<site>`), which the edge's `connect()` handler opens with `stub.connect`. It
//   starts its `sshfront` container (`graft-sshd`) with no Internet and two intercepts, `keys.graft` and `git.graft`,
//   both to `SshOutbound`, then pipes the socket to the container's port 22. It sends the client nothing until
//   `graft-sshd`'s banner arrives, so the edge can still try another site's front: a cold container's first
//   connection closes with no bytes (B0-24d, tests/m6/results/m6-wp2.md), and a connection is retried until the banner
//   comes or BANNER_WAIT_MS ends. A running container on another image than this version's `ssh` one is restarted at
//   the next session (`up`), and `status` answers the object's `GET /status`: running, both images, and the banner.
// - `SshOutbound`: `keys.graft/slots` answers both host-key slots from Secrets Store and the active one from the
//   `Release` view, through the script's own `SITE` binding (`src/lib.rs`, `ssh_active`), and `git.graft` forwards to the
//   edge over the `EDGE` service binding, whose `props` (`{"ssh": true}`) are what tells the edge the call is the
//   front's. The container never holds a secret or reaches the public zone.
//
// `o` is the object: `ctx.container`, `ctx.storage`, `ctx.exports`, and `sleep(ms)`.

// How long a session waits here for graft-sshd's banner, under the edge's 10 s per front (`FRONT_WAIT`,
// workers/edge/src/ssh.rs), so the object gives up and says why before the edge takes the next front (F170). A cold
// start is 2 to 6 s [measured, B0-24d and B0-24a, tests/m6/results/m6-wp2.md]. Giving up stops nothing: a container
// this session started keeps starting, and the next session finds it warm.
export const BANNER_WAIT_MS = 9_000;
export const RETRY_MS = 500; // [guess]
// How long `status` waits for a running front's banner [guess]: under graft-ops' 2 s `VIEW_CALL` (workers/ops/src/exec.rs),
// so a slow banner reads as `banner: null`, which the probe refuses by name, not as a call that did not answer.
export const STATUS_WAIT_MS = 1_500;
// The container's inactivity timeout: an hour without a session [guess], so a burst of sessions finds it warm. The
// timer starts when the object goes inactive, which is when its last session's `connect()` ends: the object keeps no
// promise past a session. A pending `monitor()` held it up to 15 minutes longer [doc: Durable Object Container API,
// `monitor`], which kept B0-24d's fronts up 1 h 15 min after their last session (tests/m6/results/m6-wp2.md).
export const IDLE_MS = 3_600_000;
// A planned stop's drain (graft-sshd's `drainFor`, containers/ssh/server/main.go): after its SIGTERM graft-sshd takes
// no new connection and ends when its last one does, at most this long. A `stop` kill destroys a container still
// running DRAIN_SLACK_MS past it.
export const DRAIN_MS = 60_000;
export const DRAIN_SLACK_MS = 5_000;
export const INSTANCE = "basic";

// Starts the container if it is not running, with its intercepts registered first, as the platform asks. A container
// that stopped (a crash, the inactivity timeout, a rollout) is started again by the next session, which waits for the
// banner (`open`, a cold start of 2 to 6 s in B0-24d): the object needs no alarm and no `monitor()`, whose pending
// promise would hold it past the session.
//
// A new version restarts no running container, so a running one whose image (`storage` key `image`, written at each
// start) is not this version's `ssh` image, or that an object from before this key started, is destroyed and started
// on this version's image, as `GitShard` does (`src/shard.rs`, `restart_on_image`). graft-m3f's sites a and b kept a
// graft-sshd that read the host-key slot once at start (m3fs1). A new version already resets the object, which ends
// its in-flight sessions, so restarting at the first session on the new version costs no extra session [inference].
// A start that throws while the old container is still stopping is retried by `open`.
export async function up(o) {
  const c = o.ctx.container;
  const image = c.images?.ssh;
  if (c.running) {
    const ran = await o.ctx.storage.get("image");
    if (ran === image) return;
    console.log(`SshFront: image ${ran ?? "unrecorded"} -> ${image}: restarting`);
    await c.destroy("sshfront: this version names another image");
  }
  await c.interceptOutboundHttp("keys.graft", o.ctx.exports.SshOutbound({ props: { host: "keys" } }));
  await c.interceptOutboundHttp("git.graft", o.ctx.exports.SshOutbound({ props: { host: "git" } }));
  if (!image) throw new Error('no image "ssh" in this version\'s image map');
  c.start({ image, instance: INSTANCE, enableInternet: false });
  o.draining = null;
  o.bannered = false;
  await o.ctx.storage.put("image", image);
  await c.setInactivityTimeout?.(IDLE_MS);
}

// One connection to graft-sshd that has sent its banner: the socket and the first bytes it sent. A container that
// already sent a banner and now closes a connection with none is draining, after a SIGTERM from the platform (a planned
// stop) or a `stop` kill: `open` throws `Draining` at once rather than retrying it, since it takes no new connection
// until it exits.
export class Draining extends Error {}
export async function open(o, deadline = Date.now() + BANNER_WAIT_MS) {
  let last;
  for (;;) {
    if (o.draining != null && o.ctx.container.running) throw new Draining("the front is draining");
    try {
      await up(o);
      const s = o.ctx.container.getTcpPort(22).connect("10.0.0.1:22");
      await s.opened;
      const r = s.readable.getReader();
      const { value, done } = await r.read();
      r.releaseLock();
      if (!done && value?.byteLength) {
        o.bannered = true;
        return { socket: s, first: value };
      }
      last = new Error("graft-sshd closed before its banner");
      s.close?.();
    } catch (e) {
      last = e;
    }
    if (o.bannered && o.ctx.container.running) {
      o.draining = Date.now();
      throw new Draining(`the front stopped taking connections: ${last?.message ?? last}`);
    }
    if (Date.now() >= deadline) throw new Error(`no SSH banner by the deadline: ${last?.message ?? last}`);
    await o.sleep(RETRY_MS);
  }
}

// `dest`'s writable, wrapped so `m` counts each chunk twice without copying it: `in` when the pipe has read it from its
// source, `out` when `dest` accepted it. Each side keeps its bytes and the session time of its last byte.
function metered(dest, m, t0) {
  const w = dest.getWriter();
  return new WritableStream({
    async write(chunk) {
      m.in.bytes += chunk.byteLength;
      m.in.lastMs = Date.now() - t0;
      await w.write(chunk);
      m.out.bytes += chunk.byteLength;
      m.out.lastMs = Date.now() - t0;
    },
    close: () => w.close(),
    abort: (r) => w.abort(r),
  });
}

const side = () => ({ bytes: 0, lastMs: null });
const ended = (r) => (r.status === "fulfilled" ? "closed" : String(r.reason?.message ?? r.reason).slice(0, 120));

// The object's `connect(socket)`: the banner first, then both directions until either side closes. `o.inFlight` counts
// the sessions between their banner and their end, the ones a kill ends: a session still waiting for its banner
// retries and starts the container again (`open`). While the front drains, a new session is closed at once with no
// byte sent, so the edge's `connect()` tries the next site's front (workers/edge/src/ssh.rs, `order`).
//
// At its end the session logs one `ssh-hops` line (F175): on each hop the object sees, the edge's socket and the
// container's port, the bytes and the last byte's time (ms from the banner) in each direction, and how each direction
// ended. B0-24a's stalls (#7266, #11072, #11275, #11276, #17187) stopped carrying the client's git data while
// graft-sshd's keepalives were still answered; `edgeIn` above `portOut` puts the stop between the object and the
// container, equal counts before it. Logged once at the end, never per chunk: a stalled session's `connect()` ends
// ok, and Workers Logs keeps lines only from invocations that do.
export async function connect(o, socket, wait = BANNER_WAIT_MS) {
  let front;
  try {
    front = await open(o, Date.now() + wait);
  } catch (e) {
    console.error(`SshFront: ${e.message}`);
    socket.close?.();
    return;
  }
  o.inFlight = (o.inFlight ?? 0) + 1;
  const t0 = Date.now();
  // `up`: the edge's socket to the container's port; `down`: back. The banner `open` read counts as down's first chunk.
  const up = { in: side(), out: side() };
  const down = { in: { bytes: front.first.byteLength, lastMs: 0 }, out: side() };
  let ends = [];
  try {
    const w = socket.writable.getWriter();
    await w.write(front.first);
    down.out = { bytes: front.first.byteLength, lastMs: Date.now() - t0 };
    w.releaseLock();
    ends = await Promise.allSettled([
      socket.readable.pipeTo(metered(front.socket.writable, up, t0)),
      front.socket.readable.pipeTo(metered(socket.writable, down, t0)),
    ]);
  } finally {
    o.inFlight--;
    console.log(JSON.stringify({
      kind: "ssh-hops", ms: Date.now() - t0,
      edgeIn: up.in, portOut: up.out, portIn: down.in, edgeOut: down.out,
      upEnd: ends[0] ? ended(ends[0]) : null, downEnd: ends[1] ? ended(ends[1]) : null,
    }));
  }
}

// `POST /kill` on the object, test installs only (B0-24a, tests/m6/results/m6-wp2.md). `mode` `destroy` (the default):
// `destroy()` on a running front, the clean kill B0-24a used, which ends every session in flight on it (a SIGKILL).
// `mode` `stop`: a planned stop, as the platform makes one: SIGTERM, so graft-sshd drains, the object takes no new
// session meanwhile, and a container still running DRAIN_MS + DRAIN_SLACK_MS later is destroyed. It answers
// `{at, running, open, mode}`: the time of the kill, whether the front was running, the sessions in flight then, and
// the mode. A stopped front is not touched. Only a version whose `SSH_KILL` variable is `1` answers, which
// `workers/site/deploy.mjs` sets only with `--test-faults`; any other answers 404, as a route it does not have.
export async function kill(o, mode = "destroy") {
  if (o.env?.SSH_KILL !== "1") return new Response("Not Found", { status: 404 });
  if (mode !== "destroy" && mode !== "stop") return new Response(`no kill mode ${mode}`, { status: 400 });
  const c = o.ctx.container;
  const out = { at: Date.now(), running: !!c.running, open: o.inFlight ?? 0, mode };
  if (out.running && mode === "destroy") await c.destroy("b024a kill");
  if (out.running && mode === "stop") {
    const at = (o.draining = out.at);
    c.signal(15);
    o.sleep(DRAIN_MS + DRAIN_SLACK_MS).then(async () => {
      if (o.draining === at && c.running) await c.destroy("b024a stop: past the drain");
    });
  }
  return Response.json(out);
}

// `GET /status` on the object, which this site's Registry serves at `/ssh_front` and graft-ops' `SshHostKeys` probe
// reads (`workers/ops/src/lib.rs`, `ssh_fronts_ready`): whether the container runs, the image this object last started
// and this version's, the banner graft-sshd sends on one connection, whose version names its generation, and `open`,
// the sessions in flight (`connect`). It never starts the container: a stopped one starts on this version's image at
// its next session.
export async function status(o) {
  const c = o.ctx.container;
  const out = { running: !!c.running, image: (await o.ctx.storage.get("image")) ?? null, version_image: c.images?.ssh ?? null, banner: null,
    open: o.inFlight ?? 0, draining: o.draining != null && !!c.running };
  if (!out.running) return out;
  let timer;
  let s;
  try {
    s = c.getTcpPort(22).connect("10.0.0.1:22");
    const read = (async () => {
      await s.opened;
      const r = s.readable.getReader();
      const { value } = await r.read();
      r.releaseLock();
      return value;
    })();
    read.catch(() => {}); // a read the close below ends after the deadline won is not an unhandled rejection
    const late = new Promise((r) => (timer = setTimeout(r, STATUS_WAIT_MS)));
    const value = await Promise.race([read, late]);
    if (value?.byteLength) out.banner = new TextDecoder().decode(value).split("\n")[0].replace(/\r$/, "");
  } catch {
    // No banner: the container is starting or stopping.
  } finally {
    clearTimeout(timer);
    s?.close?.();
  }
  return out;
}

// `SshOutbound`'s fetch: `props.host` is the intercept it serves. `ctx` keeps an upload-pack answer's log line alive
// past the response (`answerLogged`).
export async function outbound(props, env, request, ctx) {
  const url = new URL(request.url);
  if (props?.host === "keys") {
    if (url.pathname !== "/slots" || request.method !== "GET") return new Response("Not Found", { status: 404 });
    // The active slot is the `Release` view's (`/_graftyard/ssh/active` on this script's own fetch handler), so a
    // committed `Rotate { SshHostKeys }` switch is served with no new version. Without it, 503: graft-sshd retries.
    if (!env.SITE) return new Response("this site has no SITE binding", { status: 503 });
    const a = await env.SITE.fetch("https://site/_graftyard/ssh/active");
    if (a.status !== 200) return new Response(`the active host-key slot did not answer (HTTP ${a.status})`, { status: 503 });
    const { active } = await a.json();
    if (active !== "A" && active !== "B") return new Response(`no host-key slot ${active}`, { status: 503 });
    const slot = async (b) => (b ? await b.get() : "");
    const slots = { A: await slot(env.SSH_HOST_KEY_A), B: await slot(env.SSH_HOST_KEY_B) };
    return Response.json({ active, slots });
  }
  if (props?.host === "git") {
    if (!env.EDGE) return new Response("this site has no EDGE binding", { status: 503 });
    const r = await env.EDGE.fetch(new Request(`https://git.graft${url.pathname}${url.search}`, request), { redirect: "manual" });
    return url.pathname.endsWith("/git-upload-pack") && r.body ? await answerLogged(r, url.pathname, ctx) : r;
  }
  return new Response("Forbidden", { status: 403 });
}

// F182 (`decisions/OPEN-QUESTIONS.md`): an upload-pack answer as the edge gave it to this front, with its length,
// SHA-256 and first chunk sizes logged once it ends, is cancelled or fails: `{"answer":"outbound","path","status",
// "bytes","sha256","chunks","sent","ms","end"}`. The shard's container logs the same for what it sent and graft-sshd
// for what it relayed, so a changed answer names its hop.
//
// The answer crosses the intercept into graft-sshd as one body when it is at most ANSWER_WHOLE (`sent: "whole"`):
// B0-24a's #3781 left this function in nine chunks with the shard's digest and reached graft-sshd with its last chunk
// ahead of four others [measured, row f182], and an answer sent as one piece has no chunks to reorder. A longer answer
// sends those first bytes as one chunk and streams the rest as graft-sshd asks for it, with no read-ahead
// (`sent: "stream"`), so a slow reader holds at most ANSWER_WHOLE of it in this isolate; a reorder inside a pack still
// fails git's own checks (object hashes and the trailer), as #13533 and #4830 did, rather than serve wrong refs.
// Refusing a long answer instead would refuse the same clone on every retry.
const ANSWER_CHUNKS = 16;
// The most of one answer read before it is sent [guess]: row f182's 9,370 answers were 4,165 bytes at p50 and 17,635
// at most [measured], and 16 MiB leaves an isolate room for several at once. `graftyard_git::outbound::ANSWER_WHOLE`
// is the task box's same bound.
export const ANSWER_WHOLE = 16 << 20;
export async function answerLogged(r, path, ctx, whole = ANSWER_WHOLE) {
  const t0 = Date.now();
  const src = r.body.getReader();
  const digest = new crypto.DigestStream("SHA-256");
  const w = digest.getWriter();
  const chunks = [];
  let bytes = 0;
  let sent = "whole";
  let logged = false;
  const finish = (end) => {
    if (logged) return;
    logged = true;
    const done = (async () => {
      await w.close();
      const sha256 = [...new Uint8Array(await digest.digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
      console.log(JSON.stringify({ answer: "outbound", path, status: r.status, bytes, sha256, chunks, sent, ms: Date.now() - t0, end }));
    })();
    ctx?.waitUntil?.(done);
    return done;
  };
  // The head: whole chunks until the answer ends or passes ANSWER_WHOLE.
  const head = [];
  let headBytes = 0;
  let ended = false;
  while (headBytes <= whole) {
    let got;
    try {
      got = await src.read();
    } catch (e) {
      const why = String(e?.message ?? e).slice(0, 120);
      finish(why);
      return new Response(`the edge's answer failed: ${why}`, { status: 502 });
    }
    if (got.done) {
      ended = true;
      break;
    }
    bytes += got.value.byteLength;
    if (chunks.length < ANSWER_CHUNKS) chunks.push(got.value.byteLength);
    w.write(got.value.slice());
    head.push(got.value);
    headBytes += got.value.byteLength;
  }
  const one = new Uint8Array(headBytes);
  let at = 0;
  for (const h of head) {
    one.set(h, at);
    at += h.byteLength;
  }
  if (ended) {
    finish("ok");
    return new Response(one, r);
  }
  sent = "stream";
  let first = true;
  const body = new ReadableStream({
    async pull(c) {
      if (first) {
        first = false;
        c.enqueue(one);
        return;
      }
      let got;
      try {
        got = await src.read();
      } catch (e) {
        finish(String(e?.message ?? e).slice(0, 120));
        c.error(e);
        return;
      }
      if (got.done) {
        c.close();
        finish("ok");
        return;
      }
      bytes += got.value.byteLength;
      if (chunks.length < ANSWER_CHUNKS) chunks.push(got.value.byteLength);
      w.write(got.value.slice());
      c.enqueue(got.value);
    },
    cancel(reason) {
      finish("cancelled");
      return src.cancel(reason);
    },
  }, { highWaterMark: 0 });
  return new Response(body, r);
}
