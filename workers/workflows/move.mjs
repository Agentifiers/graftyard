// M6-WP1's Workflows glue (design/DESIGN.md, "Install operations", Site loss; build/BUILD-PLAN.md, M6-WP1): the
// coordinator one `ReplaceMember` or `RestorePlacement` intent starts, the group instance it starts for each group, and
// the expiry instance each group starts for the member it removed. Plain JS, because workers-rs 0.8.7 has no Workflows
// bindings. Every call is a Durable Object binding to a site script's `Registry` or `Member` class (bound with
// `script_name` at install, spares included), so nothing here calls the Cloudflare API and no site script gets a new
// version. `entry.mjs` wraps these in `WorkflowEntrypoint`s; `tests/move.test.mjs` drives them with a fake `step` and
// fake bindings.
//
// The coordinator, from `graft-ops`' `MoveSpec` `{from, to, dead, home}`:
// 1. refills the spare's bucket from the surviving buckets, single-copy packs first (`/refill` on a surviving site's
//    registry object `refill`, `graftyard_git::refill_run`), a ReplaceMember only, since a restore's buckets are live;
// 2. lists every row of every registry shard on each surviving voter site (`/all_rows`), and keeps one per chain at
//    its highest generation (`graftyard_types::replace_candidates`): a row keeps the record its member joined under,
//    so a filter on rows naming `from` misses a group that moved there later;
// 3. starts one group instance per chain, in batches of 100, under ids derived from the intent and the chain, so a
//    coordinator step that ran twice starts nothing twice;
// 4. fills the rest of the spare's bucket;
// 5. waits until every group instance is complete, and errors if any errored, which `graft-ops` pages on. A group that
//    ends unmoved (below) is complete: the coordinator finishes with it listed in its output's `unmoved`, so the
//    `ReplaceMember` reaches `IntentDone` and `RestorePlacement` can bring the lost site back (`move-unmoved`).
//
// A group instance asks the chain's leader `/move` with `{"replace": {lost, spare}, started, dead}` until it answers
// `Done` (`graftyard_identity::group_move::replace_plan`): a chain whose committed config holds no voter on `from` is
// Done at once. A `notLeader` answer names the leader to ask next; a member that does not answer is passed over for
// the next voter its last config names. A group that no leader answered in ASKS_MAX asks (no live joined voter quorum
// without `from`) ends unmoved: it writes one `PAGE graft-workflows` line naming the chain and why, and returns
// `{chain, unmoved}`. One a leader did answer, and every other failure, still errors. A group that never formed ends
// unmoved sooner, after NEVER_FORMED_ASKS, the same way (`neverFormed`, `decisions/DECISIONS.md`, "`never-formed`").
//
// A `LeaveEvaluation` step (M7-WP5; `design/DESIGN.md`, Shape, `Intent::LeaveEvaluation`) runs the same coordinator with
// `{leave: {chain, from, to}}` under the instance `<intent>-<step>`. It reads only the evaluation site `from`'s
// registry, and keeps the rows written under a `Solo` record there (`sites` is `[from]`). With `chain` set (`Release`,
// `Ids`, `Names`, `Tokens`) it moves that family's groups to the record `to`; with `chain` null it moves the owners:
// it writes `to` (the intent's `default`) over each owner record still `Solo`, one owner at a time, with `Names`'
// `MovePlacement`, moves every other group, and then commits each owner's `FinishMove`. A registry row names no
// repository's owner, so the owners are those of the `authz:` rows, and every non-system group goes in one pass between
// the records and their `FinishMove`s. Its group instances ask `/move` with `{"to": record}` instead of `replace`, and
// remove no member, so they start no expiry.
//
// The expiry instance is `deleteAll()` after 35 days (`workers/site/src/replace.rs`): it sleeps `DELETE_AFTER` from the
// move, then asks the removed member `/expire`, naming the member that replaced it, once a day until it wipes.

// Workflow instance ids: `^[a-zA-Z0-9_][a-zA-Z0-9-_]*$`, at most 100 characters
// (https://developers.cloudflare.com/workflows/reference/limits/).
export const BATCH = 100;
// How long a group instance waits between asks while a step is held or the group is between leaders [guess].
export const ASK_EVERY = "5 seconds";
// How many asks a group instance makes before it errors: a group stuck an hour pages through `graft-ops` [guess].
export const ASKS_MAX = 720;
// How many asks a group instance makes before it ends a group no member of which ever formed (`neverFormed`): two
// minutes at ASK_EVERY, past `claim-wait`'s 10 s and a bootstrap round, so a chain still forming shows a config first
// [guess].
export const NEVER_FORMED_ASKS = 24;
// How long the coordinator waits between looks at its group instances [guess].
export const POLL_EVERY = "30 seconds";
// The group instances one coordinator step looks at, at most: a step's subrequests stay bounded at any group count.
export const POLL_MAX = 200;
// The registry shards per site (`graftyard_types::REGISTRY_SHARDS`).
export const REGISTRY_SHARDS = 64;
// `workers/site/src/replace.rs`, `DELETE_AFTER`.
export const DELETE_AFTER = "35 days";
// How many daily asks an expiry instance makes after `DELETE_AFTER` before it gives up: a lost site recovered within a
// month still wipes its old members [guess].
export const EXPIRE_TRIES = 30;

const STEP_RETRY = { retries: { limit: 10, delay: "10 seconds", backoff: "exponential" }, timeout: "15 minutes" };

// The instance id for `chain` under the coordinator `intent`.
export function groupId(intent, chain) {
  const id = `${intent}-${String(chain).replace(/[^a-zA-Z0-9_-]/g, "_")}`;
  if (id.length > 97) throw new Error(`instance id too long: ${id}`);
  return id;
}

// `replace_candidates`: one row per chain, the highest generation.
export function candidates(rows) {
  const by = new Map();
  for (const r of rows) {
    const e = by.get(r.chain);
    if (!e || r.generation > e.generation) by.set(r.chain, r);
  }
  return [...by.values()].sort((a, b) => (a.chain < b.chain ? -1 : a.chain > b.chain ? 1 : 0));
}

// The voter sites a coordinator reads registries from: every non-spare site but `from`, the site the groups leave.
export function surviving(sites, spec) {
  return sites.filter((s) => !s.spare && s.id !== spec.from).map((s) => s.id);
}

// `env.REGISTRY_<site>` / `env.MEMBER_<site>`, by name with the site's location hint, as the Rust callers make them.
function stub(env, cls, site, name) {
  const s = env.sites.find((x) => x.id === site);
  const ns = env[`${cls}_${site}`];
  if (!ns || !s) throw new Error(`no ${cls}_${site} binding`);
  return ns.get(ns.idFromName(name), { locationHint: s.region });
}

async function json(res, what) {
  if (res.status !== 200) throw new Error(`${what}: HTTP ${res.status} ${await res.text()}`);
  return res.json();
}

// The coordinator's run (`MoveCoordinator`).
export async function coordinate(env, event, step) {
  if (event.payload.leave) return leave(env, event, step);
  const spec = event.payload;
  const intent = event.instanceId;
  const sites = surviving(env.sites, spec);
  if (sites.length === 0) throw new Error("no surviving site to enumerate");
  const refill = async (single) => {
    let from = null;
    for (let k = 0; ; k++) {
      const r = await step.do(`refill ${single ? "single" : "all"} ${k}`, STEP_RETRY, async () => {
        const res = await stub(env, "REGISTRY", sites[0], "refill").fetch("https://registry/refill", {
          method: "POST",
          body: JSON.stringify({ lost: spec.from, spare: spec.to, single, from }),
        });
        return json(res, "refill");
      });
      if (r.failed.length > 0) throw new Error(`refill failed: ${JSON.stringify(r.failed.slice(0, 5))}`);
      if (r.next === null) return;
      from = r.next;
    }
  };
  if (spec.dead) await refill(true);
  // One step per shard, so a retry reads one shard again and no step's result nears the 1 MiB cap. A row names its
  // own site's member, so each keeps the site it was read on.
  let rows = [];
  for (const site of sites) {
    for (let shard = 0; shard < REGISTRY_SHARDS; shard++) {
      const got = await step.do(`rows ${site}/${shard}`, STEP_RETRY, async () => {
        const res = await stub(env, "REGISTRY", site, `registry#${shard}`).fetch("https://registry/all_rows");
        return json(res, `rows ${site}/${shard}`);
      });
      rows = rows.concat(got.map((r) => ({ ...r, site })));
    }
  }
  const chains = candidates(rows);
  // Every surviving member a chain's rows name, so a group whose chosen row answers nothing still has the others.
  const named = new Map();
  for (const r of rows) {
    if (!named.has(r.chain)) named.set(r.chain, []);
    named.get(r.chain).push({ site: r.site, do_name: r.do_name });
  }
  await startGroups(env, step, intent, chains, (r) => ({ ...spec, chain: r.chain, row: r, rows: named.get(r.chain) }));
  if (spec.dead) await refill(false);
  const unmoved = await pollGroups(env, step, intent, chains);
  return { groups: chains.length, unmoved };
}

// A config as the site writes it: `[index, cfg]` (`/move`'s `config`), `{index, config}` (a `notLeader`'s), or bare.
function cfgOf(x) {
  if (!x) return null;
  if (Array.isArray(x)) return x[1];
  return x.config ?? x;
}

// The voters a `GroupConfig` JSON names (`{"normal": p}`, `{"degraded": {placement}}`, `{"joint": {old, new}}`).
export function configMembers(x) {
  const c = cfgOf(x);
  if (!c) return null;
  const halves = c.normal ? [c.normal] : c.degraded ? [c.degraded.placement] : c.joint ? [c.joint.old, c.joint.new] : [];
  const out = [];
  for (const p of halves) for (const v of p.voters ?? []) if (!out.some((m) => m.do_name === v.do_name)) out.push(v);
  return out.length > 0 ? out : null;
}

// One `/move` ask: the member answers `{"step", "ok"|"error", "config"}`; a follower answers `{"error":
// {"notLeader": {"leader"}}}`. Returns `{done}`, `{leader}` to ask next, `{campaign}`, `{held}`, or `{stepped}`.
// A follower naming no leader is asked to campaign, since campaigns are request-driven and no other caller may reach
// an idle group: after a replace its groups were led from the spare and went idle, and a restore, which is not dead,
// asked none (m6aL's restore: 0 of 3,118 groups stepped in 8 minutes). `lost` is the site a dead replace leaves: a
// follower still naming a leader there (its promise lapsed, but nothing asked it to campaign) is asked too.
export function judge(answer, members, lost = null) {
  const e = answer.error;
  if (e && typeof e === "object" && e.notLeader) {
    const l = e.notLeader.leader;
    if (l === null || l === undefined || (lost !== null && l === lost)) return { campaign: true };
    const next = members.find((m) => m.site === l);
    return next ? { leader: next } : { held: "no leader yet" };
  }
  if (answer.step === "Done") return { done: true };
  if (e) return { held: typeof e === "string" ? e : JSON.stringify(e) };
  if (answer.ok && answer.ok.warming) return { held: "warming" };
  return { stepped: answer.step };
}

// What one `/move` answer says about whether the group ever formed: `formed` when it carries a committed config, a step,
// a config index past 0 or a term past 1 (a group's bootstrap member campaigns for term 2 once a quorum stores the
// bootstrap entry); `empty` when it is a joined member's `notLeader` naming no config, no leader, term 1 or less, and
// `meta.configIndex` 0; else nothing, as no answer, a call error, a 4xx or 5xx are: silence is no evidence.
export function formedOf(r) {
  const nl = r.error?.notLeader;
  const term = Math.max(nl?.term ?? 0, r.meta?.term ?? 0);
  if (r.step || r.config || nl?.config || (r.meta?.configIndex ?? 0) > 0 || term > 1) return "formed";
  if (nl && nl.config == null && nl.leader == null && r.meta?.configIndex === 0) return "empty";
  return null;
}

// Whether a group never formed: after NEVER_FORMED_ASKS asks, every member its rows name on a site the move may ask
// answered `empty` and none answered `formed`. Each formed group's bootstrap committed on a quorum of its voters and every
// acknowledged write committed on one too, and each such quorum holds a voter on a site the move asks, which has
// applied index 1 and so answers with a config; so a group whose asked members all answer `empty` acknowledged nothing
// (`decisions/DECISIONS.md`, "`never-formed`"). Returns the generations its members named, or null.
export function neverFormed(asks, members, seen) {
  if (asks < NEVER_FORMED_ASKS || members.length === 0 || seen.formed) return null;
  if (!members.every((m) => seen.empty.has(m.do_name))) return null;
  return [...new Set(members.map((m) => String(m.do_name).split("#")[1]))].sort();
}

// A group instance's run (`MoveGroup`).
export async function group(env, event, step) {
  const p = event.payload;
  let member = { site: p.row.site, do_name: p.row.do_name };
  // Until an answer carries a config, the members the chain's rows name, the chosen row's first: a row's member that
  // never joined answers 409 and names no other (m6aL, tokens:953).
  let members = [member, ...(p.rows ?? []).filter((m) => m.do_name !== member.do_name)];
  let started = false;
  // The voter on `from` the first config names: the member this move removes, which the expiry instance wipes.
  let removed = null;
  // The member last asked to campaign, until an ask names a leader.
  let campaigned = null;
  // Whether any answer came from a leader (a step planned, held or taken).
  let led = false;
  // What the members' answers said about whether the group ever formed (`formedOf`): any `formed`, and each member
  // that answered `empty`.
  const seen = { formed: false, empty: new Set() };
  for (let k = 0; k < ASKS_MAX; k++) {
    const r = await step.do(`ask ${k}`, STEP_RETRY, async () => {
      try {
        const res = await stub(env, "MEMBER", member.site, member.do_name).fetch("https://member/move", {
          method: "POST",
          body: JSON.stringify(p.target ? { to: p.target } : { replace: { lost: p.from, spare: p.to }, started, dead: p.dead }),
        });
        if (res.status !== 200) return { error: `HTTP ${res.status}` };
        return await res.json();
      } catch (e) {
        // A member on a lost site, or a call cut off: asked no more this round.
        return { error: `call: ${e.message}` };
      }
    });
    const f = formedOf(r);
    if (f === "formed") seen.formed = true;
    if (f === "empty") seen.empty.add(member.do_name);
    const gens = neverFormed(k + 1, members.filter((m) => !(p.dead && m.site === p.from)), seen);
    if (gens) {
      const unmoved = `never formed: no member holds a committed config (generations ${gens.join(", ")})`;
      await page(step, p.chain, unmoved);
      return { chain: p.chain, asks: k + 1, unmoved };
    }
    const named = configMembers(r.config ?? r.error?.notLeader?.config);
    if (named) {
      members = named;
      // A leave removes no member: the evaluation site keeps its voter.
      if (!p.target) removed ??= members.find((m) => m.site === p.from) ?? null;
    }
    const v = judge(r, members, p.dead ? p.from : null);
    if (v.done) {
      const by = members.find((m) => m.site === p.to);
      if (!p.target && started && removed && by) {
        await step.do("expiry", STEP_RETRY, async () => {
          const out = await env.EXPIRE.createBatch({
            instances: [{ id: `${event.instanceId}-x`, params: { member: removed, by, since: Date.now() } }],
          });
          const bad = out.errors.filter((e) => e.code !== 10405);
          if (bad.length > 0) throw new Error(`expiry: ${JSON.stringify(bad)}`);
          return true;
        });
      }
      return { chain: p.chain, asks: k + 1, removed: removed?.do_name ?? null };
    }
    if (v.leader) {
      member = v.leader;
      campaigned = null;
      continue;
    }
    // The member asked is a live voter with no live leader: it campaigns, as lookup's create asks a home member to
    // (`graftyard_lookup`, `/campaign`). It waits out any promise it holds (`Promised`), so the next ask may find it
    // still following; ask it again after ASK_EVERY. A voter that campaigned and still names no leader may never win,
    // as one whose log is behind the other live voter's, and a row's member the config does not name as a voter
    // cannot lead: the next live voter is asked instead (m6aL: 14 chains whose site 1 voter held only the bootstrap
    // entry, and 2 whose highest-generation row was a placement try outside the config, campaigned 50 times unanswered).
    const live = members.filter((m) => !(p.dead && m.site === p.from));
    if (v.campaign) {
      const at = live.findIndex((m) => m.do_name === member.do_name);
      if (at < 0 || campaigned === member.do_name) {
        if (live.length > 0) member = live[(at + 1) % live.length];
        campaigned = null;
        await step.sleep(`after ${k}`, ASK_EVERY);
        continue;
      }
      campaigned = member.do_name;
      await step.do(`campaign ${k}`, STEP_RETRY, async () => {
        try {
          const res = await stub(env, "MEMBER", member.site, member.do_name).fetch("https://member/campaign", {
            method: "POST",
            body: "{}",
          });
          return res.status === 200 ? (await res.json()).verdict ?? null : `HTTP ${res.status}`;
        } catch (e) {
          return `call: ${e.message}`;
        }
      });
      await step.sleep(`after ${k}`, ASK_EVERY);
      continue;
    }
    if (r.step) led = true;
    if (v.stepped) started = true;
    // Held with no step planned (no answer, or a member that knows no leader): ask the next voter the config names,
    // past any on a lost `from`. A held step came from the leader, which is asked again.
    if (v.held && !r.step) {
      const at = live.findIndex((m) => m.do_name === member.do_name);
      if (live.length > 0) member = live[(at + 1) % live.length];
    }
    await step.sleep(`after ${k}`, ASK_EVERY);
  }
  if (led) throw new Error(`${p.chain}: not done after ${ASKS_MAX} asks`);
  // No leader in ASKS_MAX asks: the live voters cannot elect without `from` (one holds an older log, or too few joined),
  // so the group stays where it is until a restore brings `from` back. Paged once, from a step, so a replay does not
  // page again.
  const unmoved = `no leader after ${ASKS_MAX} asks: no live joined voter quorum without site ${p.from}`;
  await page(step, p.chain, unmoved);
  return { chain: p.chain, asks: ASKS_MAX, unmoved };
}

// `graftyard_types::SystemChain`'s chains: `release`, `ids`, `names:<n>`, `tokens:<n>`.
export function systemOf(chain) {
  if (chain === "release") return "Release";
  if (chain === "ids") return "Ids";
  if (chain.startsWith("names:")) return "Names";
  if (chain.startsWith("tokens:")) return "Tokens";
  return null;
}

// `graftyard_identity::account_shard`: the `Names` shard an owner's records live on.
export async function accountShard(owner) {
  const tag = new TextEncoder().encode("graftyard/names/account/");
  const body = new Uint8Array(8);
  new DataView(body.buffer).setBigInt64(0, BigInt(owner));
  const h = new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array([...tag, ...body])));
  return new DataView(h.buffer).getUint32(0) % 1024;
}

// One call on a chain's leader, from the members `members` names: a `notLeader` with a leader asks it next, any other
// miss the next member. Returns the leader's answer, or throws after `tries` calls.
async function onLeader(env, members, path, body, tries = 20) {
  let at = 0;
  let last = "no member";
  for (let k = 0; k < tries; k++) {
    const m = members[at % members.length];
    let r;
    try {
      const res = await stub(env, "MEMBER", m.site, m.do_name).fetch(`https://member${path}`, {
        method: "POST",
        body: JSON.stringify(body),
      });
      r = res.status === 200 ? await res.json() : { error: `HTTP ${res.status}` };
    } catch (e) {
      r = { error: `call: ${e.message}` };
    }
    const nl = r.error?.notLeader ?? r.done?.notLeader;
    if (!nl && !r.error) return r;
    last = JSON.stringify(r.error ?? r.done);
    const named = configMembers(nl?.config);
    if (named) members = named;
    const next = nl?.leader != null ? members.findIndex((x) => x.site === nl.leader) : -1;
    at = next >= 0 ? next : at + 1;
  }
  throw new Error(`${path}: no leader answered: ${last}`);
}

// A request id for `/commit`: a ULID of now, so a step retried after a lost answer sends a new one, and the step reads
// the record first and skips what committed.
function rid() {
  const A = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let v = BigInt(Date.now()) & 0xffff_ffff_ffffn;
  for (const b of crypto.getRandomValues(new Uint8Array(10))) v = (v << 8n) | BigInt(b);
  let out = "";
  for (let i = 25; i >= 0; i--) out += A[Number((v >> BigInt(5 * i)) & 31n)];
  return out;
}

const OP = { account: null, key: null };

// One owner's record through its `Names` leader: `move` writes `to` over a `Solo` record (`MovePlacement`), `finish`
// clears `moving_from` (`FinishMove`). Each reads first, so a step run again does nothing twice. Returns the record.
async function ownerRecord(env, names, owner, to, what) {
  const read = async () => (await onLeader(env, names, "/read", { q: { placement: owner } })).value?.placement ?? null;
  const rec = await read();
  if (!rec) return null;
  const commit = async (op) => {
    const r = await onLeader(env, names, "/commit", { rid: rid(), cmd: { cred: OP, op } });
    if (r.done?.refused) throw new Error(`${JSON.stringify(op)} refused: ${JSON.stringify(r.done.refused)}`);
  };
  if (what === "move" && rec.name === "Solo") {
    await commit({ MovePlacement: { owner, name: to.name, sites: to.sites, home: to.home, at: Date.now() } });
    return read();
  }
  if (what === "finish" && rec.moving_from) {
    await commit({ FinishMove: { owner, generation: rec.generation } });
    return read();
  }
  return rec;
}

// Starts one group instance per chain of `chains` under `intent`, in batches of BATCH, each with `params(row)`. Step
// names take `label`, so a `LeaveEvaluation` coordinator that starts two sets keeps them apart.
async function startGroups(env, step, intent, chains, params, label = "") {
  for (let i = 0; i < chains.length; i += BATCH) {
    await step.do(`${label}start ${i}`, STEP_RETRY, async () => {
      const instances = chains.slice(i, i + BATCH).map((r) => ({ id: groupId(intent, r.chain), params: params(r) }));
      const out = await env.GROUP.createBatch({ instances });
      // 10405: started by an earlier try of this step.
      const bad = out.errors.filter((e) => e.code !== 10405);
      if (bad.length > 0) throw new Error(`createBatch: ${JSON.stringify(bad.slice(0, 5))}`);
      return out.created.length;
    });
  }
}

// Waits until every group instance `startGroups` started is complete, and errors if one errored. Groups finish in any
// order, and a complete one stays complete: each step looks on from the first one not yet seen complete, at most
// POLL_MAX of them. Returns the groups that ended unmoved.
async function pollGroups(env, step, intent, chains, label = "") {
  let next = 0;
  const unmoved = [];
  for (let k = 0; next < chains.length; k++) {
    const r = await step.do(`${label}poll ${k}`, STEP_RETRY, async () => {
      let i = next;
      const left = [];
      for (let n = 0; i < chains.length && n < POLL_MAX; n++, i++) {
        const s = await (await env.GROUP.get(groupId(intent, chains[i].chain))).status();
        if (s.status === "errored" || s.status === "terminated") {
          return { next: i, unmoved: left, errored: [chains[i].chain, s.error?.message ?? s.status] };
        }
        if (s.status !== "complete") break;
        if (s.output?.unmoved) left.push({ chain: chains[i].chain, why: s.output.unmoved });
      }
      return { next: i, unmoved: left };
    });
    if (r.errored) throw new Error(`group ${r.errored[0]} failed: ${r.errored[1]}`);
    unmoved.push(...r.unmoved);
    next = r.next;
    if (next < chains.length) await step.sleep(`${label}wait ${k}`, POLL_EVERY);
  }
  return unmoved;
}

// A `LeaveEvaluation` step's groups: each to `target` from `from`, with no member removed. Errors if any ends unmoved.
async function moveGroups(env, step, intent, chains, named, from, target, label) {
  const params = (r) => ({ from, to: target.home, dead: false, target, chain: r.chain, row: r, rows: named.get(r.chain) });
  await startGroups(env, step, intent, chains, params, `${label} `);
  const unmoved = await pollGroups(env, step, intent, chains, `${label} `);
  if (unmoved.length > 0) throw new Error(`${label}: ${unmoved.length} groups unmoved: ${JSON.stringify(unmoved.slice(0, 5))}`);
}

// A `LeaveEvaluation` step's coordinator: `{leave: {chain, from, to}}`.
export async function leave(env, event, step) {
  const { chain, from, to } = event.payload.leave;
  const intent = event.instanceId;
  let rows = [];
  for (let shard = 0; shard < REGISTRY_SHARDS; shard++) {
    const got = await step.do(`rows ${from}/${shard}`, STEP_RETRY, async () => {
      const res = await stub(env, "REGISTRY", from, `registry#${shard}`).fetch("https://registry/all_rows");
      return json(res, `rows ${from}/${shard}`);
    });
    rows = rows.concat(got.map((r) => ({ ...r, site: from })));
  }
  const named = new Map();
  for (const r of rows) {
    if (!named.has(r.chain)) named.set(r.chain, []);
    named.get(r.chain).push({ site: r.site, do_name: r.do_name });
  }
  // Only groups placed under a `Solo` record on `from`.
  const solo = candidates(rows).filter((r) => r.sites.length === 1 && r.sites[0] === from);
  if (chain) {
    const chains = solo.filter((r) => systemOf(r.chain) === chain);
    await moveGroups(env, step, intent, chains, named, from, to, chain);
    return { chain, groups: chains.length };
  }
  // The owners: every owner a `Names` shard on `from` holds a `Solo` record on `from` for (F251: an owner whose `Authz`
  // chain was never created has no `authz:` row), and each `authz:` row's account.
  // Every `Names` shard with a member on `from`, whatever its row's sites: the system step before this one moved them.
  const namesShards = candidates(rows).filter((r) => systemOf(r.chain) === "Names").map((r) => r.chain);
  const soloOn = async (label) => {
    const found = [];
    for (let i = 0; i < namesShards.length; i += BATCH) {
      const got = await step.do(`${label} ${i}`, STEP_RETRY, async () => {
        const out = [];
        for (const n of namesShards.slice(i, i + BATCH)) {
          const r = await onLeader(env, named.get(n), "/read", { q: { solo: from } });
          if (!Array.isArray(r.value?.solo)) throw new Error(`${n}: no solo owners in ${JSON.stringify(r).slice(0, 200)}`);
          out.push(...r.value.solo);
        }
        return out;
      });
      found.push(...got);
    }
    return found;
  };
  const authzOwners = rows.filter((r) => r.chain.startsWith("authz:")).map((r) => Number(r.chain.slice(6)));
  const owners = [...new Set([...authzOwners, ...(await soloOn("solo owners"))])].sort((a, b) => a - b);
  const namesOf = async (owner) => {
    const n = `names:${await accountShard(owner)}`;
    const m = named.get(n);
    if (!m) throw new Error(`owner ${owner}: no ${n} member on site ${from}`);
    return m;
  };
  for (const owner of owners) {
    await step.do(`record ${owner}`, STEP_RETRY, async () => {
      await ownerRecord(env, await namesOf(owner), owner, to, "move");
      return true;
    });
  }
  const chains = solo.filter((r) => systemOf(r.chain) === null);
  await moveGroups(env, step, intent, chains, named, from, to, "owners");
  for (const owner of owners) {
    await step.do(`finish ${owner}`, STEP_RETRY, async () => {
      const r = await ownerRecord(env, await namesOf(owner), owner, to, "finish");
      if (r?.moving_from) throw new Error(`owner ${owner}: moving_from not cleared`);
      return true;
    });
  }
  // F251: no `IntentDone` while any owner record on the install is still `Solo` on `from`.
  const left = await soloOn("solo left");
  if (left.length > 0) throw new Error(`owners still Solo on site ${from}: ${left.slice(0, 10).join(", ")}`);
  return { owners: owners.length, groups: chains.length };
}

// An unmoved group's one page, from a step, so a replay does not page again.
async function page(step, chain, unmoved) {
  await step.do("unmoved", STEP_RETRY, async () => {
    console.error(`PAGE graft-workflows: ${chain} unmoved: ${unmoved}`);
    return true;
  });
}

// An expiry instance's run (`MoveExpire`): `{member, by, since}` from its group instance.
export async function expire(env, event, step) {
  const p = event.payload;
  await step.sleep("keep", DELETE_AFTER);
  for (let k = 0; k < EXPIRE_TRIES; k++) {
    const r = await step.do(`expire ${k}`, STEP_RETRY, async () => {
      try {
        const res = await stub(env, "MEMBER", p.member.site, p.member.do_name).fetch("https://member/expire", {
          method: "POST",
          body: JSON.stringify({ since: p.since, by: { site: p.by.site, do_name: p.by.do_name } }),
        });
        // 409: the member holds no group, as after a wipe or a purge.
        if (res.status === 409) return { wiped: true, already: true };
        if (res.status !== 200) return { wiped: false, error: `HTTP ${res.status}` };
        return await res.json();
      } catch (e) {
        return { wiped: false, error: `call: ${e.message}` };
      }
    });
    if (r.wiped) return { member: p.member.do_name, tries: k + 1 };
    await step.sleep(`day ${k}`, "1 day");
  }
  return { member: p.member.do_name, wiped: false };
}

// The handler `graft-ops` reaches over its `WORKFLOWS` service binding (`workers/ops/src/exec.rs`, `move_run` and
// `start_move`), the intent's ULID as the coordinator's id:
//   GET  /move/<intent>  {"status": <InstanceStatus.status>, "error"?}, or {"status": "absent"}
//   POST /move/<intent>  body `MoveSpec`; 200 once the coordinator exists, new or not
// A `LeaveEvaluation` step's instance is `<intent>-<step>`, its body `{"leave": LeaveSpec}`.
export async function handle(req, env) {
  const m = new URL(req.url).pathname.match(/^\/move\/([0-9A-Za-z]{26}(?:-[0-9]{1,2})?)$/);
  if (!m) return new Response("not found", { status: 404 });
  const id = m[1];
  if (req.method === "GET") {
    let s;
    try {
      s = await (await env.MOVE.get(id)).status();
    } catch {
      return Response.json({ status: "absent" });
    }
    return Response.json({ status: s.status, ...(s.error ? { error: s.error.message } : {}) });
  }
  if (req.method === "POST") {
    const spec = await req.json();
    try {
      await env.MOVE.create({ id, params: spec });
    } catch (e) {
      if (!String(e?.message).includes("(instance.already_exists)")) throw e;
    }
    return Response.json({ status: "started" });
  }
  return new Response("method not allowed", { status: 405 });
}

